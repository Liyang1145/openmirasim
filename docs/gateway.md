# 私有节点网关（om-gateway）

服务端在 NAT 后面（办公室电脑、家里的机器）也能被团队从任何地方连上：服务端主动连到你自己部署的网关，客户端也通过网关连进来，服务端不用开任何入站端口。

网关只转发加密后的字节。每条连接在客户端和服务端之间单独做一次 Noise `NK` 握手，客户端要用连接码里的服务端公钥来验证服务端。网关上没有任何密钥、令牌或明文，就算网关被攻破，也看不到会话内容。

设计说明见 [RFC：客户端连接](./rfc-client-connectivity.md)。

## 1. 部署网关

在一台有公网 IP 的机器上：

```bash
# 生成一个注册密钥（发给服务端）和它的摘要（配置在网关）
om-gateway new-secret
# secret: 3f6c…（给服务端）
# digest: 9a1e…（给网关）

OM_GATEWAY_BIND=127.0.0.1:4950 \
OM_GATEWAY_HOST_SECRETS=9a1e… \
om-gateway
```

网关本身只监听 HTTP，前面放一个 TLS 终止，对外只开 443。Caddy 示例：

```
gw.example.com {
    reverse_proxy 127.0.0.1:4950
}
```

用 nginx 时要开启 WebSocket 升级（`proxy_http_version 1.1`，并设置 `Upgrade` 和 `Connection` 头）。网关每 25 秒发一次 ping，nginx 默认的 60 秒空闲超时不会断开连接。

| 环境变量 | 说明 |
| --- | --- |
| `OM_GATEWAY_BIND` | 监听地址，默认 `127.0.0.1:4950` |
| `OM_GATEWAY_HOST_SECRETS` | 允许注册的密钥摘要，逗号分隔（`om-gateway digest <secret>` 可算出） |
| `OM_GATEWAY_MAX_STREAMS` | 每个服务端同时允许的连接数，默认 256 |

## 2. 让服务端连上网关

```bash
OM_GATEWAY_URL=wss://gw.example.com \
OM_GATEWAY_SECRET_FILE=/etc/openmirasim/gateway.secret \
om-server
```

- 服务端第一次启动时，会在数据目录生成 `host.key`（权限 `0600`）。要备份这个文件：换了密钥，连接码也会跟着变。
- 启动日志会打印连接码 `omc1.…`，登录后也可以用 `GET /api/v1/connect-code` 查看。
- 断线后会自动重连，重连间隔从 1 秒开始，最长 60 秒。
- 服务端只需要能访问网关的 443 端口。

## 3. 客户端连接

连接码不是密钥。它只告诉客户端去哪里找服务端，以及怎么验证服务端，单凭它进不去，还需要设备令牌或邀请。

- **桌面端**：在连接页的「中心服务器地址或连接码」里粘贴 `omc1.…`，再填上令牌。桌面端会在本机开一个端口，通过隧道连到服务端，之后的使用方式和直连一样。保存的配置里记录的是连接码。
- **命令行**：`om tunnel omc1.…` 会在 `127.0.0.1:4941` 开一个隧道端口，`om ctl`、`om tui`，以及本机浏览器都可以连这个地址。
- **浏览器直接访问**：暂不支持。浏览器在 WebSocket 里跑不了里层的加密，需要先在本机运行 `om tunnel`。

## 安全要点

- 注册密钥只能用来注册服务端，不能访问服务端的任何数据。
- 持有注册密钥的人可以冒用别人的 host-id 去注册，但他没有对应的 `host.key`，客户端握手会失败，所以只能干扰连接，读不到数据。
- 不知道连接码里的公钥，就无法完成握手，任何请求都到不了服务端。
- 隧道到达服务端时走的是回环地址，所以服务端的 Host/Origin 检查（`local_guard`）照常生效。
