# 订阅池的自动切号

订阅池（`proxy::pool`）在上游出错时，会在回复开始发给 Agent 之前换下一个账号重放同一请求，Agent 不会察觉。哪些错误要换号、换下来的账号休息多久，参考了 [magpie](https://github.com/yetone/magpie) 网关的规则（`internal/gateway/routing.go` 的 `failure` 与休息时长，MIT 许可）：按状态码和报错文字一起判断，不同原因各自计时，不混成一类。

## 怎么判断

| 原因 | 典型报错 | 换号 | 休息 |
| --- | --- | --- | --- |
| 没余额 | 402、`insufficient balance`、`credit balance is too low`、余额不足、欠费 | 是 | 30 分钟；连续再遇到依次延长到 2 小时、8 小时、1 天、3 天、7 天 |
| 额度用完 | 429 带 usage limit、quota、用量、套餐、使用上限、限额已用完，或写明了重置时间 | 是 | 到上游说的重置时间（最长 8 天）；没说就 15 分钟 |
| 被限流 | 429 每分钟限制、too many requests、频率、过于频繁，或“20 秒后重试” | 是 | 到 `Retry-After`（最多信 1 小时）；没说就 1 分钟，反复出现时翻倍到 30 分钟 |
| 过载 | 529，503 overloaded | 是 | 30 秒，最多 1 分钟 |
| 账号被限制 | organization has been disabled、account suspended、账号被封禁 | 是 | 2 小时 |
| 密钥无效 | 其余 401、403 | 是 | 直到管理员重置或换密钥 |
| 上游出错 | 其余 5xx、408、2xx 却返回 HTML 页面、连接失败 | 是 | 1 分钟，反复出错翻倍到 10 分钟 |
| 拒绝这次请求 | 451、不支持所在地区 | 是 | 不休息 |
| 请求本身有问题 | 其他 400、404 等 | 否，原样返回 | 不休息 |

5xx 里带 `usage_limit_reached`、`RESOURCE_EXHAUSTED` 的按额度用完处理。

重置时间从这些地方读，取最晚的那个：`retry-after`、`anthropic-ratelimit-*-reset`、`x-ratelimit-reset-*`，以及报错正文里的 `resets_at`、`resets_in_seconds`、“resets in 3h20m”、“resets at 2027-01-01 00:00:00 UTC+8”、“将在 … 重置”、智谱的“您的限额将在 … 重置”（按北京时间）。

## 全部在休息时

如果所有账号都在休息，并且有账号是因为限流、过载、上游出错这类会很快过去的原因、按猜测时长在休息，就挑最早结束的那个试一次，不直接回 429。试成功就恢复正常。上游明确给了时间的休息，以及没余额、额度用完、账号被限制，都会等到时间到。

## 限流结束后排在哪

池的 `rate_limit_placement`：

- `keep_place`（默认）：回到原来的位置。
- `to_back`：排到所有没被限流的账号后面，让负载轮转，而不是每次都回到第一个。

## 不做的

- 回复已经开始发给 Agent 之后的出错不换号，Agent 不会收到来自两个账号的半段回复。
- 流里中途出现的 `resets_at` 暂不读取。
