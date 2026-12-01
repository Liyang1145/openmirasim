import type { DailyUsageRow } from "../generated/DailyUsageRow";
import type { ModelTokenUsage } from "../generated/ModelTokenUsage";
import type { UsageTotals } from "../generated/UsageTotals";

export const DAY = 86_400_000;
export type UsageRange = { start: string; end: string };
export type ChartMetric = "charged" | "tokens" | "calls";
export const number = new Intl.NumberFormat("zh-CN");
const utcDay = new Intl.DateTimeFormat("zh-CN", { timeZone: "UTC", month: "numeric", day: "numeric" });
export const shortDate = (at: number) => utcDay.format(at);
const isoDay = (at: number) => new Date(at).toISOString().slice(0, 10);
export const startOfDay = (date: string) => Date.parse(date + "T00:00:00.000Z");
export const recentDays = (days: number, now = Date.now()): UsageRange => ({
  start: isoDay(now - (days - 1) * DAY), end: isoDay(now),
});
export const calls = (totals: UsageTotals) => totals.measured + totals.held + totals.rejected + totals.unverified;
export const tokens = (usage: ModelTokenUsage) => usage.input + usage.output + usage.cache_read + usage.cache_write;

export function chartBuckets(from: number, until: number, days: DailyUsageRow[], metric: ChartMetric) {
  if (!Number.isFinite(from) || !Number.isFinite(until) || until <= from) {
    return [];
  }
  const firstDay = Math.floor(from / DAY) * DAY;
  const count = Math.ceil((until - firstDay) / DAY);
  if (count <= 0) return [];
  const stride = Math.max(1, Math.ceil(count / 30));
  const buckets = Array.from({ length: Math.ceil(count / stride) }, (_, index) => {
    const start = firstDay + index * stride * DAY;
    return { start, end: Math.min(start + stride * DAY, until) - 1, value: 0 };
  });
  for (const day of days) {
    const index = Math.floor((day.day - firstDay) / (stride * DAY));
    if (index < 0 || index >= buckets.length) continue;
    const value = metric === "calls" ? calls(day.totals)
      : metric === "tokens" ? tokens(day.totals.tokens) : day.totals.charged;
    buckets[index].value += value;
  }
  return buckets;
}

export function slotLabel(position: number) {
  const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
  let rem = Math.max(1, Math.floor(Number.isFinite(position) ? position : 1));
  let label = "";
  while (rem > 0) {
    rem -= 1;
    label = alphabet[rem % 26] + label;
    rem = Math.floor(rem / 26);
  }
  return "套餐 " + label;
}
