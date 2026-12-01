//! Why an upstream refused a pooled request, and how long the account sits out.
//!
//! Follows the rules of magpie's gateway (`internal/gateway/routing.go`, `failure` and
//! the rest constants, MIT): a failure is read from its status *and* its words, and
//! each kind rests for its own length. Out of credit, out of quota, a rate limit and a
//! plain error are never merged into one bucket, because they come back on very
//! different clocks.
//!
//! - out of credit (`402`, "insufficient balance", 余额不足): 30 minutes, then longer
//!   each time it is refused again (2 h, 8 h, 1 d, 3 d, 7 d);
//! - out of quota (a plan's window, "usage limit", 用量/套餐/使用上限): until the reset the
//!   upstream names (headers, `resets_at`, "resets in 3h", "将在 … 重置"), else 15 minutes;
//! - rate limited (a `429` per minute, "too many requests", 频率): until `Retry-After`
//!   (trusted an hour at most), else a minute, climbing to 30 minutes while it keeps
//!   coming back;
//! - overloaded (`529`, `503` "overloaded"): 30 seconds, a minute at most;
//! - other upstream errors (`5xx`, `408`, an HTML page under `2xx`) and transport errors:
//!   a minute, doubling to 10 minutes;
//! - the vendor restricted the account ("organization has been disabled", "suspended"):
//!   2 hours;
//! - `401` / `403` with no such words: the key is refused until an admin resets it;
//! - refusals of the request rather than the account (`451`, an unsupported region):
//!   the next account is asked and nobody rests.
//!
//! Anything else (a `400` about the request, a `404`) is the request's own fault and
//! goes back to the agent as it came.

use axum::http::HeaderMap;
use regex::Regex;
use std::sync::LazyLock;

/// Out of credit, the first time.
pub const CREDIT_REST_MS: i64 = 30 * 60 * 1000;
/// Each further out-of-credit refusal in a row rests longer.
const CREDIT_LADDER_MS: [i64; 6] = [
    CREDIT_REST_MS,
    2 * 3600 * 1000,
    8 * 3600 * 1000,
    24 * 3600 * 1000,
    3 * 24 * 3600 * 1000,
    7 * 24 * 3600 * 1000,
];
/// Out of quota with no word of when it resets.
pub const QUOTA_REST_MS: i64 = 15 * 60 * 1000;
/// The most a stated quota reset is trusted (a week's window and a day over).
pub const LONGEST_QUOTA_MS: i64 = 8 * 24 * 3600 * 1000;
/// The most a vendor's own `Retry-After` for a rate limit is trusted.
pub const LONGEST_WAIT_MS: i64 = 3600 * 1000;
/// A rate limit that names no time, the first time.
pub const RATE_REST_MS: i64 = 60 * 1000;
/// The most a rate limit that keeps coming back is waited out.
const LONGEST_RATE_REST_MS: i64 = 30 * 60 * 1000;
/// A rate limit this long after the last one's rest ended starts over.
const RATE_FORGET_MS: i64 = 30 * 60 * 1000;
/// Overloaded with no time named, and the most a named time is trusted.
const OVERLOAD_REST_MS: i64 = 30 * 1000;
const OVERLOAD_REST_MOST_MS: i64 = 60 * 1000;
/// A plain error, the first time, and the most it climbs to.
const ERROR_REST_MS: i64 = 60 * 1000;
const LONGEST_RETRY_MS: i64 = 10 * 60 * 1000;
/// The vendor restricted the account: it takes an appeal, not a wait.
const RESTRICTED_REST_MS: i64 = 2 * 3600 * 1000;
/// How much of an error body is read to classify it.
pub const ERROR_BODY_LIMIT: usize = 64 * 1024;

/// Why one try failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The account's balance is spent.
    Credit,
    /// A plan's window is used up.
    Quota,
    /// Too many requests for now.
    Rate,
    /// The vendor is too busy for the request.
    Overloaded,
    /// The vendor restricted the account itself.
    Restricted,
    /// The key itself was refused.
    Auth,
    /// The vendor won't serve this request from here or with this content; another
    /// account may. Nobody rests.
    Refused,
    /// The upstream failed (5xx, 408, a page that is no API answer).
    Server,
    /// The request never got an answer.
    Transport,
}

impl Failure {
    /// The reason code saved on the account and sent with failover events.
    pub fn code(self) -> &'static str {
        match self {
            Self::Credit => "out_of_credit",
            Self::Quota => "quota_exhausted",
            Self::Rate => "rate_limited",
            Self::Overloaded => "overloaded",
            Self::Restricted => "restricted",
            Self::Auth => "key_rejected",
            Self::Refused => "refused",
            Self::Server => "upstream_error",
            Self::Transport => "transport_error",
        }
    }

    /// Whether this kind keeps the same "strike" count across tries (a ladder).
    pub fn ladder(self) -> Ladder {
        match self {
            Self::Credit => Ladder::Credit,
            Self::Rate => Ladder::Rate,
            Self::Server | Self::Transport => Ladder::Error,
            _ => Ladder::None,
        }
    }
}

/// Which backoff ladder a failure climbs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ladder {
    None,
    Credit,
    Rate,
    Error,
}

/// How many times in a row an account failed on each ladder, and when the last rest
/// ended. Kept in memory; an answer clears it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Strikes {
    pub credit: u32,
    pub rate: u32,
    pub error: u32,
    /// When the last rate-limit rest ends, to tell a new limit from a returning one.
    pub rate_rest_until: i64,
}

/// How long an account rests after `failure`, as a time in ms, and whether that time
/// was named by the upstream (`false`: magpie-style guess, which may be probed early).
/// `None` means it does not rest (`Refused`, `Auth`, which has its own state).
pub fn rest_until(
    failure: Failure,
    stated: Option<i64>,
    strikes: &mut Strikes,
    now: i64,
) -> Option<(i64, bool)> {
    let (until, named) = match failure {
        Failure::Refused | Failure::Auth => return None,
        Failure::Credit => {
            let step = CREDIT_LADDER_MS[(strikes.credit as usize).min(CREDIT_LADDER_MS.len() - 1)];
            strikes.credit = strikes.credit.saturating_add(1);
            match stated {
                Some(t) => (t.min(now + LONGEST_QUOTA_MS), true),
                None => (now + step, false),
            }
        }
        Failure::Quota => match stated {
            Some(t) => (t.min(now + LONGEST_QUOTA_MS), true),
            None => (now + QUOTA_REST_MS, false),
        },
        Failure::Rate => {
            if strikes.rate_rest_until > 0 && now - strikes.rate_rest_until > RATE_FORGET_MS {
                strikes.rate = 0;
            }
            let guess = (RATE_REST_MS << strikes.rate.min(5)).min(LONGEST_RATE_REST_MS);
            strikes.rate = strikes.rate.saturating_add(1);
            let r = match stated {
                Some(t) => (t.min(now + LONGEST_WAIT_MS), true),
                None => (now + guess, false),
            };
            strikes.rate_rest_until = r.0;
            r
        }
        Failure::Overloaded => match stated {
            Some(t) => (t.min(now + OVERLOAD_REST_MOST_MS), true),
            None => (now + OVERLOAD_REST_MS, false),
        },
        Failure::Restricted => (now + RESTRICTED_REST_MS, false),
        Failure::Server | Failure::Transport => {
            let guess = (ERROR_REST_MS << strikes.error.min(4)).min(LONGEST_RETRY_MS);
            strikes.error = strikes.error.saturating_add(1);
            match stated {
                Some(t) => (t.min(now + LONGEST_RETRY_MS), true),
                None => (now + guess, false),
            }
        }
    };
    Some((until.max(now + 1000), named))
}

fn re(s: &str) -> Regex {
    Regex::new(s).expect("valid failover pattern")
}

static CREDIT_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)insufficient.?(balance|credit|fund)|balance|credit|billing|payment|arrear|overdue|余额|欠费|充值|账户.*(不足|停)",
    )
});
static BROKE_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)insufficient.?(balance|credit|fund)|\bcredits? (are )?exhausted\b|credit.?balance.?exhausted|credit balance is too low|余额不足|欠费|请充值",
    )
});
static USED_UP_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)quota|usage.?limit|out of budget|budget.{0,32}(exceeded|exhausted)|limit.?reached|(?:hit|reached) your .*limit|limit.{0,24}resets|exceeded.*(plan|limit)|额度|用量|套餐|上限",
    )
});
static RATE_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)rate.?limit|frequency.?limit|too many requests|per.?(second|sec|minute|min)\b|\b[rt]pm\b|频率|太频繁|过于频繁|速率",
    )
});
static PLANNED_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)quota|usage.?limit|(?:hit|reached) your .*limit|limit.{0,24}resets|per.?(day|week|month)|daily|weekly|monthly|额度|用量|使用上限|套餐|限额已用完",
    )
});
static MINUTE_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)per.?(second|minute)|per.?(sec|min)\b|\b[rt]p[ms]\b|(token|call|request) rate limit|每分钟|每秒",
    )
});
static LONG_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)usage.?limit|(?:hit|reached) your .*limit|limit.{0,24}resets|per.?(hour|day|week|month)|\bhours?\b|hourly|daily|weekly|monthly|\b[rt]p[dh]\b|额度已用|用量|套餐|限额已用完|小时|每天|每日|每周|每月",
    )
});
static URL_WORDS: LazyLock<Regex> = LazyLock::new(|| re(r"https?://\S+"));
static QUOTA_CODES: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)limit reached\|\d{10}\b|usage_limit_reached|RESOURCE_EXHAUSTED"));
static OVERLOAD_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)overloaded|overload|负载|繁忙|server is busy|temporarily unavailable")
});
static RESTRICTED_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)this organization has been disabled|account (?:has been |is )?(?:suspended|disabled|restricted|deactivated|banned)|account is on hold|disabled in this account for violation of terms of service|账号(?:已)?(?:被)?(?:封禁|停用|限制)|账户(?:已)?(?:被)?(?:封禁|停用|冻结)",
    )
});
static REGION_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)user location is not supported|unsupported_country_region_territory|country, region, or territory not supported|not available in your (?:country|region)",
    )
});
/// "try again in 30 seconds", "resets in 20s", "1 分钟后重试": back soon.
static SOON_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)\b(?:resets? (?:in|after)|try again in|retry (?:in|after))\s*(\d+(?:\.\d+)?)\s*(?:s|secs?|seconds?)\b|(\d+)\s*(秒|分钟)钟?\s*(?:之?后)",
    )
});
/// "resets in 3h20m", "try again in 2 days 4 hours".
static RESETS_IN_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)\b(?:resets? in|try again in|quota will reset after)\s*(?:(\d+)\s*d(?:ays?)?\s*)?(?:(\d+)\s*h(?:ours?|rs?)?\s*)?(?:(\d+)\s*m(?:in(?:utes?|s)?)?\s*)?(?:(\d+)\s*s(?:ec(?:onds?)?)?)?",
    )
});
/// "resets at 2026-10-11 12:37:53 UTC+8", "将在 2026-10-11 20:16:02 UTC+8重置".
static RESETS_WHEN: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(?:\bresets? at|将在|将于)\s*(\d{4})-(\d{1,2})-(\d{1,2})[ T](\d{1,2}):(\d{2}):(\d{2})\s*[(（]?\s*(?:UTC|GMT)([+-])(\d{1,2})(?::?(\d{2}))?",
    )
});
/// Zhipu's 1308 / 1310: "您的限额将在 2026-11-30 15:00:00 重置", on Beijing's clock.
static ZHIPU_RESETS: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?:\bYour limit will reset at|您的限额将在)\s*(\d{4})-(\d{2})-(\d{2})[ T](\d{2}):(\d{2})(?::(\d{2}))?",
    )
});

fn has(body: &str, needle: &str) -> bool {
    body.to_ascii_lowercase().contains(needle)
}

fn minute_rate(body: &str) -> bool {
    let b = URL_WORDS.replace_all(body, "");
    MINUTE_WORDS.is_match(&b) && !LONG_WORDS.is_match(&b) && !BROKE_WORDS.is_match(&b)
}

/// Says the body promises the limit is over within four minutes.
fn back_soon(body: &str) -> bool {
    let Some(c) = SOON_WORDS.captures(body) else {
        return false;
    };
    let secs = if let Some(s) = c.get(1) {
        s.as_str().parse::<f64>().unwrap_or(f64::MAX)
    } else {
        let n = c
            .get(2)
            .and_then(|m| m.as_str().parse::<f64>().ok())
            .unwrap_or(f64::MAX);
        if c.get(3).is_some_and(|u| u.as_str() == "分钟") {
            n * 60.0
        } else {
            n
        }
    };
    secs <= 240.0
}

/// Reads why an upstream answer is a failure, or `None` when it is the answer (a
/// success, or an error about the request itself that another account would give too).
pub fn classify(status: u16, headers: &HeaderMap, body: &[u8]) -> Option<Failure> {
    if (200..300).contains(&status) {
        // A web page (a sign-in page, a firewall's challenge) is no API's answer.
        let html = headers
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.to_ascii_lowercase().starts_with("text/html"));
        return html.then_some(Failure::Server);
    }
    // Request-specific client errors are never account failures; ignore their body so
    // echoed prompt text cannot lock out a pool account.
    if matches!(status, 404 | 405 | 409 | 413 | 415 | 422) {
        return None;
    }
    let text = String::from_utf8_lossy(body);
    let body = text.as_ref();
    if status == 451 || (matches!(status, 400 | 403) && REGION_WORDS.is_match(body)) {
        return Some(Failure::Refused);
    }
    if matches!(status, 401 | 403 | 429) && RESTRICTED_WORDS.is_match(body) {
        return Some(Failure::Restricted);
    }
    if status == 401 || status == 403 {
        return Some(Failure::Auth);
    }
    let money = CREDIT_WORDS.is_match(body);
    if status == 402 && USED_UP_WORDS.is_match(body) && !money && !has(body, "insufficient_quota") {
        return Some(Failure::Quota);
    }
    if status == 402
        || (money && (status != 429 || BROKE_WORDS.is_match(body)) && status != 400)
        || (status == 400 && BROKE_WORDS.is_match(body))
        || (status != 400 && has(body, "insufficient_quota") && !minute_rate(body))
    {
        return Some(Failure::Credit);
    }
    if status == 429 && (RESETS_WHEN.is_match(body) || ZHIPU_RESETS.is_match(body)) {
        return Some(Failure::Quota);
    }
    if status == 429 && minute_rate(body) {
        return Some(Failure::Rate);
    }
    if status == 429 && !money && back_soon(body) {
        return Some(Failure::Rate);
    }
    if status == 429
        && RATE_WORDS.is_match(body)
        && !PLANNED_WORDS.is_match(&URL_WORDS.replace_all(body, ""))
    {
        return Some(Failure::Rate);
    }
    if (status >= 500 && QUOTA_CODES.is_match(body))
        || (status == 429 && (PLANNED_WORDS.is_match(body) || USED_UP_WORDS.is_match(body)))
    {
        return Some(Failure::Quota);
    }
    if status == 429 {
        return Some(Failure::Rate);
    }
    if status == 529 || (status == 503 && OVERLOAD_WORDS.is_match(body)) {
        return Some(Failure::Overloaded);
    }
    if status >= 500 || status == 408 {
        return Some(Failure::Server);
    }
    None
}

/// When the body says the limit renews, in Unix ms: `resets_at` / `resets_in_seconds`
/// (top level or under `error`), "resets in 3h", a written date with its offset, or
/// Zhipu's Beijing-time date.
pub fn reset_in_body(body: &[u8], now: i64) -> Option<i64> {
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) {
        for obj in [v.get("error"), Some(&v)].into_iter().flatten() {
            if let Some(at) = obj.get("resets_at").and_then(serde_json::Value::as_i64) {
                let ms = if (100_000_000_000..100_000_000_000_000).contains(&at) {
                    // Already Unix milliseconds.
                    Some(at)
                } else if at > 0 && at < 100_000_000_000 {
                    // Unix seconds.
                    at.checked_mul(1000)
                } else {
                    None
                };
                if let Some(ms) = ms
                    && ms > now
                {
                    return Some(ms);
                }
            }
            if let Some(secs) = obj
                .get("resets_in_seconds")
                .and_then(serde_json::Value::as_i64)
                && secs > 0
            {
                return Some(now.saturating_add(secs.saturating_mul(1000)));
            }
        }
    }
    let text = String::from_utf8_lossy(body);
    if let Some(c) = RESETS_WHEN.captures(&text) {
        let n = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<i64>().ok());
        let (y, mo, d, h, mi, s) = (n(1)?, n(2)?, n(3)?, n(4)?, n(5)?, n(6)?);
        let sign = if c.get(7).is_some_and(|m| m.as_str() == "-") {
            -1i64
        } else {
            1i64
        };
        let offset = n(8)?
            .checked_mul(3600)?
            .checked_add(n(9).unwrap_or(0).checked_mul(60)?)?
            .checked_mul(sign)?;
        let t = unix_ms(y, mo, d, h, mi, s)?.checked_sub(offset.checked_mul(1000)?)?;
        if t > now {
            return Some(t);
        }
    }
    if let Some(c) = ZHIPU_RESETS.captures(&text) {
        let n = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<i64>().ok());
        let t = unix_ms(n(1)?, n(2)?, n(3)?, n(4)?, n(5)?, n(6).unwrap_or(0))?
            .checked_sub(8 * 3600 * 1000)?;
        if t > now {
            return Some(t);
        }
    }
    if let Some(c) = RESETS_IN_WORDS.captures(&text) {
        let n = |i: usize| {
            c.get(i)
                .and_then(|m| m.as_str().parse::<i64>().ok())
                .unwrap_or(0)
        };
        let secs = n(1)
            .saturating_mul(86_400)
            .saturating_add(n(2).saturating_mul(3600))
            .saturating_add(n(3).saturating_mul(60))
            .saturating_add(n(4));
        if secs > 0 {
            return Some(now.saturating_add(secs.saturating_mul(1000)));
        }
    }
    if let Some(c) = SOON_WORDS.captures(&text) {
        let secs = if let Some(s) = c.get(1) {
            s.as_str().parse::<f64>().ok()?
        } else {
            let k: f64 = c.get(2)?.as_str().parse().ok()?;
            if c.get(3).is_some_and(|u| u.as_str() == "分钟") {
                k * 60.0
            } else {
                k
            }
        };
        if secs.is_finite() && secs > 0.0 {
            return Some(now.saturating_add((secs.min(1e7) * 1000.0) as i64));
        }
    }
    None
}

/// Whether a model request carries the agent's tool results back, so it belongs to the
/// turn already under way rather than starting one: Anthropic Messages' last user
/// message holds a `tool_result`, Chat's last message is a `tool` one, or Responses'
/// last input item is a call's output.
pub fn continues_turn(body: &[u8]) -> bool {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
        return false;
    };
    if let Some(last) = v
        .get("messages")
        .and_then(serde_json::Value::as_array)
        .and_then(|m| m.last())
    {
        let role = last.get("role").and_then(serde_json::Value::as_str);
        if role == Some("tool") || role == Some("function") {
            return true;
        }
        return role == Some("user")
            && last
                .get("content")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|parts| {
                    parts.iter().any(|p| {
                        p.get("type").and_then(serde_json::Value::as_str) == Some("tool_result")
                    })
                });
    }
    v.get("input")
        .and_then(serde_json::Value::as_array)
        .and_then(|items| items.last())
        .and_then(|item| item.get("type"))
        .and_then(serde_json::Value::as_str)
        .is_some_and(|t| t.ends_with("_call_output"))
}

/// Milliseconds since the epoch for a UTC civil date and time.
fn unix_ms(y: i64, m: i64, d: i64, h: i64, mi: i64, s: i64) -> Option<i64> {
    if !(1970..=9999).contains(&y)
        || !(1..=12).contains(&m)
        || !(1..=31).contains(&d)
        || !(0..=23).contains(&h)
        || !(0..=59).contains(&mi)
        || !(0..=60).contains(&s)
    {
        return None;
    }
    // Howard Hinnant's days_from_civil.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days.checked_mul(86_400)?
        .checked_add(h * 3600 + mi * 60 + s)?
        .checked_mul(1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(status: u16, body: &str) -> Option<Failure> {
        classify(status, &HeaderMap::new(), body.as_bytes())
    }

    #[test]
    fn reads_failures_by_status_and_words() {
        use Failure::*;
        assert_eq!(c(200, "{}"), None);
        assert_eq!(c(400, r#"{"error":{"message":"bad tool schema"}}"#), None);
        assert_eq!(c(404, "model not found"), None);
        assert_eq!(c(401, "invalid api key"), Some(Auth));
        assert_eq!(
            c(403, "This organization has been disabled."),
            Some(Restricted)
        );
        assert_eq!(c(451, ""), Some(Refused));
        assert_eq!(
            c(400, "User location is not supported for the API use."),
            Some(Refused)
        );
        assert_eq!(c(402, "payment required"), Some(Credit));
        assert_eq!(
            c(
                402,
                "You've reached your weekly standard usage limit (resets in 2d)"
            ),
            Some(Quota)
        );
        assert_eq!(
            c(
                400,
                "Your credit balance is too low to access the Anthropic API"
            ),
            Some(Credit)
        );
        assert_eq!(
            c(429, r#"{"error":{"code":"insufficient_quota"}}"#),
            Some(Credit)
        );
        assert_eq!(c(429, "账户余额不足，请充值"), Some(Credit));
        assert_eq!(
            c(429, "Rate limit reached: 60 requests per minute"),
            Some(Rate)
        );
        assert_eq!(
            c(429, "Too many requests, try again in 20 seconds"),
            Some(Rate)
        );
        assert_eq!(c(429, "请求过于频繁"), Some(Rate));
        assert_eq!(c(429, "You've hit your usage limit"), Some(Quota));
        assert_eq!(
            c(
                429,
                "[1308][已达到 5 小时的使用上限。您的限额将在 2026-11-30 15:00:00 重置。]"
            ),
            Some(Quota)
        );
        assert_eq!(c(429, "api key 7天限额已用完"), Some(Quota));
        assert_eq!(c(429, ""), Some(Rate));
        assert_eq!(c(529, "overloaded_error"), Some(Overloaded));
        assert_eq!(c(503, "The model is overloaded"), Some(Overloaded));
        assert_eq!(c(500, "internal error"), Some(Server));
        assert_eq!(
            c(500, r#"{"error":{"code":"usage_limit_reached"}}"#),
            Some(Quota)
        );
        assert_eq!(c(502, "bad gateway"), Some(Server));
        assert_eq!(c(408, ""), Some(Server));
        let mut h = HeaderMap::new();
        h.insert("content-type", "text/html; charset=utf-8".parse().unwrap());
        assert_eq!(classify(200, &h, b"<html>"), Some(Server));
    }

    #[test]
    fn reads_reset_times_from_the_body() {
        let now = 1_800_000_000_000;
        assert_eq!(
            reset_in_body(br#"{"error":{"resets_at":1800003600}}"#, now),
            Some(1_800_003_600_000)
        );
        assert_eq!(
            reset_in_body(br#"{"resets_in_seconds":90}"#, now),
            Some(now + 90_000)
        );
        assert_eq!(
            reset_in_body(b"limit resets in 3h20m", now),
            Some(now + (3 * 3600 + 20 * 60) * 1000)
        );
        assert_eq!(
            reset_in_body("请 1 分钟后重试".as_bytes(), now),
            Some(now + 60_000)
        );
        // 2027-01-01 00:00:00 UTC+8 is 2026-12-31 16:00:00 UTC.
        let earlier = 1_790_000_000_000;
        let at = unix_ms(2026, 12, 31, 16, 0, 0).unwrap();
        assert_eq!(
            reset_in_body(
                "your usage will reset at 2027-01-01 00:00:00 UTC+8, thanks".as_bytes(),
                earlier
            ),
            Some(at)
        );
        assert_eq!(
            reset_in_body("您的限额将在 2027-01-01 00:00:00 重置".as_bytes(), earlier),
            Some(at)
        );
        assert_eq!(reset_in_body(b"nothing here", now), None);
        assert_eq!(unix_ms(1970, 1, 1, 0, 0, 0), Some(0));
    }

    #[test]
    fn tells_tool_rounds_from_new_turns() {
        assert!(continues_turn(
            br#"{"messages":[{"role":"user","content":"hi"},{"role":"assistant","content":[{"type":"tool_use"}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"x"}]}]}"#
        ));
        assert!(!continues_turn(
            br#"{"messages":[{"role":"user","content":[{"type":"text","text":"next"}]}]}"#
        ));
        assert!(continues_turn(
            br#"{"messages":[{"role":"user","content":"a"},{"role":"tool","content":"b"}]}"#
        ));
        assert!(continues_turn(
            br#"{"input":[{"type":"message"},{"type":"function_call_output","call_id":"c"}]}"#
        ));
        assert!(!continues_turn(br#"{"input":"just text"}"#));
        assert!(!continues_turn(b"not json"));
    }

    #[test]
    fn rests_climb_their_own_ladders() {
        let now = 1_000_000_000;
        let mut s = Strikes::default();
        let rest = |f, s: &mut Strikes| rest_until(f, None, s, now).unwrap().0 - now;
        assert_eq!(rest(Failure::Credit, &mut s), CREDIT_REST_MS);
        assert_eq!(rest(Failure::Credit, &mut s), 2 * 3600 * 1000);
        assert_eq!(rest(Failure::Rate, &mut s), 60_000);
        assert_eq!(rest(Failure::Rate, &mut s), 120_000);
        assert_eq!(rest(Failure::Server, &mut s), 60_000);
        assert_eq!(rest(Failure::Server, &mut s), 120_000);
        assert_eq!(rest(Failure::Quota, &mut s), QUOTA_REST_MS);
        assert_eq!(rest(Failure::Overloaded, &mut s), 30_000);
        assert!(rest_until(Failure::Refused, None, &mut s, now).is_none());
        // A stated time wins, capped per kind.
        let (t, named) =
            rest_until(Failure::Rate, Some(now + 10 * 3600 * 1000), &mut s, now).unwrap();
        assert_eq!((t - now, named), (LONGEST_WAIT_MS, true));
    }

    #[test]
    fn overflow_and_echoed_client_errors_do_not_panic_or_lock_out() {
        let now = 1_800_000_000_000;
        // Millisecond resets_at is accepted without multiplying by 1000.
        assert_eq!(
            reset_in_body(br#"{"resets_at":1800003600000}"#, now),
            Some(1_800_003_600_000)
        );
        // Nanosecond / huge resets_at does not overflow.
        assert_eq!(
            reset_in_body(br#"{"resets_at":1800003600000000000}"#, now),
            None
        );
        assert_eq!(
            reset_in_body(br#"{"resets_at":9223372036854775807}"#, now),
            None
        );
        // Huge duration in text saturates instead of overflowing.
        assert!(reset_in_body(b"resets in 9999999999999999 days", now).is_some());
        // Echoed strings inside 400 / 404 / 422 must not trigger Restricted or Credit lockouts.
        assert_eq!(c(400, "account has been suspended"), None);
        assert_eq!(c(400, "insufficient_quota in user prompt"), None);
        assert_eq!(c(404, "This organization has been disabled."), None);
        assert_eq!(c(422, "Your credit balance is too low"), None);
    }
}
