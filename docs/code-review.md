# OpenMirasim 全仓深度代码 Review 报告（`main @ b8eea47` + PR #50 审查与修复追踪）

> **审查基线**：`origin/main` `b8eea47ca3dc2958820bc55d33f2665de5a4de18`（共 473 个受控文件；涵盖 Phase 0–4 既有模块及 `426668f` 之后合入的 PR #37–#49：订阅池与故障转移/会话保持、共享模型额度账本、团队邀请与逐会话访问控制、多人频道/私信与 Mira Bot 编排、外部 Agent 共享 `om-cli acp`、产物库/事项/待处理收件箱/会话分叉重跑、连接码与 `om-tunnel` / `om-gateway` 私有节点网关、Tauri 桌面本机服务端托管、Android APK 构建与移动端胶囊布局），并于 `4c62217` 补充审查合并了 **PR #50（`feat/mobile-device-fit`）**。
> **审查范围**：全部 6 个 Rust Workspace Crates（`om-core`、`om-server`、`om-cli`、`om-gui-bridge`、`om-tunnel`、`om-gateway`）、`apps/tauri`（桌面端 + Android）、`apps/web`（Web 工作台 + 移动端 + PWA Service Worker）、`scripts/`、`.github/workflows/` 及 `tests/e2e/`。

---

## 0. PR #50 审查结论与分批修复 PR 追踪

- **PR #50（`feat/mobile-device-fit` → 已合并至 `main @ 4c62217`）**：整体实现简洁清晰，安全区 / 底部圆角 / 系统暗色与动态主色桥接设计合理。审查中发现的 3 处轻度可打磨点（① Android `system_accent1_200` 在暗色模式下配白色按钮前景对比度偏低，改由 `--accent` 固定 `system_accent1_600` 并新增主题感知 `--accent-text`；② `MainActivity.kt.in` 补齐 `density.coerceAtLeast(1f)`、`maxOf(BOTTOM_LEFT, BOTTOM_RIGHT)` 圆角及 `onDestroy` 释放 `webViewRef`；③ `android-main-activity.py` 显式 `encoding="utf-8"`）已纳入下述 PR 3 同步打磨。
- **零冲突分批修复 PR 追踪**：
  - **PR #51（`fix/review-gateway-proxy`）**：修复网关、Noise 隧道、本地守护与订阅池 / 模型额度代理高危缺陷（P0-5、P0-7、P0-9、P0-10、P1-1/2/4/7/8/10/11/12/13、P2-3/4）。
  - **PR #52（`fix/review-server-security`）**：修复服务端 CORS/WS 放行、Mira Bot / 外部 Agent / GUI 桥接沙箱、手动触发归属与团队/PTY/会话可靠性缺陷（P0-1、P0-2、P0-3、P0-4、P0-6、P1-14 ~ P1-21、P2-5/7/9）。
  - **本 PR（`fix/review-frontend-tauri`）**：修复 Web 工作台、移动端导航、Tauri 桌面/Android 壳、CLI 终端转义注入及 PR #50 细节打磨（P0-1 调试侧、P0-8、P0-11、P1-6、P1-8、P1-22/24/25/26、P2-10/11），并归档本审查报告。

---

## 1. 总体评估、正向亮点与修复规划

### 1.1 正向架构亮点（已逐行核验稳健）

1. **逐会话访问控制（`session_sharing`）覆盖完整**：`VISIBLE` / `CONTROL` / `APPROVER` 谓词已贯穿会话列表、事件流、`/ws/events`、`/ws/pty`、审批结算、Worktree/Diff、产物库、待处理收件箱、会话分叉链、定时任务与跨会话派发；私密会话对非拥有者严格隐藏为 `404`。
2. **团队邀请并发与权限边界扎实**：`claim_team_join` / `submit_team_join` / `decide_team_join` 在单写线程 `BEGIN IMMEDIATE` 事务内原子重验成员上限、使用次数、角色分配边界（`Admin` 不可越权邀请/审批 `Admin`/`Owner`）及签发/审批令牌活性；邀请码与认领凭据均采用 256-bit CSPRNG + SHA-256 哈希落库。
3. **外部共享前缀隔离与无 XSS 产物下发**：`omag_` 外部共享令牌在 `authenticate_secret` 中与 `omt_` 成员令牌严格隔离；外部共享会话强制 `SandboxMode::Bwrap`；产物内容以鉴权 JSON Base64 + 7 种白名单 MIME + `X-Content-Type-Options: nosniff` 返回，前端 `MarkdownContent` 与 `ArtifactsLibrary` 均无存储型 XSS 面；`httpClient.ts` 与 `teamClient.ts` 的路径参数全部经 `encodeURIComponent` 编码。

### 1.2 问题总体统计

| 严重级别 | 数量 | 核心风险概览 |
| --- | :---: | --- |
| **P0（阻断级安全逃逸 / 权限绕过 / 核心链路断连 / 不可逆凭据丢失）** | **11** | Tauri/Android CORS+WS 断连、Mira Bot `OM_DATA_DIR` `cwd` 暴露、外部 Agent 绕过审批、`om-gui-bridge` `--ro-bind / /` 跨成员泄密、订阅池 SSRF 与装配缺口、共享额度 `Unverified` 欠费/跨成员盗刷、`failover` 溢出与 8 天锁池、Tauri 一次性令牌擦除、`om-gateway` 流配额泄漏与 IPv6 限流锁死、`local_guard` `0.0.0.0` DNS Rebinding、移动端 `MobileNav` 切换失效 |
| **P1（高危安全边界 / 并发死锁 / 计费失真 / 资源泄漏 / 交互故障）** | **26** | Noise 隧道半关闭/截断/无读超时、网关宿主抢注与 XFF 绕过、Windows 孤儿进程树、Android 明文令牌与云备份、AEAD AAD 弱绑定与 `'held'` 额度泄漏、外部共享过期不杀会话、邀请 120 次打死、禁用成员不回收会话/PTY、Mira Bot `QueuePaused` 死锁、Workspace Skill 无隔离、分叉 512 行截断、PTY PID 复用误杀、`bwrap` Node 符号链接断裂、前端 `#join=`/回环链接/`WorktreeDrawer`/暗色气泡等 |
| **P2（健壮性 / 供应链锁定 / 索引优化 / 边界打磨）** | **12** | Android CI/脚本未锁版本与 NDK 不一致、`open_gateway` 并发重入、Windows DACL、池重置/未计量配额/分片脱敏、1:1 私信 `404` 链接与待处理噪声、SQLite 外键/索引、大小写不敏感 `.git`、`SplitWorkbench` 副窗格通知、Playwright 覆盖缺口等 |

### 1.3 建议修复拆分方案（5 个零冲突并行 PR）

| PR 批次 | 负责子域 | 涉及路径（互斥拆分） | 涵盖问题 |
| --- | --- | --- | --- |
| **PR A** | 网关、Noise 隧道与本地守护 | `crates/om-gateway/`、`crates/om-tunnel/`、`crates/om-server/src/api/local_guard.rs` | P0-9, P0-10, P1-1 ~ P1-4, P1-7, P1-8(guard), P2-3(tunnel) |
| **PR B** | 订阅池装配、模型额度与代理安全 | `crates/om-server/src/proxy/`、`crates/om-server/src/db/{pools,credits}.rs`、`crates/om-server/src/api/{credits,usage_dashboard}.rs`、`crates/om-server/src/main.rs` | P0-5, P0-6, P0-7, P1-9 ~ P1-13, P2-3(main), P2-4 |
| **PR C** | 团队协作、外部 Agent、沙箱与核心后端 | `crates/om-server/src/{team.rs,orchestrator/,scheduler/,pty/,sandbox/,workspace/,acp/}`、`crates/om-server/src/db/{mod,team*,agent_shares,session_*,attention,issues,artifacts,migrations*}.rs`、`crates/om-server/src/api/{mod,ws,pty_ws,hub,agent_shares,team*,attention,issues}.rs`、`crates/om-gui-bridge/` | P0-1, P0-2, P0-3, P0-4, P1-14 ~ P1-21, P2-5 ~ P2-9 |
| **PR D** | Web 工作台、移动端 UI 与 PWA | `apps/web/`、`tests/e2e/` | P0-8(web), P0-11, P1-22 ~ P1-26, P2-10 ~ P2-12(e2e) |
| **PR E** | Tauri 桌面/Android 壳、CLI 与 CI 脚本 | `apps/tauri/`、`crates/om-cli/`、`scripts/`、`.github/workflows/` | P0-1(local_server), P0-8(tauri), P1-5, P1-6, P1-8(cli), P2-1, P2-2, P2-12(cli/tauri) |

---

## 2. P0：阻断级缺陷清单与详解（11 项）

### 2.1 P0 汇总表

| ID | 归属 PR | 模块 | 核心问题摘要 |
| --- | :---: | --- | --- |
| **P0-1** | PR C / E | `api/{mod,ws,pty_ws,local_guard}` + `tauri/local_server` | 打包态 Tauri 桌面端与 Android APK 缺失 `CorsLayer` 放行且被 `validate_ws_origin` 以 `403` 拒连 |
| **P0-2** | PR C / B | `team.rs` + `orchestrator/mod.rs` + `api/pty_ws.rs` + `main.rs` | Mira 协调器与无工作区助手默认将 `OM_DATA_DIR` 设为 `cwd` 并优先走 `Direct` 沙箱，暴露库/密钥与宿主 PTY |
| **P0-3** | PR C | `orchestrator/mod.rs` + `harness/{stream_cli,cc,codexcli}.rs` | 外部 Agent 共享未检 `native_approval`，`cc` / `codexcli` 完全绕过 `ApprovalPolicy::ask_always()` |
| **P0-4** | PR C | `om-gui-bridge/src/lib.rs` | X11 `bwrap` 以 `--ro-bind / /` 挂载宿主根目录，击穿同 UID 下跨成员 `0700` Profile 与 `$OM_DATA_DIR` 隔离 |
| **P0-5** | PR B | `proxy/{mod,pool}.rs` + `main.rs` + `api/mod.rs` | 订阅池 `ExternalRelay`/`egress_proxy_url` 无 SSRF 与 DNS Rebinding 校验；且订阅池未接入 `main.rs` 与 `/api/v1/pools` |
| **P0-6** | PR B / C | `proxy/{credit_meter,mod}.rs` + `db/credits.rs` + `actor.rs` + `scheduler/mod.rs` | 流末尾断连或大响应降级 `Unverified` 可 `100x+` 欠费绕过；共享会话 `CreditTurn` 与手动触发定时任务可跨成员盗刷 |
| **P0-7** | PR B | `proxy/{failover,mod}.rs` | `reset_in_body` 未检查整数乘法溢出 Panic/回绕；回显型 `400 Bad Request` 可零成本批量锁池长达 8 天 |
| **P0-8** | PR D / E | `tauriBridge.ts` + `tauri/{lib,local_server}.rs` + `main.rs` + `JoinSpace.tsx` | 删“本机”配置误删钥匙串、钥匙串失败仍删 `owner.token` / `clearJoin`，导致一次性令牌不可逆丢失与永久锁库 |
| **P0-9** | PR A | `om-gateway/src/lib.rs` | 客户端半开断连永久泄漏 `Host.streams`（256 次即 `503` 打死节点）；IPv6 `/128` 限流表无界膨胀并拖垮全局同步锁 |
| **P0-10** | PR A | `api/local_guard.rs` + `api/mod.rs` | `0.0.0.0` / `[::]` 绑定未配 `OM_ALLOWED_HOSTS` 时用未验证 `Host` 头推导同源 `Origin`，可被 DNS Rebinding 绕过 |
| **P0-11** | PR D | `apps/web/src/App.tsx` + `TeamWorkspace.tsx` | 移动端 `MobileNav` 在“主页”（待处理）与“项目”（频道）间切换视图失效 |

---

### 2.2 P0 逐项技术明细

#### [P0-1] 打包态 Tauri 桌面端与 Android APK 因缺失 `CorsLayer` 放行及 WebSocket `Origin` 拒绝而全量断连
- **位置**：[`api/mod.rs:324-339`](../crates/om-server/src/api/mod.rs#L324-L339)、[`api/mod.rs:381-412`](../crates/om-server/src/api/mod.rs#L381-L412)、[`api/ws.rs:57-66`](../crates/om-server/src/api/ws.rs#L57-L66)、[`api/pty_ws.rs:92-101`](../crates/om-server/src/api/pty_ws.rs#L92-L101)、[`api/local_guard.rs:25-29, 77-91`](../crates/om-server/src/api/local_guard.rs#L25-L29)、[`local_server.rs:103-113`](../apps/tauri/src-tauri/src/local_server.rs#L103-L113)
- **触发机理**：
  1. 打包态 Tauri WebView 的 Origin 在 macOS/Linux/iOS 为 `tauri://localhost`，在 Windows/Android 为 `http://tauri.localhost` 或 `https://tauri.localhost`，前端直接通过浏览器 `fetch()`（带非简单请求头 `Authorization: Bearer ...` / `Content-Type: application/json` 触发强制 `OPTIONS` 预检）与 `new WebSocket(...)` 访问 `http://127.0.0.1:<port>`（本机 sidecar 或网关隧道）或远端 `https://` 服务端。
  2. `local_guard.rs` 虽将 `DESKTOP_ORIGINS` 加入白名单，但 `build_router_with_extensions`（`api/mod.rs:324-339`）仅在设置 `OM_CORS_ORIGIN` 时挂载单一 Origin 的 `CorsLayer`；默认配置与 `LocalServer::start` 均不设 `OM_CORS_ORIGIN`，导致全部 REST 预检无 `Access-Control-Allow-Origin` 被 WebView 拦截。
  3. WebView 发起的 WebSocket 握手始终附带 `Origin` 头，而 `validate_ws_origin`（`api/mod.rs:381-412`）未包含 `DESKTOP_ORIGINS`，比对 `Origin` 主机（`localhost` / `tauri.localhost`）与 `Host`（`127.0.0.1:<port>`）失败，导致 `/ws/events` 与 `/ws/pty/{id}` 全量返回 `403 Forbidden`。
  4. `cargo tauri dev`（`devUrl: http://127.0.0.1:5173`）连接动态端口本机服务端时，因 `LocalServer::start` 未传 `OM_CORS_ORIGIN`，`local_guard` 也会因端口不匹配返回 `403`。
- **修复建议**：
  - 在 `build_router_with_extensions` 始终挂载 `CorsLayer`，使用 `AllowOrigin::list` 默认放行 `DESKTOP_ORIGINS` 及可选的 `allow_cors_origin`。
  - 抽取 `local_guard::HostPolicy::origin_ok` 与 `validate_ws_origin` 共用的 Origin 白名单校验逻辑，同步允许 `DESKTOP_ORIGINS`。
  - 在 `LocalServer::start` 的调试模式（`cfg!(debug_assertions)`）下自动透传 `OM_CORS_ORIGIN=http://127.0.0.1:5173`。

#### [P0-2] Mira Bot 协调器与无工作区团队助手默认将 `OM_DATA_DIR` 设为 `cwd` 并优先走 `Direct` 沙箱，暴露 `openmirasim.db` / `host.key` 与宿主机 PTY
- **位置**：[`team.rs:328-338, 401-409, 430-450`](../crates/om-server/src/team.rs#L430-L450)、[`orchestrator/mod.rs:504-521`](../crates/om-server/src/orchestrator/mod.rs#L504-L521)、[`api/pty_ws.rs:170-183`](../crates/om-server/src/api/pty_ws.rs#L170-L183)、[`main.rs:225-231, 464-490`](../crates/om-server/src/main.rs#L225-L231)
- **触发机理**：
  1. `TeamService::session_config`（`team.rs:431-447`）将 `cwd` 设为 `self.db().path().parent()`（即存放 `openmirasim.db`、`host.key`、`hub-registry.json`、`push-subscriptions.json` 与全员 `worktrees/`/`homes/`/`pty/` 的 `OM_DATA_DIR`），且只要 `allow_direct_sandbox()` 为真就强制选 `SandboxMode::Direct`（即便宿主机 `bwrap` 可用）。
  2. `create_session_with_access`（`orchestrator/mod.rs:504-506`）仅在 `branch || workspace_id.is_some() || sandbox == SandboxMode::Bwrap` 时调用 `WorkspaceManager::prepare`。当 `Direct` 且 `workspace_id == None` 时，Agent 直接在 `OM_DATA_DIR` 内启动。
  3. `model_proposal`（`team.rs:328-329`）强制清空 `config.workspace_id = None`；若协调器使用无 `native_approval` 的 `cc` / `codexcli`，`WaitingApproval` 不会触发，群聊上下文中的提示词注入即可读取当前目录下的数据库与私钥并在回复中回显。
  4. `main.rs:225-231` 仅禁止非回环绑定开启 `OM_ALLOW_DIRECT_SANDBOX=1`，却允许与 `OM_GATEWAY_URL`（经回环暴露给远端成员）同时开启；远端普通 `Member` 委派无工作区助手后，打开该会话的 `/ws/pty/{id}`（`api/pty_ws.rs:170-183` 回退至 `session.config.cwd`）即可直接获得 `OM_DATA_DIR` 下的宿主机交互 Shell。
- **修复建议**：
  - 严禁将 `db.path().parent()` 作为会话 `cwd`；只要 `workspace_id.is_none()` 且配置了 `WorkspaceManager`（含 `Direct` 模式），一律分配独立临时 scratch 目录。
  - `TeamService::session_config` 优先使用 `SandboxMode::Bwrap`（当宿主已探测到可用 `bwrap` 时），仅在无 `bwrap` 且允许 `Direct` 时回退。
  - `main.rs` 拒绝 `OM_ALLOW_DIRECT_SANDBOX=1` 与 `OM_GATEWAY_URL` 同时启动（除非显式确认高危覆盖）；协调器强制要求 `harness.capabilities().native_approval == true`。

#### [P0-3] 外部 Agent 共享（`OM_AGENT_SHARE_TOKEN`）漏检 `native_approval`，使用 `cc` / `codexcli` 时完全绕过 `ApprovalPolicy::ask_always()` 审批门禁
- **位置**：[`orchestrator/mod.rs:429-484`](../crates/om-server/src/orchestrator/mod.rs#L429-L484)、[`harness/stream_cli.rs:68-76`](../crates/om-server/src/harness/stream_cli.rs#L68-L76)、[`harness/cc.rs:113-115`](../crates/om-server/src/harness/cc.rs#L113-L115)、[`harness/codexcli.rs:111-113`](../crates/om-server/src/harness/codexcli.rs#L111-L113)
- **触发机理**：外部访客会话设置 `requester_approvals_only: true`（映射为 `ApprovalPolicy::ask_always()`），目的是确保匿名持有 `OM_AGENT_SHARE_TOKEN` 的外部客户端无法在未经空间管理员审批的情况下读取私有仓库文件、写文件或执行命令。但 `require_shareable_harness`（`orchestrator/mod.rs:429-444`）仅拒绝 `remote_screen`，漏检 `harness.capabilities().native_approval`。内置 `cc` 和 `codexcli` 的 `native_approval` 均为 `false`，从不发出 `HarnessEvent::PermissionRequested`，导致审批门禁形同虚设，外部调用方可无审批读出挂载仓库内容并外发。
- **修复建议**：在 `Orchestrator::require_shareable_harness` 中强制要求 `harness.capabilities().native_approval == true`，拒绝共享不支持原生工具审批拦截的 Harness。

#### [P0-4] `om-gui-bridge` 的 `bwrap` 沙箱以 `--ro-bind / /` 挂载宿主根目录，击穿同 UID 下跨成员 `0700` Profile 隔离并暴露 `$OM_DATA_DIR`
- **位置**：[`om-gui-bridge/src/lib.rs:5, 271-289, 724-759`](../crates/om-gui-bridge/src/lib.rs#L724-L759)
- **触发机理**：`om-gui-bridge` 所有会话均以守护进程同一宿主 OS UID 运行。`spawn_x11_session`（`lib.rs:737-759`）执行 `bwrap --ro-bind / /` 后仅叠加 `--bind <profile_dir>`，既未遮蔽 `profile_root`、`/home`、`/root` 和 `$OM_DATA_DIR`，也未启用 `--unshare-user` / `--unshare-ipc`。同 UID 下 `0700` / `0600` 权限不阻止读访问，任意成员的 GUI 进程可通过只读 `/` 直接遍历其他成员的 `profile_root/<other_member>`（窃取登录态、Cookie、`.run/xauth-*` MIT-MAGIC-COOKIE-1 及 `.run/vncpw-*`）并读取宿主机 `openmirasim.db`。同时 `valid_cwd`（`lib.rs:724-728`）使用跟随符号链接的 `p.is_dir()` 后直接 `--bind`。
- **修复建议**：改用与 `BwrapSandbox` 一致的最小系统只读目录白名单（或至少在 `--bind <profile_dir>` 之前用 `--tmpfs` 遮蔽 `profile_root`、`$OM_DATA_DIR`、`/home`、`/root`），补齐 `--unshare-ipc` / `--unshare-uts` / `--unshare-user`，并用 `symlink_metadata` 校验 `cwd` 非符号链接。

#### [P0-5] 订阅池 `ExternalRelay` 与 `egress_proxy_url` 缺少内网/元数据/回环 SSRF 与 DNS Rebinding 防护，且核心二进制与 REST 路由尚未装配
- **位置**：[`proxy/mod.rs:264-282, 447-456, 842-847, 923-927, 1145-1169`](../crates/om-server/src/proxy/mod.rs#L264-L282)、[`proxy/pool.rs:1119-1135, 1166-1189`](../crates/om-server/src/proxy/pool.rs#L1119-L1135)、[`main.rs:285-341`](../crates/om-server/src/main.rs#L285-L341)、[`api/mod.rs:205-316`](../crates/om-server/src/api/mod.rs#L205-L316)
- **触发机理**：
  1. **SSRF 与 DNS Rebinding**：不同于 [`api/push.rs:67-175`](../crates/om-server/src/api/push.rs#L67-L175)，`parse_upstream_base` 与 `PoolRouter::validate_egress` 未拦截回环（`127.0.0.0/8`、`::1`）、云元数据（`169.254.169.254`）、RFC1918 私网、CGNAT 与 IPv6 ULA；均放行明文 `http://`，`validate_egress` 还放行在宿主机侧解析 DNS 的 `socks5://`；且 `reqwest::Client` 未挂连接期 DNS 解析 IP 复核。`KeyProxy::handle` 转发 `GET/POST/PUT/PATCH/DELETE` 与自定义头并回传响应体，多空间或托管环境下可经 `ExternalRelay` 读写宿主机内部服务（如 `om-gui-bridge`）及云元数据。
  2. **端到端装配缺口**：`proxy/pool.rs`、`db/pools.rs` 与迁移 `v9/v20/v21` 虽已入库，但 `main.rs` 从未初始化 `CredentialCipher::from_env()` / `PoolRouter::load` 或调用 `KeyProxy::start_full`，也无法在无静态环境变量 Key 时为纯订阅池 Provider 启动代理，`api/mod.rs` 亦未挂载 `/api/v1/pools` 路由。
- **修复建议**：抽取 `api/push.rs` 的外网 IP/主机校验供 `parse_upstream_base`、`validate_egress` 及自定义 `reqwest::dns::Resolve` 复用（外部中转强制 `https://`、代理拒绝 `socks5://` 仅允 `socks5h://`）；同步在 `main.rs` 与 `api/` 完成订阅池启动装配与 `/api/v1/pools` 路由接入。

#### [P0-6] 共享模型额度存在 `100x+` 欠费绕过（流末尾断连 / 大响应降级 `Unverified` 仅扣 `rate.reserve`）及共享会话 `CreditTurn` 跨成员盗刷
- **位置**：[`db/credits.rs:517-525`](../crates/om-server/src/db/credits.rs#L517-L525)、[`proxy/credit_meter.rs:24-56, 299-336, 425-456, 485-545`](../crates/om-server/src/proxy/credit_meter.rs#L299-L336)、[`proxy/mod.rs:876-883`](../crates/om-server/src/proxy/mod.rs#L876-L883)、[`orchestrator/actor.rs:212-220, 334-359, 459-469`](../crates/om-server/src/orchestrator/actor.rs#L212-L220)、[`scheduler/mod.rs:299-313, 508`](../crates/om-server/src/scheduler/mod.rs#L299-L313)
- **触发机理**：
  1. **`Unverified` 欠费绕过**：`settle_model_credit`（`db/credits.rs:524`）对 `Unverified` 仅按固定 `rate.reserve` 结算且不记欠额。SSE 流式协议的 `usage` 仅在末尾帧出现（全部回答内容已下发完毕）：沙箱内进程读完正文（或命中自定义 `stop` 序列）后立即断开 TCP，触发 `PendingCharge::drop` 按 `Unverified` 结算；此外 `/v1/responses` 的 `response.completed` 单帧超过 `1 MiB`（`MAX_EVENT_BYTES`）或非流式 JSON 超 `8 MiB`（`MAX_JSON_BYTES`）时，采集器静默放弃解析并仍放行完整响应，最终仅按单次 `reserve` 扣款，可造成百倍欠费且不触发成员上限。
  2. **跨成员 `CreditTurn` 盗刷**：同一会话共享单个 24h `ost_...` 通行证与一个可变 `CreditTurn` 槽位。共享会话中成员 A 在其轮次内启动后台常驻脚本，待成员 B 或 Owner 发起下一轮时后台脚本发出的模型请求即直接扣在 B/Owner 账上（Steer 切轮时的延迟重试同理）；同时 `Admin` 手动 `trigger` `Owner` 创建的定时任务时（`scheduler/mod.rs:299-313, 508`），账单记在 `Owner` 名下而非触发者 `Admin`。
- **修复建议**：
  - 客户端断连后在后台短窗口继续排空上游尾帧获取 `usage`；在 `admit` 阶段按请求体输入上界 + 强约束 `max_tokens`/`max_output_tokens` 动态计算 `reserve`（不低于 `rate.reserve`），并保留 Anthropic `message_start` 已观测到的输入消耗；改用流式/定向提取大包 `"usage"`。
  - 开启共享模型额度时，将多成员协作收敛到分支会话（单会话单计费归属），或在换人切轮前终止残留进程组并按轮次签发独立凭据；手动 `trigger` 定时任务按触发人 `by` 扣费。

#### [P0-7] `failover::reset_in_body` 存在未检查整数乘法溢出 Panic/回绕，且回显型 `400 Bad Request` 可将池内账号批量锁死长达 8 天
- **位置**：[`proxy/failover.rs:148-154, 316-332, 371-375, 407-417`](../crates/om-server/src/proxy/failover.rs#L316-L417)、[`proxy/mod.rs:1313-1327`](../crates/om-server/src/proxy/mod.rs#L1313-L1327)
- **触发机理**：
  1. `failover.rs:372, 374` 直接对 JSON 中的 `resets_at` 计算 `at * 1000`（未像第 381 行使用 `saturating_mul`），`failover.rs:413-415` 对无上限 `\d+` 解析结果直接计算 `n(1) * 86_400` 与 `secs * 1000`。当上游或中转返回纳秒级时间戳或超大整数时，在 debug/开启溢出检查构建下直接 panic 终止请求任务，release 下有符号回绕。
  2. `classify()`（`failover.rs:316-332`）对 `400..500` 响应原文做无锚关键字匹配（`RESTRICTED_WORDS`、`BROKE_WORDS`、`insufficient_quota` + `RESETS_WHEN`）。OpenAI/Anthropic 的 `400` 报错常原样回显非法参数名（如 `tools[0].function.name`），恶意或异常请求夹带相应词汇触发 `400` 回显时，`forward_pooled` 会在单次请求内依次重放 4 个账号并将其标记为 `Exhausted`（最长休息 `LONGEST_QUOTA_MS = 8 天` 且 `named = true` 屏蔽提前探测恢复），而最终 `400` 结算为 `Rejected`（0 额度成本）。
- **修复建议**：`reset_in_body` 全面改用时间戳量纲判别与 `checked_mul`/`saturating_mul`/`saturating_add`；切号判定排除 `404/405/409/413/415/422`，对 `400` 仅匹配厂商结构化错误码且不解析 `400` 正文里的重置日期。

#### [P0-8] Tauri 本机服务端与加入空间存在 3 处不可逆一次性令牌擦除/丢失，可永久锁死本机数据库或新成员账号
- **位置**：[`tauriBridge.ts:180-221`](../apps/web/src/desktop/tauriBridge.ts#L180-L221)、[`apps/tauri/src-tauri/src/lib.rs:99-135`](../apps/tauri/src-tauri/src/lib.rs#L99-L135)、[`local_server.rs:150-155`](../apps/tauri/src-tauri/src/local_server.rs#L150-L155)、[`main.rs:71-83, 259-276`](../crates/om-server/src/main.rs#L259-L276)、[`JoinSpace.tsx:111-120`](../apps/web/src/components/JoinSpace.tsx#L111-L120)
- **触发机理**：
  1. **误删“本机”配置永久抹掉 Owner 令牌**：Rust 的 `delete_server_profile`（`lib.rs:107`）专门跳过 `LOCAL_PROFILE_ID` 以保护仅首次建库生成的本机 Owner 令牌，但前端 `tauriBridge.ts:185` 在之前先无条件调用无保护的 `delete_profile_token`，点击“本机”卡片旁垃圾桶图标即永久擦除钥匙串中的本机令牌，后续无法再连入已有 `openmirasim.db`。
  2. **钥匙串写入失败仍删 `owner.token` / 陈旧文件冲突**：`local_server.rs:150-155` 在检查 `saved?` 前就执行 `remove_file(&token_file)`（Linux 钥匙串未解锁或 macOS 取消授权即丢令牌）；同时 `main.rs:259-265` 先在 SQLite 提交 Owner 再以 `create_new(true)` 写文件，残留旧 `owner.token` 会致启动报错且下次启动导入错误旧令牌。
  3. **加入空间静默丢新成员令牌**：`JoinSpace.tsx:116-119` 忽略 `saveProfileTokenToKeychain` 返回 `false` 并立即执行 `clearJoin()`（清掉 `sessionStorage` 中的认领凭据，且 Tauri 模式下 `App.tsx` 不写 `localStorage`），重启即永久丢失新成员令牌；此外非网关直连加入时漏调 `saveServerProfile`。
- **修复建议**：删除 `tauriBridge.ts:185` 的冗余 `delete_profile_token` 调用，并在 `lib.rs:130` 与 `ConnectView.tsx:244` 双向保护 `LOCAL_PROFILE_ID`；`local_server.rs` 仅在 `save_token` 成功后删除 `owner.token` 并在全新建库前清理陈旧文件；`JoinSpace.tsx` 在钥匙串保存失败时阻断 `clearJoin()` 并提示用户，且无论直连或网关均保存 Profile。

#### [P0-9] `om-gateway` 客户端半开断连永久泄漏 `Host.streams` 配额（256 次即 `503` 打死节点），且 IP 限流表在 IPv6 `/64` 下无界膨胀与全局锁退化
- **位置**：[`om-gateway/src/lib.rs:91, 105, 151-165, 258-271, 347-409`](../crates/om-gateway/src/lib.rs#L347-L409)
- **触发机理**：
  1. **取消安全缺失永久锁死节点**：`client()`（`lib.rs:364-393`）先递增 `h.streams += 1` 并插入 `pending`，随后 `await` `control.send(open)` 与 10 秒 `timeout(OPEN_TIMEOUT, rx)`，但仅对 `ClientSlot` 实现了 `Drop`，对 `h.streams` / `pending` 无 `Drop` 守卫。客户端在等待宿主回连期间主动关闭 TCP 会导致 Axum 取消 handler future，永远跳过 `release()`；累计 256 次即永久卡满 `max_streams_per_host` 返回 `503`。此外宿主重连时 `run_control` 将新 `Host.streams` 置 `0`，旧代次流结束时 `release()` 未核对 `generation`，会反向扣减新代次计数。
  2. **IPv6 `/128` 限流绕过与全局锁 $O(N^2)$ 卡死**：`admit()`（`lib.rs:151-165`）按完整 `/128` 地址建桶（单个 IPv6 `/64` 前缀拥有 $2^{64}$ 个独立配额），且表长达到 `10,000` 后每次请求均持全局同步 `std::sync::Mutex` 全表扫描 `retain`（60 秒内活跃项无法释放）并继续无上限插入新键，导致内存无限增长与全局锁阻塞。
- **修复建议**：为 `(gw, host, generation, stream_id)` 增加 RAII `StreamSlot` `Drop` 守卫并在 `release` 中校验 `generation`（或在宿主重连时继承活跃计数）；将 IPv6 归一化至 `/64` 前缀，为 `clients` 引入硬容量上限/LRU 淘汰与定时节流清理。

#### [P0-10] `local_guard` 在非回环绑定（`0.0.0.0` / `[::]`）未设 `OM_ALLOWED_HOSTS` 时由未验证 `Host` 头推导同源 `Origin`，可被 DNS Rebinding 绕过
- **位置**：[`api/local_guard.rs:54, 65-91`](../crates/om-server/src/api/local_guard.rs#L54-L91)、[`api/mod.rs:397-411`](../crates/om-server/src/api/mod.rs#L397-L411)
- **触发机理**：当 `om-server` 监听 `0.0.0.0:4939` 或 `[::]:4939`（同时接受 `127.0.0.1` 与局域网连接）且未配置 `OM_ALLOWED_HOSTS` 时，`loopback_only` 为 `false`，`host_ok`（`line 74`）放行任意 `Host: evil.example:4939`。紧接着 `origin_ok`（`lines 86-90`）与 `validate_ws_origin`（`api/mod.rs:402-408`）直接用未经白名单校验的 `Host` 拼接期望同源，导致攻击页面 `Origin: http://evil.example:4939` 通过全部同源/CSWSH 检查。
- **修复建议**：非回环绑定要求显式配置 `OM_ALLOWED_HOSTS`（或在未配置时仅允许回环名称与字面量 IP 作为 `Host`，拒绝任意 DNS 域名），严禁以未在白名单中的任意域名 `Host` 作为同源判据。

#### [P0-11] 移动端胶囊导航（`MobileNav`）无法在“主页”（待处理）与“项目”（频道）间切换视图
- **位置**：[`apps/web/src/App.tsx:778-805`](../apps/web/src/App.tsx#L778-L805)、[`TeamWorkspace.tsx:46-52`](../apps/web/src/components/TeamWorkspace.tsx#L46-L52)
- **触发机理**：在 `<= 768px` 移动端已登录团队服务端时，点击 `MobileNav` 的“主页”与“项目”会切换 `App.tsx` 中的 `workspaceEntry`（`"attention"` / `"room"`）并作为 `initialView` 传给无 `key` 的 `<TeamWorkspace>`。但 `TeamWorkspace.tsx:52` 仅在首次挂载时 `useState<View>(initialView)` 且无 `useEffect` 同步更新，导致胶囊栏高亮切换但主视图锁死在初次进入的子页（进入“事项/产物”后再点“主页”同样无反应）。
- **修复建议**：通过受控视图状态（或带递增序号的导航请求 `{ view, seq }`）驱动 `TeamWorkspace` 切换 `view`，并将当前活动视图同步回 `App.tsx` 以准确驱动 `mobileTab` 高亮。

---

## 3. P1：高危安全边界、并发竞态与核心缺陷（26 项）

### 3.1 网关、Noise 隧道、CLI 与桌面/移动端壳（P1-1 ~ P1-8）

- **[P1-1] `om-tunnel` `pump()` 破坏 TCP 半关闭且可被不可信网关静默截断**（[`om-tunnel/src/lib.rs:335-386`](../crates/om-tunnel/src/lib.rs#L335-L386)）：`tokio::select!` 在单向读取 EOF 时立即取消反向流（客户端写半关闭后收不到服务端响应）；且流结束仅凭未加密 WS `Message::Close` 判定，不可信网关可在任意 16 KiB 边界丢弃尾部密文并伪造 `Close` 使接收方按正常 EOF 处理。应改用 Noise 加密层认证 EOF 帧（0 字节密文或 1 字节帧类型前缀）并改为 `tokio::try_join!`。
- **[P1-2] `om-tunnel` 允许 64 MiB 默认 WS 帧缓冲、宿主控制通道缺读超时且 `open` 派发无并发/长度上限**（[`om-tunnel/src/lib.rs:261-287, 362-367, 400-416, 474-498`](../crates/om-tunnel/src/lib.rs#L261-L287)、[`om-gateway/src/lib.rs:253`](../crates/om-gateway/src/lib.rs#L253)）：`connect_async` 使用 64 MiB 默认上限，恶意网关或对端在 `pump` 检查长度前即可消耗巨量内存；`control_session` 无空闲读超时（NAT 静默断连后服务端永久假在线）；`open.open` 允许空串或超长 ID 并无限 `tokio::spawn`。应使用 `connect_async_with_config` 限制帧/消息为 `32 KiB`，为 `host_control` 补 `max_frame_size`/`max_message_size`，对 `control_session` 加 ~75s 读超时并给 `data_stream`/`serve_client` 加信号量并发上限。
- **[P1-3] `om-gateway` 宿主注册缺 `HostKey` 私钥持有证明且 `host_data` 未核验 `host_id`**（[`om-gateway/src/lib.rs:241-271, 307-324`](../crates/om-gateway/src/lib.rs#L241-L271)）：任意持有共享 `OM_GATEWAY_HOST_SECRETS` 的节点可抢注他人 `?host=<victim_host_id>` 覆盖在线路由引发重连风暴断连，且 `host_data` 取出 `pending` 时丢弃了存储的 `host_id`。应在 `host_control` 增加基于 `HostKey` 的挑战-响应证明，并校验 `host_data` 所属宿主身份。
- **[P1-4] `ConnectCode::decode` 未用 URL 解析器校验 `gw`（任意路径 WS SSRF）且公网允许明文 `ws://` 泄漏 `ticket`**（[`om-tunnel/src/lib.rs:214-216, 389-391`](../crates/om-tunnel/src/lib.rs#L214-L216)、[`android-network-config.py:18-23`](../apps/tauri/scripts/android-network-config.py#L18-L23)）：仅检查前缀 `ws://`/`wss://` 而未解析 URL，畸形 `gw` 含 `?`/`#` 可使 `dial()` 将 `/_om/h/<host>` 变为查询/锚点并携带 `Authorization: Bearer <ticket>` 拨号任意本机/内网 WS 端点；且 Android `network_security_config.xml` 不约束 Rust `tokio-tungstenite`，公网 `ws://` 会明文泄漏 `ticket`。应用 `url::Url` 严格校验并拒绝非回环 `ws://`。
- **[P1-5] Windows 下 `LocalServer::stop()` 直接 `TerminateProcess` 残留无沙箱孤儿进程树**（[`local_server.rs:103-122, 185-210`](../apps/tauri/src-tauri/src/local_server.rs#L185-L210)）：`stop()` 在 Windows 跳过优雅停机直接强杀，中断 SQLite 落盘并遗留以 `OM_ALLOW_DIRECT_SANDBOX=1` 运行的所有后台 Agent/PTY/MCP 子进程；Unix 上 Tauri 崩溃时亦会产生孤儿进程。应在 Windows 绑定 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` Job Object，并通过监听管道化 `stdin` EOF 实现跨平台优雅退出。
- **[P1-6] Android 端明文落盘 `omt_...` 令牌且开启默认 `android:allowBackup="true"`**（[`profiles.rs:253-307`](../apps/tauri/src-tauri/src/profiles.rs#L253-L307)、[`android-network-config.py:26-37`](../apps/tauri/scripts/android-network-config.py#L26-L37)）：移动端 `secret_store` 将原始令牌明文写入 `<app_data>/tokens/<id>`（且复用固定 `<id>.tmp` 存在并发写竞态），同时未在 `AndroidManifest.xml` 注入 `android:allowBackup="false"`，导致设备令牌被 Android Auto Backup 明文同步上云。应接入 Android Keystore 加密存储、使用唯一临时文件名，并在脚本中关闭 `allowBackup`。
- **[P1-7] `om-gateway` 的 `X-Forwarded-For` 多头伪造/畸形回退、票据先于限流、慢宿主阻塞与启动校验缺口**（[`om-gateway/src/lib.rs:137-148, 333-345, 375`](../crates/om-gateway/src/lib.rs#L137-L148)、[`om-gateway/src/main.rs:70-75`](../crates/om-gateway/src/main.rs#L70-L75)）：`headers.get("x-forwarded-for")` 只读首个头（多头代理场景下客户端可伪造）；畸形头回退至代理本机 IP 消耗共享桶；`ticket_ok` 在 `admit` 之前执行允许无限撞库；`control.send(open).await` 无超时可被慢宿主卡死；`OM_GATEWAY_CLIENT_TICKETS` 漏做 64 位 hex 格式校验且 `Gateway::new` 未统一小写。应改读 `get_all(...).last()`、畸形即 `400`、先限流再验票、`try_send`/加超时并补齐票据摘要校验。
- **[P1-8] `local_guard` 未兼容 HTTP/2 `:authority` 与重复 `Host` 头；`om-cli` 存在断连丢 `cancel`、明文/代理泄密与 TUI 转义注入**（[`api/local_guard.rs:94-111, 133-138`](../crates/om-server/src/api/local_guard.rs#L94-L111)、[`acp_bridge.rs:478-493, 721-731`](../crates/om-cli/src/acp_bridge.rs#L721-L731)、[`ctl.rs:565-595`](../crates/om-cli/src/ctl.rs#L565-L595)、[`tui.rs:154-264, 374-381, 437-443, 861-868`](../crates/om-cli/src/tui.rs#L154-L264)）：`local_guard` 应拒绝多个 `Host` 头并兼容 HTTP/2 `req.uri().authority()`；`acp_bridge` 在编辑器同时关闭 stdin/stdout 时 `writer` 报 `BrokenPipe` 通过 `try_join!` 提前中断远端 `api.cancel`；`ctl`/`tui` 允许非回环明文 `http://` 且回环未设 `.no_proxy()`（易被 `HTTP_PROXY` 劫持本地令牌）；`tui` 未剥离审批标题/输出中的 `\x1b` 控制序列。

### 3.2 订阅池与共享模型额度（P1-9 ~ P1-13）

- **[P1-9] `PoolRouter` AEAD `aad` 仅绑定 `account_id`，且账户管理存在鉴权前跨 Space 侧信道与并发写回覆盖**（[`proxy/pool.rs:419-429, 1137-1149, 1218-1297, 1347-1410`](../crates/om-server/src/proxy/pool.rs#L1137-L1297)）：密文仅绑定 `account_id`，篡改 DB 中明文 `pool_id`/`kind`/`upstream_base_url` 可将他空间密钥导流至攻击者 `external_relay`；`update_account` 与 `set_state` 在 RBAC 校验前跨 Space 查内存泄漏存在性与解密状态，漏校验 `pool_id`，且并发改 `api_key` 与 `egress_proxy_url` 会互相覆盖回退旧密钥。应将 `space_id`/`pool_id`/`provider`/`kind`/`upstream_base_url` 全部纳入 AEAD 认证（并支持 `OM_CREDENTIAL_KEY_FILE` 与 `zeroize`），将鉴权与密文重封串行化到事务/锁内。
- **[P1-10] 服务端崩溃、重启或优雅停机残留 `'held'` 模型额度预留，永久锁死批次额度与成员上限**（[`db/credits.rs:456-559`](../crates/om-server/src/db/credits.rs#L456-L559)、[`db/mod.rs:715-794`](../crates/om-server/src/db/mod.rs#L715-L794)、[`main.rs:523-527`](../crates/om-server/src/main.rs#L523-L527)）：`recover_after_restart` 未处理 `model_credit_calls WHERE state = 'held'`，且停机时 `proxy_task.abort()` 触发的 `PendingCharge::drop` 后台任务未被 `await` 即退出运行时。应在启动恢复中统一结算孤儿 `'held'` 记录并在优雅停机时等待在途结算完成。
- **[P1-11] 上游 `529`/`503`/`502`/`451`、建连失败与池预检失败（`!maybe_ran`）误按 `Unverified` 实扣全额 `rate.reserve`**（[`credit_meter.rs:357-370`](../crates/om-server/src/proxy/credit_meter.rs#L357-L370)、[`proxy/mod.rs:1015-1036, 1110-1120, 1235-1242, 1333-1340`](../crates/om-server/src/proxy/mod.rs#L1110-L1120)）：`rejected()` 漏列 `451`/`502`/`503`/`529`，且 `forward_pooled` 全部预检失败（未发出任何上游字节）退出循环时直接 drop `charge`。应补全拒绝状态码并在 `!maybe_ran` 与 `e.is_connect()` 分支显式按 `Rejected`（0 扣费）释放预留。
- **[P1-12] OpenAI 兼容流首包 `choices: []` 带初始 `usage` 提前按 `output = 0` 结算，且 `cached_tokens > prompt_tokens` 下溢降级**（[`credit_meter.rs:303-308, 383-392, 532-539`](../crates/om-server/src/proxy/credit_meter.rs#L383-L392)）：部分 OpenAI 兼容中转在流首部即推送 `choices: []` + `completion_tokens: 0`，导致 `SseUsage::event` 提前返回 `true` 结算后忽略尾包真实用量；另 `usage[input].checked_sub(cache_read)?` 在中转上报非重叠 `prompt_tokens` 时返回 `None` 误降级为 `Unverified`。应持续覆盖记录最新 `usage` 并仅在 `[DONE]` 或流 EOF 结算，妥善兼容 `cached_tokens > prompt_tokens`。
- **[P1-13] 单会话并发上限等于全局 `credit_slots`/`body_slots`（16）可饿死全服代理；订阅池 `probe` 击穿退避、`Strict` 无视并发上限、全局 `sticky` 表可被耗尽**（[`proxy/mod.rs:168-169, 459-465, 893-941`](../crates/om-server/src/proxy/mod.rs#L459-L465)、[`proxy/pool.rs:211-224, 620-649, 740-790`](../crates/om-server/src/proxy/pool.rs#L740-L790)）：单会话开 16 条慢 SSE 即耗尽全服 16 个 `credit_slots`；全员猜测态休息时每次请求均立触发 `probe` 击穿退避；`SessionAffinity::Strict` 未检 `!a.saturated()`；`sticky_ttl_secs` 无上限且 `MAX_STICKY = 4096` 无 LRU 淘汰与关闭清理。应严格区分单会话/全局槽位上限，记录每轮猜测休息仅 `probe` 一次，为 `Strict` 补并发检查，并限制 `sticky_ttl_secs` 与引入 LRU/退出清理。

### 3.3 团队协作、外部 Agent、工作台后端与核心沙箱（P1-14 ~ P1-21）

- **[P1-14] `AgentShare` 到期/间接失权后存量会话与 24h `KeyProxy` 凭据不停机；`revoke` 遇并发关闭中途报错；`open` 断连漏回收**（[`api/agent_shares.rs:60-74, 127-151`](../crates/om-server/src/api/agent_shares.rs#L60-L74)、[`orchestrator/mod.rs:523-584, 849-862`](../crates/om-server/src/orchestrator/mod.rs#L523-L584)）：分享过期、助手停用/改配置、发放人失权或撤销令牌均不关停已启动的访客会话；`revoke` 循环遇 `InvalidTransition`（`Closed -> Closed`）即 `?` 提前退出导致后续会话保持存活；`open` 在可取消请求 future 中执行会致断连永久烧掉 `sessions_used` 槽位。应忽略已关闭转换错误确保全部关停，将 `open` 迁入 `tokio::spawn`，将访客 `KeyProxy` TTL 封顶至 `share.expires_at`，并在停用/修改助手、禁用成员及到期定时巡检中回收会话。
- **[P1-15] 未鉴权 `POST /api/v1/team/join` 无限流且 `MAX_REQUESTS_PER_INVITE = 120` 永久计入 `denied` 行，120 次垃圾请求即可永久打死邀请链接**（[`api/team_invites.rs:21-26`](../crates/om-server/src/api/team_invites.rs#L21-L26)、[`db/team_invites.rs:22, 314-319, 354-357, 417-428`](../crates/om-server/src/db/team_invites.rs#L314-L357)）：恶意提交 120 个申请即可占满上限，即便管理员全部拒绝，`count(*)` 仍计入 `denied` 行且无清理逻辑，邀请永久瘫痪；另 `claim_team_join` 自定义 `device_secret` 哈希冲突未转译 `400` 致 HTTP `500` 与令牌存在性侧信道。应对公开加入接口加 IP/邀请限流、活跃计数排除 `denied` 行并映射哈希冲突为 `400`。
- **[P1-16] 禁用成员不回收会话与全服 PTY、`Owner` 无法关闭/删除非共享或私有会话及定时任务、非 scoped 会话队列仍执行禁用成员指令**（[`api/mod.rs:553-563, 941-952`](../crates/om-server/src/api/mod.rs#L553-L563)、[`db/session_sharing.rs:19-22`](../crates/om-server/src/db/session_sharing.rs#L19-L22)、[`scheduler/mod.rs:189-251`](../crates/om-server/src/scheduler/mod.rs#L189-L251)、[`orchestrator/actor.rs:274-279`](../crates/om-server/src/orchestrator/actor.rs#L274-L279)）：禁用成员后其活跃会话与 32 路全局 PTY 不关闭；`Owner`/`Admin` 对 `shared: false` 会话及指向它们的定时任务缺乏管理级关停/暂停/删除权限（成员在私有会话挂满 200 条定时任务即可锁死全 Space 配额并持续扣费）；非 scoped 会话 `drain()` 跳过 `check_controller`。应在 `disable_member` 联动关闭其会话/PTY/目标，赋予 `Admin`/`Owner` 管理级关停非私有会话与暂停/删除任意 Space 定时任务权限，并在 `Actor::check_controller` 中统一重验成员活性与角色。
- **[P1-17] Mira Bot `run_turn` 遇 `QueuePaused` 永久死锁耗尽全局 12 个执行槽位，任务不回收进程，且已停用助手仍可通过追问无限执行**（[`team.rs:43, 363-428, 470-554`](../crates/om-server/src/team.rs#L363-L554)、[`db/team_tasks.rs:132-160, 344-445`](../crates/om-server/src/db/team_tasks.rs#L344-L445)）：`run_turn` 无超时且忽略 `QueuePaused { paused: true }`，用户取消前序轮次后任务永久卡在 `running` 并占死 1/12 全局 `execution_slots`（两次 `@Mira Bot` 6 路并发触发审批等待即可占满 12 槽位 30 分钟）；完成/归档任务不关闭 ACP 进程与 Worktree；手动关闭会话后追问 `resume_session` 永败；`append_team_task_input` / `claim_team_task_input` 不复核 `team_assistants.disabled = 0`。应处理 `QueuePaused` 退出与总超时、归档关闭会话，并在追问与执行前复验助手未被停用。
- **[P1-18] Hub `Workspace` 级 `Skill` 缺少成员隔离与所有权校验，普通 `Member` 可篡改他人 Skill 并覆盖或静默禁用全局 `Space` Skill**（[`api/hub.rs:874-905, 987-1069, 1143-1168`](../crates/om-server/src/api/hub.rs#L987-L1168)、[`api/mod.rs:1583-1600`](../crates/om-server/src/api/mod.rs#L1583-L1600)）：`McpServerRecord` 已按 `owner_member_id` 隔离，但同模块 `SkillRecord` 在 `update_skill`/`delete_skill` 中无任何所有权校验，且 `effective()` 把该 Workspace 下所有成员的 Skill 合并给包括 `Owner`/`Admin` 在内的全体成员，并允许同名 `enabled = false` / `Archived` 移除管理员创建的全局 `Space` Skill。应对齐 `McpServerRecord` 增加 `owner_member_id` 成员隔离（或将共享 `Workspace` Skill 写权限收归 `Action::ManageWorkspaces`）。
- **[P1-19] 会话分叉/重跑 `replay()` 按未合并的原始流式事件行硬截断 `MAX_REPLAY_EVENTS = 512`，普通长回复即丢提问与父分支历史**（[`db/session_branches.rs:21-22, 178-237, 372-378`](../crates/om-server/src/db/session_branches.rs#L178-L237)）：流式 Harness 每个 token delta 写一行 `agent_message_chunk`；单轮 ~600 token（约 1.8 KiB，远小于 24 KiB 上限）即触发 `read == 512` 置 `truncated = true`，直接截丢本轮用户提问并因 `if !truncated` 跳过 `inherited()` 丢弃全部父分支历史。应将行扫描上限提升至与字节预算匹配（如 `32_768` 行，已有 `branch_replay_events` 倒序索引及 `used >= 24 KiB` 早停保护）或仅对消息边界计数。
- **[P1-20] PTY 正常退出后向已 `waitpid` 回收进程组补发 `SIGHUP`/`SIGKILL`（PID 复用误杀隐患），且 `kill()`/`shutdown_all()` 漏杀 `spawning` 中 PTY**（[`pty/mod.rs:107-124, 297-312, 450-559, 618-648`](../crates/om-server/src/pty/mod.rs#L450-L559)）：正常 `exit` 后 `pty-reap` 立即 `wait()` 释放 PID，但 `pty-read` 遇 EOF 仍发 `PtyControl::Kill` 对已回收 `-pgid` 发 `SIGKILL`；`close_session` 并发命中 `table.spawning` 时会遗留已关闭会话的活跃 Shell。应区分 `PtyControl::CloseOnEof` 与强杀、在 `exit_sync` 已回收后禁止再发信号，并记录 `spawning` 期间收到的取消标记在提交前立即销毁。
- **[P1-21] `BwrapSandbox::wrap` 对符号链接 CLI 使用 `--ro-bind <link> <link>` 抹平符号链接，破坏 Node.js `realpath` 模块解析**（[`sandbox/mod.rs:285-308, 452-464, 492`](../crates/om-server/src/sandbox/mod.rs#L285-L308)）：对安装于 `/usr` 之外的 `npm`/`pnpm`/`nvm` 全局 CLI（如 `~/.local/bin/claude -> .../node_modules/@anthropic-ai/claude-code/cli.js`），`--ro-bind <link> <link>` 挂载底层文件 inode 导致沙箱内失去符号链接，`fs.realpathSync(argv[1])` 解析错误直接报 `ERR_MODULE_NOT_FOUND`。当 `real_program != program` 时应对包目录 `--ro-bind` 并用 `--symlink <real_program> <program>` 还原符号链接。

### 3.4 Web 工作台、移动端与 PWA 前端（P1-22 ~ P1-26）

- **[P1-22] `#join=` 邀请码未剥离且残留中断刷新自动登录；粘贴完整邀请 URL 或含 `#`/`?` 地址致请求路径损坏**（[`JoinSpace.tsx:21-71`](../apps/web/src/components/JoinSpace.tsx#L21-L71)、[`ConnectView.tsx:146-151, 209-212`](../apps/web/src/components/ConnectView.tsx#L146-L151)、[`App.tsx:281-284, 308-320`](../apps/web/src/App.tsx#L308-L320)、[`tauriBridge.ts:87-100`](../apps/web/src/desktop/tauriBridge.ts#L87-L100)）：`JoinSpace` 挂载时不以 `history.replaceState` 剥离 `#join=omi_...`，切回令牌登录后因未清 `hasJoinInProgress()` 导致每次刷新页面均跳过自动登录退回加入页；粘贴 `https://host/#join=omi_...` 至服务器地址框时，`normalizeServerUrl` 保留 `#...` / `?` / `user:pass@` 使 `fetch` 发往错误路径或抛出 `TypeError`。应在捕获 `#join=` 后立即清理 URL、常规登录时调用 `clearJoin()`，并在 `normalizeServerUrl` 拆解邀请链接且剥离/拒绝 query/hash/userinfo。
- **[P1-23] 网关隧道与本机服务端临时端口 `http://127.0.0.1:<port>` 泄漏至 `client.serverUrl`，破坏偏好持久化、重连与对外分享链接**（[`ConnectView.tsx:155-178`](../apps/web/src/components/ConnectView.tsx#L155-L178)、[`App.tsx:190-191, 269, 751-756`](../apps/web/src/App.tsx#L190-L191)、[`TeamInvitations.tsx:44-50, 71`](../apps/web/src/components/TeamInvitations.tsx#L44-L50)、[`ExternalAgents.tsx:91-95`](../apps/web/src/components/ExternalAgents.tsx#L91-L95)）：动态回环端口被写入 `AUTH_STORAGE_KEY` 与分屏布局键导致桌面端重启后失效，且连接成功未自动 `saveServerProfile`；邀请页与外部 Agent 配置直接展示队友无法访问的 `http://127.0.0.1:<port>`。应在客户端区分实际传输 URL 与稳定 `identityEndpoint`（`"local"` / 去邀请连接码 / 标准 HTTP URL），并在回环隧道模式下隐藏或提示不可直接分享的回环地址。
- **[P1-24] `WorktreeDrawer` 误用不存在的 `.inspector-head` / `.inspector-body` 类名导致全平台无法滚动，且窄屏手机左侧溢出**（[`WorktreeDrawer.tsx:198, 254`](../apps/web/src/components/WorktreeDrawer.tsx#L198-L254)、[`index.css:999, 1036, 1174`](../apps/web/src/index.css#L999-L1036)）：样式表实际定义 `.inspector-header` / `.inspector-events`，抽屉主体 `overflow: visible` 导致文件树（最多 500 项）、Diff 与审批规则在桌面和手机上均被视口裁切无法滚动，且固定 `width: 440px` 在 `<440px` 手机屏溢出左侧。应统一类名或补充滚动样式，并将宽度改为 `min(440px, 100vw)`。
- **[P1-25] `useSessionAccess` 后台轮询遇单次网络抖动置空权限，卸载 `<Composer>` 丢失草稿并重置终端与分屏流**（[`SessionSharing.tsx:11-23`](../apps/web/src/components/SessionSharing.tsx#L11-L23)、[`App.tsx:174, 1052, 1071-1093`](../apps/web/src/App.tsx#L1051-L1093)、[`SplitWorkbench.tsx:117, 124-135`](../apps/web/src/components/SplitWorkbench.tsx#L116-L135)）：任何 `teamRevision` 触发的后台权限刷新遇短暂错误即 `setEntry(null)`，瞬间翻转 `canPrompt`/`canRead`，导致正在输入的提示词丢失、`TerminalView` 重建断连 `/ws/pty`、分屏清空投影。应在同会话后台刷新遇瞬时错误时保留旧权限状态，仅在明确 `401/403/404` 或切会话时清空。
- **[P1-26] 移动端暗色主题用户气泡不可读、分屏输入框遮挡消息、PWA 通知审批错读权限/污染缓存、以及 `TeamConsole` 令牌列表乱序覆盖**（[`mobile.css:151-200`](../apps/web/src/mobile.css#L151-L200)、[`split-workbench.css:45, 73`](../apps/web/src/components/split-workbench.css#L41-L75)、[`App.tsx:410-450`](../apps/web/src/App.tsx#L410-L450)、[`sw.js:47-58`](../apps/web/public/sw.js#L47-L58)、[`TeamConsole.tsx:145-215`](../apps/web/src/components/TeamConsole.tsx#L145-L215)）：默认暗色下 `.turn-user` 保持 `rgba(255,255,255,0.55)` 配 `#eceef2` 浅色字（对比度 ~1.8:1）；移动端分屏内 `position: fixed` 输入框覆盖底部消息与审批按钮；PWA 通知动作读取上一会话陈旧 `canResolveApproval`、残留 `?session=` 参数、且 `sw.js` 导航缓存未校验 `text/html` 可覆盖 `"/"`；`TeamConsole` 切换成员拉取令牌缺请求代次号且并发双发，慢响应回写可误删他人令牌。应补暗色气泡样式、在 `.split-pane` 取消固定定位、按目标会话校验审批权限并剥离 `?session=`、`sw.js` 校验 HTML MIME，并为 `TeamConsole` / `AutomationConsole` / `HubConsole` 补请求代次号守卫。

---

## 4. P2：健壮性、供应链、索引与工程打磨（12 项）

- **[P2-1] Android CI 与环境脚本供应链锁定与 NDK 对齐**（[`.github/workflows/android.yml:29, 68, 76`](../.github/workflows/android.yml#L29-L76)、[`scripts/setup-env.sh:15, 208`](../scripts/setup-env.sh#L15)）：`android.yml` 使用 `pnpm dlx @tauri-apps/cli@^2` 绕过 `pnpm-lock.yaml`，`setup-env.sh` 拉取未验签 `tauri-cli@^2.0.0`，且两边 NDK 版本不一致（`27.2.12479018` vs `28.2.13676358`，r27 不默认 16 KB 页对齐）。应将 `@tauri-apps/cli` 锁进 `apps/tauri/package.json` `devDependencies` 并统一 NDK r28。
- **[P2-2] `open_gateway` 并发重入泄漏本地端口与退出清理**（[`apps/tauri/src-tauri/src/lib.rs:177-215`](../apps/tauri/src-tauri/src/lib.rs#L177-L215)、[`om-cli/src/main.rs:51-65`](../crates/om-cli/src/main.rs#L51-L65)）：并发调用 `open_gateway` 在释放锁后异步建隧道会重复绑定端口且应用退出/删配置不中止后台任务；预检 `dial()` 直接丢弃连接会浪费一次网关限流配额并向服务端建空 TCP。应对同连接码去重、存 `AbortHandle` 退出回收，并延迟宿主侧 `TcpStream::connect` 至首帧到达。
- **[P2-3] Windows 机密文件 DACL、连接码 `INFO` 日志脱敏与隧道 Nonce 显式检查**（[`main.rs:71-83, 245-248, 476`](../crates/om-server/src/main.rs#L474-L476)、[`om-tunnel/src/lib.rs:92-120, 353, 371`](../crates/om-tunnel/src/lib.rs#L92-L120)）：Windows 下 `OM_DATA_DIR` / `host.key` / `owner.token` 缺当前用户独占 DACL；启动 `INFO` 日志直接打印携带 `OM_GATEWAY_CLIENT_TICKET` 的完整连接码；`HostKey::load_or_create` 未校验公私钥匹配，`pump()` 的 `nonce += 1` 宜改为 `checked_add(1)`。
- **[P2-4] 订阅池与额度边界收口**（[`proxy/pool.rs:448-453, 891, 995-1016, 1388-1394`](../crates/om-server/src/proxy/pool.rs#L1388-L1394)、[`credit_meter.rs:230-246`](../crates/om-server/src/proxy/credit_meter.rs#L230-L246)、[`db/credits.rs:247-253`](../crates/om-server/src/db/credits.rs#L247-L253)、[`proxy/mod.rs:295, 750-759, 1145-1169`](../crates/om-server/src/proxy/mod.rs#L750-L759)）：`reset_account` 应拒绝 `secret.is_none()` 并清零 `strikes`/`rest`/`requeue`；`update_account` 调高或移除 `soft_limit_requests_5h` 时解除旧冷却；`detail_of` 按真实调度排序计算 `active`；`/models` 与 `count_tokens` 需限制体长、要求有效轮次且不计入 5h 配额；`add_credit_batch` 改按活跃 `SUM(remaining)` 校验上限而非终身 `SUM(amount)`；`egress_clients` 在重载时淘汰旧凭据 URL；`safe_rest` 增加拒绝 `;` 矩阵参数（防 `..;x`）。
- **[P2-5] 外部 Agent 共享流式脱敏边界与并发建 Worktree 风暴**（[`api/agent_shares.rs:241-308`](../crates/om-server/src/api/agent_shares.rs#L241-L308)、[`orchestrator/mod.rs:504-543`](../crates/om-server/src/orchestrator/mod.rs#L504-L543)）：`public_event` 逐 chunk 脱敏会在跨 token 边界失效且漏脱敏 `repo_path`（应合并或滑动窗口脱敏并补 `repo_path`）；`POST /agent-share/sessions` 并发请求在 SQLite 事务扣槽前就会并行触发 `git worktree add` 磁盘风暴（应先按 `share_id` 串行/预占槽位）。
- **[P2-6] 1:1 私信委派 `404` 私有链接与 Mira 协调器间接注入/目录泄漏**（[`team.rs:99-105, 313-360, 401-409`](../crates/om-server/src/team.rs#L313-L360)、[`db/team_tasks.rs:198, 226-250, 328-330`](../crates/om-server/src/db/team_tasks.rs#L198)）：1:1 `Direct` 私信中委派任务给对方展示了 `private: true` 的 `session_id` 点开报 `404`（应对非发起人省略或放开私信对端只读）；`model_proposal` 注入 10 条公共频道消息作为上下文存在间接提示词注入风险，且关闭规划会话后未调用 `remove_worktree` 清理临时目录。
- **[P2-7] 待处理收件箱噪声与重启惰性恢复遗漏**（[`db/attention.rs:32-43`](../crates/om-server/src/db/attention.rs#L32-L43)、[`api/attention.rs:29-52`](../crates/om-server/src/api/attention.rs#L29-L52)、[`api/issues.rs:60-69`](../crates/om-server/src/api/issues.rs#L60-L69)、[`db/session_sharing.rs:289-307, 333`](../crates/om-server/src/db/session_sharing.rs#L289-L307)）：`AttentionInbox` 的 `turn` CTE 未过滤协调器规划会话与 `agent_share_sessions` 访客轮次，污染成员收件箱并泄露协调器系统提示词；`api/attention.rs` 与 `api/issues.rs::update` 漏调 `gw.team.ready().await?`（建议改为 `main.rs` 启动统一调用 `recover_team_work()`）；`change_session_access` 存在轻微跨 Space 报错文案差异与空请求重复递增修订号；`static-bootstrap` 委托令牌应在禁用 `OM_TOKEN` 后自动失效。
- **[P2-8] SQLite 外键与热点查询索引缺口**（[`migrations/issues.sql:10`](../crates/om-server/src/db/migrations/issues.sql#L10)、[`db/issues.rs:116-120`](../crates/om-server/src/db/issues.rs#L116-L120)、[`migrations/artifacts.sql:1-8`](../crates/om-server/src/db/migrations/artifacts.sql#L1-L8)、[`db/attention.rs:50-58`](../crates/om-server/src/db/attention.rs#L50-L58)）：`space_issues.dispatch_message_id` 缺 `ON DELETE SET NULL` 且 `delegation()` 缺 `.optional()`；`team_artifacts` 缺空间维度索引；`attention` 回复 CTE 建议补 `(room_id, thread_id, created_at DESC, id DESC)` 局部索引。
- **[P2-9] `prepare()` 失败泄漏 `homes/`、大小写不敏感 `.git` 与 `AcpHarness` 握手期 `loading` 标志**（[`workspace/mod.rs:362-422, 912`](../crates/om-server/src/workspace/mod.rs#L362-L422)、[`approval/mod.rs:237, 258`](../crates/om-server/src/approval/mod.rs#L237)、[`acp/harness.rs:336-352`](../crates/om-server/src/acp/harness.rs#L336-L352)）：`prepare()` 早期错误未清理已建 `homes/` 目录；`.git` 路径拦截区分大小写（macOS APFS 等文件系统可被 `.GIT` 绕过，应改 `eq_ignore_ascii_case`）；`AcpHarness` 应初始化 `loading = true` 直至 `initialize`/`session/new` 握手完成，防止话痨 Agent 握手期塞满 512 队列超时。
- **[P2-10] 前端连接码解析边界、`SplitWorkbench` 副窗格通知、WS `resync` 去重与默认沙箱模式**（[`tauriBridge.ts:38-69`](../apps/web/src/desktop/tauriBridge.ts#L38-L69)、[`SplitWorkbench.tsx:94-96, 124-135`](../apps/web/src/components/SplitWorkbench.tsx#L94-L96)、[`sessionFeed.ts:17-24`](../apps/web/src/components/sessionFeed.ts#L17-L24)、[`SchedulePanel.tsx:103-125`](../apps/web/src/components/SchedulePanel.tsx#L103-L125)、[`NewSessionModal.tsx:44-45, 98-113`](../apps/web/src/components/NewSessionModal.tsx#L44-L45)）：`splitConnectCode("omc1.bnVsbA")` 及非 Latin1 `btoa` 会抛未捕获异常；`SplitWorkbench` 第 2–4 窗格未接 `onAcceptedEvent`/通知/托盘角标与待处理刷新；序号跳变多帧连发 `resync()` 风暴；`SchedulePanel` 后台标签仍每 1.5s 轮询；`NewSessionModal` 默认选 `"direct"` 在远端服务必败且真实错误被弹窗遮挡。
- **[P2-11] 前端视图边缘状态与响应式断点对齐**（[`RoomConversation.tsx:67, 83-95, 125-138, 211-213`](../apps/web/src/components/RoomConversation.tsx#L83-L138)、[`usageView.ts:19-34`](../apps/web/src/components/usageView.ts#L19-L34)、[`UsagePlans.tsx:113-117`](../apps/web/src/components/UsagePlans.tsx#L113-L117)、[`HubConsole.tsx:130-135, 765-779`](../apps/web/src/components/HubConsole.tsx#L765-L779)、[`mobile.css:10`](../apps/web/src/mobile.css#L10) vs [`team-workspace.css:109, 397`](../apps/web/src/team-workspace.css#L397)）：`RoomConversation` 翻页与实时刷新竞态易拼出消息断层且已删助手未重置选中值；`usageView` 桶索引未判越界且日期框缺 `max="9999-12-31"`；`HubConsole` 非管理员无工作区时 Skill 表单空 `<select required>` 卡死；`mobile.css`（`768px`）与 `team-workspace.css`（`690px`）断点不一致导致 691–768px 双导航重叠。
- **[P2-12] CLI 响应体上限、Tauri 脚本与 Playwright E2E 收口**（[`ctl.rs:649`](../crates/om-cli/src/ctl.rs#L649)、[`tui.rs:521, 540`](../crates/om-cli/src/tui.rs#L521)、[`apps/tauri/package.json:11`](../apps/tauri/package.json#L11)、[`.github/workflows/ci.yml:120-152`](../.github/workflows/ci.yml#L120-L152)、[`playwright.config.ts:10`](../tests/e2e/playwright.config.ts#L10)、[`fullstack.spec.ts:21, 80-87`](../tests/e2e/fullstack.spec.ts#L20-L87)、[`workbench.spec.ts:163-189`](../tests/e2e/workbench.spec.ts#L163-L189)）：`ctl`/`tui` 读取响应体无限长；`apps/tauri/package.json` `dev:local` 的 `ls ../../target/*/release/om-server` 在构建 Android 后会误选中交叉编译产物；`ci.yml` 未测 `bundle-om-server.sh` + `tauri.bundled.conf.json`；Playwright 默认强制 `channel: "chrome"`、未补 Windows `.exe` 且缺少移动端团队标签及 Tauri `Origin` 回归用例。

---

## 5. 全栈模块成熟度与端到端接入矩阵（`main @ b8eea47`）

| 子系统 / 能力 | `om-core` 契约 | `om-server` 核心库 | `main.rs` / `api/` 装配 | `apps/web` 前端 | `apps/tauri` 壳 | `om-cli` | 当前关键阻断 / 待修项 |
| --- | :---: | :---: | :---: | :---: | :---: | :---: | --- |
| **W0 核心会话 / 事件 / 审批** | 就绪 | 就绪 | 已接入 | 已接入 | 已接入 | 已接入 | 非 scoped 会话队列需重验成员活性（P1-16） |
| **W1 `bwrap` 沙箱 / Worktree / 多 CLI** | 就绪 | 就绪 | 已接入 | 已接入 | N/A | 已接入 | Node 符号链接 `--symlink`（P1-21）、`WorktreeDrawer` 滚动（P1-24） |
| **W2 RBAC / KeyProxy / Web Push / GUI Bridge** | 就绪 | 就绪 | 已接入 | 已接入 | 通知已接 | 已接入 | **P0-4**（`om-gui-bridge` `--ro-bind / /`）、禁用成员收口（P1-16） |
| **W3 原生 PTY / xterm / Ratatui TUI** | 就绪 | 就绪 | 已接入 | 已接入 | 已接入 | 已接入 | PTY PID 复用/并发 `spawning`（P1-20）、TUI 转义/明文（P1-8） |
| **W4 Schedules / Goals / Dispatch / MCP & Skills Hub** | 就绪 | 就绪 | 已接入 | 已接入 | N/A | 已接入 | Workspace Skill 无成员隔离（P1-18）、Admin 无法删私有定时任务（P1-16） |
| **订阅池（Subscription Pools / Failover / Affinity）** | 就绪 | 就绪 | **未装配（缺 `main.rs` 与 `/api/v1/pools`）** | 仅用量页只读展示 | N/A | 待接入 | **P0-5**（SSRF + 装配缺口）、**P0-7**（溢出与 8 天锁池）、P1-9/P1-13 |
| **共享模型额度（Shared Model Credits）** | 就绪 | 就绪 | 已接入 | 已接入（`UsagePlans`） | N/A | 待接入 | **P0-6**（`Unverified` 欠费与 `CreditTurn` 盗刷）、P1-10 ~ P1-12 |
| **团队邀请与逐会话共享（Invites & Session Sharing）** | 就绪 | 就绪 | 已接入 | 已接入 | 已接入 | 待接入 | **P0-8**（加入丢令牌）、P1-15（120 次打死邀请）、P1-22/P1-25 |
| **群聊 / 私信 / Mira Bot / 外部 Agent 共享** | 就绪 | 就绪 | 已接入 | 已接入 | 已接入 | 已接入（`acp`） | **P0-2**（`OM_DATA_DIR` `cwd`）、**P0-3**（`cc`/`codexcli` 绕过审批）、P1-14/P1-17 |
| **协作工作台（产物 / 事项 / 待处理 / 分叉 / 分屏 / Git 审阅）** | 就绪 | 就绪 | 已接入 | 已接入 | 已接入 | 待接入 | P1-19（分叉 512 行截断）、P2-7/P2-8/P2-10 |
| **连接码 / Noise 隧道（`om-tunnel`）/ 私有网关（`om-gateway`）** | N/A | 独立 Crate | 已接入 | 已接入 | 已接入 | 已接入（`tunnel`） | **P0-9**（流配额泄漏与 IPv6 锁死）、**P0-10**（`0.0.0.0` Rebinding）、P1-1 ~ P1-4/P1-7 |
| **Tauri 本机 Sidecar / Android APK / 移动端 UI** | N/A | 引导已接 | 已接入 | 已接入 | 已接入 | N/A | **P0-1**（CORS+WS 全量断连）、**P0-8**（本机令牌擦除）、**P0-11**（`MobileNav` 失效）、P1-5/P1-6/P1-23/P1-26 |
