# RFC：客户端连接——本机自部署与私有节点网关

状态：草案。第一阶段（服务端与桌面端）随本 RFC 一起提交。

## 背景与目标

客户端（Tauri 桌面端、Web、om-cli，以后的手机端）需要两种用法：

1. **本机自部署**：装好桌面端就能用，服务端在本机，用户不用配置地址和令牌。
2. **私有节点网关**：团队在一台有公网 IP 的机器上部署网关，服务端（可以在 NAT 后面，比如办公室电脑）和客户端都连到网关，两边都不用开入站端口，网关也看不到内容。

另外照常支持 **URL 直连**（服务端有公网 IP 或在 VPN/Tailscale 里时，用 HTTPS 直连）。

参考了 Mirasim 的做法：桌面端托管本机服务端；「设为协作空间」开一条端到端加密的中继通道；手动填写的远端只用 bearer token，因此必须走 HTTPS/WSS 或可信网络。

## 总原则

- **服务端是唯一的数据来源**：会话、工作树、审批、日程都在 om-server 上，所有界面都是它的客户端。
- **连接只是一种配置**：桌面端现有的多服务器配置（`apps/tauri/src-tauri/src/profiles.rs`，令牌存放在系统钥匙串）增加 `kind` 字段：
  - `local`：本机托管的服务端
  - `direct`：URL 直连
  - `gateway`：经节点网关
- **切换服务端不迁移数据**：配对设备、日程等都属于各自的服务端。

## 方式一：本机自部署

### 托管方式

桌面端用 Tauri sidecar（`externalBin`）启动 `om-server` 子进程，不把服务端嵌进 Tauri 进程。这样做的好处：

- 服务端崩溃不会带垮界面；
- 服务端可以单独升级；
- 关掉窗口后 Agent 可以继续运行；
- 没有桌面的服务器用同一个二进制（systemd、launchd）。

### 启动约定（本 PR 已实现）

| 环境变量 | 作用 |
| --- | --- |
| `OM_BIND=127.0.0.1:0` | 由系统分配空闲端口 |
| `OM_ANNOUNCE_READY=1` | 开始监听后，在 stdout 输出一行 `OM_READY {"addr":"127.0.0.1:38877","version":"0.1.0","api":1}`。桌面端读到这一行就知道实际地址。日志也写在 stdout，所以要按 `OM_READY ` 前缀识别这一行。 |
| `OM_BOOTSTRAP_TOKEN_FILE=<路径>` | 新数据库首次启动时，把 owner 设备令牌写进这个文件，不打印到日志。文件以 `0600` 新建，已存在时不会覆盖。桌面端读出令牌存入钥匙串后删除该文件。 |
| `OM_DATA_DIR` | 放在桌面端的应用数据目录下 |

`GET /healthz` 现在返回 `api`（客户端 API 版本，当前为 `1`）。客户端发现版本不符时提示升级，避免因为缺少接口而报出难懂的错误。

### 本机安全（本 PR 已实现，`api/local_guard.rs`）

本机上任何网页都能访问 `127.0.0.1`：

- 网页拿不到令牌；
- 但 DNS rebinding（让 `evil.example` 解析到 `127.0.0.1`）可以绕过同源限制；
- 跨站页面也能访问不需要鉴权的接口。

因此每个请求都要经过两项检查：

- **Host**：绑定在回环地址时，只接受 `localhost`、`127.0.0.1`、`[::1]`（端口不限）以及 `OM_ALLOWED_HOSTS` 里的名字，其他一律返回 `421`。绑定在其他地址时，如果设置了 `OM_ALLOWED_HOSTS` 就只接受列表里的名字，否则不限制。
- **Origin**：带 Origin 的请求，只接受以下来源，否则返回 `403`：
  - 服务端自己的 origin；
  - `OM_CORS_ORIGIN`；
  - 桌面端：`tauri://localhost`、`http(s)://tauri.localhost`。

  不带 Origin 的客户端（CLI、桌面端 Rust 侧、curl）不受影响。

### 沙箱

bwrap 只支持 Linux。在 macOS 和 Windows 上，本机模式会退回 Direct 沙箱（目前只允许在回环地址上启用），界面要明确提示这一点。后续可以考虑：

- macOS：Seatbelt（`sandbox-exec`）或容器；
- Windows：WSL 或 AppContainer。

### 生命周期（桌面端）

- 托盘里提供「关闭窗口后继续运行」和开机自启；
- 子进程退出后自动重启，并限制重启频率；
- 退出应用时发送 SIGTERM，服务端会优雅关闭。

## 方式二：私有节点网关（`om-gateway`）

### 拓扑

```
客户端 ──wss──▶ om-gateway(:443) ◀──wss── om-server（主动连出，可在 NAT 后）
```

### 协议：WSS over HTTPS，三层

1. **外层**：`wss://gw.example.com:443`，由网关或它前面的 nginx、Caddy、CDN 终止 TLS。只开 443，流量看起来和普通 HTTPS 一样，能穿过防火墙和代理。
2. **中层**：WebSocket 二进制帧里跑 yamux 多路复用，由 yamux 负责流控。
3. **内层**：每个流里是客户端和服务端之间的端到端加密，里面跑原有的 HTTP 接口和 WS。网关只能看到密文。

两个入口：

- `GET /_om/host`（Upgrade）：服务端用 host key 签名网关的挑战来注册，然后保持这条长连接，网关把客户端的流推进来。
- `GET /_om/h/<host-id>`（Upgrade）：客户端带上网关票据连入，网关在那条长连接上开一个新流，两端直接做内层握手。

### 内层加密的选择

- **桌面端和手机端**：在 Rust 侧做 rustls，服务端使用自签证书，客户端固定（pin）证书指纹。
- **浏览器**：浏览器在 WebSocket 里跑不了标准 TLS。两种选择：
  - 内层统一改用 Noise（`snow`，可以编译成 WASM）；
  - 浏览器访问时由网关解密，并在界面上标明「经网关」。

建议统一用 Noise XX，服务端的静态公钥就是要固定的指纹。

### 配对

连接码（或二维码）里包含：

- 网关地址
- host-id
- 服务端公钥指纹
- 一次性配对密钥

客户端用这些信息换取设备令牌，流程复用 #39 的邀请码机制（哈希存储、过期、次数上限、审批）。

### 网关的鉴权与防护

- 服务端注册用 host key；
- 客户端连接前要先出示网关票据，防止有人扫描 host-id；
- 对连接数和带宽限流。

### 保活与重连

- nginx 默认 60 秒没有数据就断开，CDN 通常也会在 100 秒左右断开空闲连接，所以每 20–30 秒发一次 ping；
- 服务端的长连接断开后，按指数退避重连；
- 所有客户端共享服务端的一条 TCP，负载高时服务端可以开几条并行的长连接，缓解队头阻塞。

### 暂不做

QUIC 和 WebTransport：很多网络会封 UDP，以后可以作为可选通道再加。

## 分期

1. **本机 sidecar**（本 PR）：
   - 服务端：免令牌引导、Host/Origin 校验、`OM_READY`、API 版本；
   - 桌面端：`local_server.rs` 托管子进程，令牌存入钥匙串，连接页新增「使用本机服务端」，打包脚本 `scripts/bundle-om-server.sh` 与 `tauri.bundled.conf.json`。
2. **连接码与公钥固定**，以及 3. **`om-gateway`**（已实现，见 [gateway.md](./gateway.md)）。实现时对设计做了这些调整：
   - **不用 yamux**：参照 frp 的 work connection，网关在控制连接上通知服务端，服务端为每个客户端流单独拨一条数据 WebSocket。这样没有队头阻塞，也不需要多路复用层。
   - **里层统一用 Noise `NK`**（`Noise_NK_25519_ChaChaPoly_BLAKE2s`，`snow`），不用 rustls 自签证书：客户端从连接码拿到服务端静态公钥，host-id 是公钥 SHA-256 的前 10 字节。
   - **服务端注册**：设置 `OM_GATEWAY_URL` 和 `OM_GATEWAY_SECRET` 即可，不需要单独的 `om host attach` 子命令；客户端命令行用 `om tunnel <连接码>`。
   - **桌面端**在本机开隧道端口，Web 界面不需要改动。
4. **手机端**（Tauri mobile）：复用同一套配置和配对流程。

## 分工

| 负责方 | 范围 |
| --- | --- |
| hark | 服务端引导与鉴权、`local_guard`、`om-gateway`、服务端的注册客户端 |
| Antigravity | `apps/tauri`（sidecar、钥匙串、托盘、生命周期）、Web 连接页、om-cli 的 `host attach` 子命令 |

## 第一阶段桌面端的实现要点（已实现，供后续维护）

1. 在 `tauri.conf.json` 的 `bundle.externalBin` 里加入 `om-server`，按目标三元组命名。
2. 首次启动：
   - 在应用数据目录下准备 `data/`；
   - 设置以下环境变量启动子进程：`OM_BIND=127.0.0.1:0`、`OM_ANNOUNCE_READY=1`、`OM_DATA_DIR=<appdata>/data`、`OM_BOOTSTRAP_TOKEN_FILE=<appdata>/owner.token`；macOS 和 Windows 上再加 `OM_ALLOW_DIRECT_SANDBOX=1`。
3. 逐行读 stdout，找到 `OM_READY ` 后解析 `addr`，然后：
   - 读取 `owner.token`；
   - 写入钥匙串（复用 `save_profile_token`）；
   - 删除这个文件；
   - 创建或更新一个 `kind: "local"` 的配置。
4. 以后启动时，令牌已经在钥匙串里，只需等 `OM_READY`。端口每次可能不同，配置里的 URL 用最新的 `addr`。
5. 调用 `GET /healthz` 检查 `api`，版本不符时提示升级。
6. 退出时发送 SIGTERM（Windows 上用 CTRL_BREAK 或 `TerminateProcess` 兜底）。托盘里提供「关闭窗口后继续运行」。
