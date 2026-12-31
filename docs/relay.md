# 配对、Relay 与多主机部署

一个 Praxis Web 站点（Hosted Web）可以连接多个 Relay，每台主机也可以使用各自的中继服务器。打开站点首页查看已配对的主机，或直接访问 `/d/<alias>` 进入指定主机工作台。书签与设备密钥仅保存在当前浏览器在该站点的 IndexedDB 中，不会上传到站点；换浏览器或清除站点数据后需重新配对。

快速入口 · [Relay 环境变量](#relay-环境变量) · [纯环境变量部署](#使用-relayenv-部署双入口) · [双入口与反向代理](#主机与浏览器使用不同入口)

## 直连登录与 Relay 配对怎么选

| 项目 | 直连 Web 网关 | Relay 设备配对 |
| --- | --- | --- |
| 适用场景 | 浏览器能直接访问目标网关 | 通过 Hosted Web 访问一台或多台已注册主机 |
| 发起位置 | 已登录工作台的二维码按钮，或启动网关的终端 | 主机端执行 `praxis relay pair`，或使用工作台的配对入口 |
| 有效期与确认 | 登录码 30 分钟内可重复使用。拿到有效链接的人可登录 | 邀请最长 180 秒，仅用一次。须在主机侧核对指纹并确认 |
| 登录之后 | 网关签发会话 Cookie。关闭页面不会提前撤销登录码 | 浏览器保存设备凭证。删除本地书签不会撤销主机授权 |

**保护登录链接和二维码。** 直连链接在有效期内可再次换取 Cookie。不要把终端截图、二维码或带有 `pair` 参数的 URL 发到公共频道。若另一台设备扫到的是回环地址，它只会访问自己。请使用该设备能访问的可信网关地址，或按下文配置 Relay。

## 用系统 Tailscale 直接访问 Praxis Web

访问电脑已经登录 Tailscale 时，只需打开浏览器。提供工作台的电脑用 Praxis 内置客户端独立加入同一个 Tailnet。无需在该电脑安装系统 Tailscale，也无需运行 Relay、端口映射或公网隧道。

在提供工作台的电脑上任选一条命令。

```sh
# 自动生成 Web Token，或读取已有的 PRAXIS_WEB_TOKEN
praxis web --tailscale

# 仅在 Tailscale 入口免登录
praxis web --tailscale --tailscale-no-auth
```

首次启动时打开终端给出的 Tailscale 授权链接，选择访问电脑所在的 Tailnet。看到 `tailscale` 一行后，在访问电脑打开它显示的地址，例如 `http://100.80.12.34:3847`。使用认证模式时输入 Web Token，或使用终端给出的 30 分钟配对链接。要固定密码，可设置 `PRAXIS_WEB_TOKEN` 或传入 `--token`。Tailscale 的 `TS_AUTH_KEY` 仅用于设备入网。

**启用 `--tailscale-no-auth` 后，任何能连接该私网端口的设备都拥有工作台 Owner 权限。** 仅在允许这些设备访问工作区和终端时使用。该选项不改变本机、局域网或 Cloudflare 入口的登录要求。`--no-auth` 是本机回环设置，无法单独开启私网免登录。

- 本机仍默认监听 `127.0.0.1:3847`，私网在独立的 Tailscale 地址使用相同端口。可用 `--bind 127.0.0.1:8080` 更换端口，无需绑定到所有网卡。
- 设备密钥保存在 `<state_dir>/web/tailscale.json`，下次启动复用。它与系统客户端和 Relay 站点的身份相互独立。可用 `TS_HOSTNAME` 指定设备名。停止 `praxis web` 即关闭这个入口。
- 如无法访问，请先核对终端上的私网地址、端口和 Tailnet 对该设备的访问权限。地址使用 HTTP，跨设备流量由 Tailscale 隧道加密。浏览器对安全上下文有要求的功能可能受限。

## 直接发布 Praxis Web 到 Cloudflare

访问者只需浏览器。主机运行 `praxis web`，无需 Relay 服务、Relay 连接器或单独安装 `cloudflared`。只有显式启用隧道时才会对公网开放。

```sh
# 临时 trycloudflare.com 地址，启动后在终端查看
praxis web --cloudflare

# 固定域名，使用已在 Cloudflare 分配公开域名的专用命名隧道
praxis web --cloudflare-token-file /etc/praxis/web.token
```

命名隧道也可用 `PRAXIS_WEB_CLOUDFLARE_TOKEN_FILE` 指定连接令牌文件。Cloudflare 负责域名与边缘 HTTPS，Praxis 在进程内接收 HTTP 与 WebSocket 请求。请让域名强制使用 HTTPS，并关闭对工作台 API 的缓存。停止 Web 进程即可关闭本次连接。

访问者打开公网 HTTPS 地址，用 `PRAXIS_WEB_TOKEN` 对应的密码或启动时生成的登录凭证登录。不要把隧道令牌给访问者。开启公网隧道时禁用免登录与受信任客户端例外。登录后可访问工作台功能，建议再用 Cloudflare Access 限制入口。Cloudflare 可见解密后的 Web 请求与内容。若需对中间服务隐藏会话正文，使用下文的 Relay 配对模式。

## Owner 配对与端到端加密

![本人配对访问与 Bot 跨主机委派架构图](assets/host-access.svg)

*已配对浏览器经 Relay 与目标主机连接器建立加密通道并接入 Owner；跨主机 Bot 委派使用独立的定向授权与投递回执，不复用 Owner 凭据。*

### 权限模型与防降级加密

- **完整 Owner 权限**：经 Relay 配对确认的浏览器与本机 Owner 同权，可使用完整的 Chat、Bots、文件编辑、终端、端口转发与配置管理功能。每台设备保留独立指纹用于审计、消息去重作用域与单独撤销。旧版分档配对参数（`--message`、`--decide`）已移除，旧受限设备不会自动升级为 Owner，需重新配对。
- **Relay v2 端到端加密**：浏览器与主机连接器必须同时使用 Relay v2；旧邀请不可用，校验失败时不降级。中继 HTTP 路径保持 `/v1/`。每次连接在 Noise NKpsk2 中结合临时 ML-KEM-768 与 X25519，使用 ChaCha20-Poly1305 加密消息。浏览器先校验邀请中固定的主机密钥与主机 ML-DSA-65 签名，再发送邀请凭证及设备证明；连接器要求设备的 P-256 与 ML-DSA-65 签名同时有效。协议细节见[握手与配对协议](plans/2026-12-26-relay-pq.md)。
- **密钥不匹配处理**：若页面报告主机身份验证失败，请先在主机核实 `praxis relay status` 与站点地址。确认主机密钥确已重建后，在浏览器忘记旧书签并重新配对。

> **Warning:** 确认配对即授予目标浏览器对该主机的完整 Owner 权限（含文件编辑、命令执行与 Daemon 控制）。只向本人受控设备分享一次性邀请链接，并务必逐字核对 32 位十六进制设备指纹一致后再确认。

## 配对与撤销设备

### 1. 注册主机到 Relay（支持多站点）

在主机的全局配置 `$HOME/.config/praxis/config.toml` 中指定默认配对站点（将示例域名替换为你信任的 Praxis Web 站点；使用 `--config` 时读取指定文件）：

```toml
[relay]
app_url = "https://app.example"
```

在主机上为 `praxis relay enable` 设置环境变量 `PRAXIS_RELAY_REGISTRATION_TOKEN`（注册成功后即可从环境移除）。使用自定义状态目录时，为每条命令与 Daemon 传入相同的 `--state-dir`。默认注册名为 `default`；可通过 `--site <站点名>`（1–32 位小写字母、数字、`-` 或 `_`，不能以 `-` 开头）在同一台主机同时注册多个 Relay 站点：

```sh
# 注册默认站点
praxis relay enable --relay-url https://relay.example:8443 --name 工作站

# 可选：为同一主机注册第二个站点，并使用独立下载域名
praxis relay enable --site work \
  --relay-url https://relay-b.example \
  --down-url https://down-b.example:9443 \
  --name 工作站-办公网
```

注册不会重启正在运行的 Daemon；下次启动（或空闲时执行 `praxis daemon restart`）后，Daemon 会自动托管 `praxis-relay`（及 `praxis-relay-<site>`）连接器。`praxis relay connect` 仅用于前台手动调试连接器，不能与同一状态目录的托管连接器并行运行。先运行 `praxis relay status`（或 `--site <站点名>`）确认显示 `online`。

### 2. 生成一次性邀请并确认指纹

可通过以下任一方式发起配对（邀请限用一次，有效期 180 秒；同一站点生成新邀请会替换尚未使用的旧邀请）：

- **在已登录的 Web / Desktop 工作台**：点击顶栏二维码图标打开 **配对与设备**，选择 Relay 站点（可选填写本次使用的可信 App Server 来源），点击 **生成一次性邀请**。页面显示二维码与链接，并在对端打开后自动轮询展示 32 位十六进制设备指纹，逐字核对后点击 **指纹一致，确认配对**。同一对话框在直连网关模式下也支持生成可重复登录的 Web 登录链接。
- **在主机终端**：运行 `praxis relay pair`（可选 `--site <站点名>` 或 `--app-url <可信站点>` 仅替换本次邀请的站点来源）。终端打印二维码与 `https://app.example/#offer=...` 链接；对端打开后逐字核对 32 位十六进制设备指纹，确认无误再输入 `y` 并保持网页打开直至终端显示 `Paired`。

你也可以在 Hosted Web 首页（或已打开主机的「主机与待办」对话框）直接粘贴邀请链接并点击 **导入邀请**，或在 Praxis Desktop 连接中心的 **Relay / Hosted** 栏粘贴邀请链接于隔离分区窗口中完成配对。邀请片段 `#offer=...` 含一次性凭证，绝不分享给第三方，也不会落盘到 Desktop 配置中。

### 3. 更换配对站点

- 临时换站点：运行 `praxis relay pair --app-url https://other.example:8443`，或在工作台「配对与设备」对话框填入目标 App Server URL。
- 默认换站点：修改 `[relay].app_url` 后重新生成邀请即可，无需重启 Daemon。
- 新站点必须运行兼容的 Praxis Web，并已加入对应 Relay 服务器的 `app_origins`（修改后需重启 Relay）。不同站点来源之间不共享浏览器密钥与书签；已使用过的邀请不可在另一站点复用。

### 4. 多主机桌面（HostDesk）

在 Hosted Web 进入 `/d/<alias>` 后，顶栏提供多主机切换能力：

- 点击顶栏不同主机标签在已打开的主机间切换；宽屏且打开多台主机时，点击 **并排** 将多台主机工作台左右同屏显示，每台主机运行在独立隔离上下文中，互不串写草稿或事件。
- 点击 **主机与待办** 可连接已保存的其他主机、修改本地显示名、断开当前标签、导入新邀请，并统一查看当前已连接主机的待办审批。

### 5. 撤销设备与忘记书签

从「主机与待办」断开要移除的主机，再点「忘记书签」。断开最后一台主机会回到当前窗口的主机列表。Desktop 中请在原 Relay 窗口操作，系统浏览器和其他窗口配置使用各自的存储分区。

下载和预览由发起请求的工作台转发。请保持该工作台打开，失效的链接可从原工作台重新打开。如果页面提示工作台连接超时，请普通刷新并确认此站点可以使用 Service Worker。

> **Caution:** 在浏览器首页点击 **忘记书签** 只会删除当前浏览器 IndexedDB 中的书签与私钥，**不会**撤销主机侧的设备授权。设备丢失或不再使用时，必须在主机或另一台已授权设备上执行**撤销设备**。

- **在工作台撤销**：打开顶栏 **配对与设备**，在「已配对的 Relay 设备」列表中点击对应指纹右侧的 **撤销设备**。若撤销的是当前正在使用的设备，连接会立即中断，需在另一台已授权设备或主机终端核对结果。
- **在主机终端撤销与管理**：

```sh
praxis relay devices                      # 列出当前站点已配对的 Owner 设备指纹
praxis relay revoke <32位设备指纹>        # 在主机全部 Relay 站点立即断开并撤销该设备
praxis relay disable                      # 停用当前站点（可用 --site 指定）并清除其注册与设备记录
```

`praxis relay revoke` 会遍历该状态目录下的所有 Relay 站点，撤销该设备公钥并立即取消其在线连接令牌，其他设备不受影响。`praxis relay disable` 仅清除对应站点的配置与设备记录，需在 Daemon 空闲时重启以移除托管连接器。

## Relay 环境变量

### 服务端 `praxis-relay serve`

可以只用环境变量启动，也可以用环境变量覆盖 `relay.toml` 的单个字段。`--config` 优先于 `PRAXIS_RELAY_CONFIG`。选定文件后，非空的部署变量优先于文件中的对应值，其余字段沿用文件值。指定的文件必须可读。直接运行二进制时，`bind`、`state_dir` 和 `app_origins` 需要由文件或环境提供。配置在进程启动时读取。

| 环境变量 | TOML 字段 | 含义和默认值 |
| --- | --- | --- |
| `PRAXIS_RELAY_CONFIG` | — | 可选配置文件路径。官方镜像内默认为 `/etc/praxis-relay.toml` |
| `PRAXIS_RELAY_BIND` | `bind` | 主机监听地址。镜像默认为 `0.0.0.0:43879` |
| `PRAXIS_RELAY_PUBLIC_BIND` | `public_bind` | 浏览器监听地址。省略时共用主机端口，双入口 Compose 预设 `0.0.0.0:43881` |
| `PRAXIS_RELAY_PUBLIC_PATH` | `public_path` | 可选浏览器路径前缀，如 `/office/relay`，需要单独的浏览器监听端口 |
| `PRAXIS_RELAY_STATE_DIR` | `state_dir` | 保存 `routes.sqlite3` 的目录。镜像默认为 `/var/lib/praxis-relay` |
| `PRAXIS_RELAY_APP_ORIGINS` | `app_origins` | 用逗号分隔多个 Web 来源，如 `https://app.example,https://team.example:8443`。保留非默认端口，去掉路径和末尾斜杠 |
| `PRAXIS_RELAY_MAX_ROUTES` | `max_routes` | 可注册路由总数，默认 `10000` |
| `PRAXIS_RELAY_MAX_CONNECTIONS` | `max_connections` | 整个进程同时转发的连接数，默认 `128` |
| `PRAXIS_RELAY_REGISTRATION_TOKEN` | — | 新主机注册令牌。只从环境读取。直接运行时留空会关闭新注册，现有路由继续工作 |

下面用二进制启动双入口。新注册需要提前在当前进程环境中设置 `PRAXIS_RELAY_REGISTRATION_TOKEN`。

```sh
PRAXIS_RELAY_BIND=127.0.0.1:43879 \
PRAXIS_RELAY_PUBLIC_BIND=127.0.0.1:43881 \
PRAXIS_RELAY_PUBLIC_PATH=/office/relay \
PRAXIS_RELAY_APP_ORIGINS=https://app.example \
PRAXIS_RELAY_STATE_DIR="$HOME/.local/state/praxis-relay" \
praxis-relay serve
```

只调整已有文件的连接上限时，运行 `PRAXIS_RELAY_MAX_CONNECTIONS=256 praxis-relay serve --config relay.toml`。空字符串不会移除文件中已有的 `public_path` 或 `public_bind`，要关闭相应设置请删除文件中的字段。

### 主机端 `praxis relay`

主机端的命令行参数优先于同名环境变量。`enable` 注册时保存该站点的地址、名称和凭证，不保存注册令牌。修改地址变量不会重写已有注册，也不会将其他站点的连接器切换到同一地址。

| 环境变量 | 参数 | 适用范围 |
| --- | --- | --- |
| `PRAXIS_RELAY_SITE` | `--site` | 选择本机注册站点，默认 `default`。`revoke` 仍跨站点撤销 |
| `PRAXIS_RELAY_PROXY` | `--proxy` | `enable` 为本站点固定出站代理或 `direct`，见[按站点设置出站代理](#按站点设置出站代理) |
| `PRAXIS_RELAY_URL` | `--relay-url` | `enable` 必填。主机注册、控制和上传地址 |
| `PRAXIS_RELAY_DOWN_URL` | `--down-url` | `enable` 可选。主机下载地址 |
| `PRAXIS_RELAY_PUBLIC_URL` | `--public-url` | `enable` 可选。邀请中的浏览器入口，使用前缀时须包含该前缀 |
| `PRAXIS_RELAY_PUBLIC_DOWN_URL` | `--public-down-url` | `enable` 可选。浏览器独立下载地址 |
| `PRAXIS_RELAY_APP_URL` | `--app-url` | `enable` 保存该站点的 Web 来源，`pair` 仅覆盖本次 CLI 邀请 |
| `PRAXIS_RELAY_NAME` | `--name` | `enable` 设置显示名，默认 `Praxis` |
| `PRAXIS_RELAY_REGISTRATION_TOKEN` | — | `enable` 使用与服务端相同的令牌，注册后可从主机环境移除 |

例如，主机和浏览器使用不同的反向代理地址时，在主机上设置好注册令牌，然后执行以下命令。`PRAXIS_RELAY_APP_URL` 必须是服务端 `PRAXIS_RELAY_APP_ORIGINS` 中的一个来源。

```sh
PRAXIS_RELAY_SITE=office \
PRAXIS_RELAY_URL=https://relay.internal.example \
PRAXIS_RELAY_PUBLIC_URL=https://relay.example/office/relay \
PRAXIS_RELAY_APP_URL=https://app.example \
PRAXIS_RELAY_NAME=工作站 \
praxis relay enable
```

下次 Daemon 启动后，用 `praxis relay status --site office` 查看状态，用 `praxis relay pair --site office` 配对。`PRAXIS_RELAY_CONFIG` 仅控制独立 Relay 服务器，主机端仍使用 `PRAXIS_CONFIG` 和 `PRAXIS_STATE_DIR`。

## 按站点设置出站代理

主机可以为每个 Relay 站点单独指定代理。它只作用于该站点的注册、控制流、上传和下载。浏览器仍连接邀请中的公开地址。模型请求、MCP、Git 和其他站点的网络设置保持原样。

已有站点可在全局 `config.toml` 中按注册名配置，空闲时执行 `praxis daemon restart` 生效。下面的 `office`、`lab` 和 `default` 是三个不同站点。

```toml
[relay.proxy]
office = "socks5h://127.0.0.1:11080"
lab = "http://127.0.0.1:8080"
default = "direct"
```

新站点也可以在注册时固定代理，例如 `praxis relay enable --site office --relay-url https://relay.internal.example --public-url https://relay.example --proxy socks5h://127.0.0.1:11080`。此时代理必须已经可用。浏览器无法访问内网地址时，请同时指定它能访问的 `--public-url`。

`enable` 优先采用 `--proxy`，其次为 `PRAXIS_RELAY_PROXY`。这两种方式会把代理固定在注册记录中，后续连接优先使用该值。需要日后切换代理时，建议只在 `[relay.proxy]` 中配置，该表在注册和每次连接器启动时读取。两处都省略时沿用 HTTP 客户端默认行为。`direct` 显式禁用代理。支持 `http`、`https`、`socks5`（本机解析）和 `socks5h`（代理解析），地址不得包含凭证、路径、查询或片段。指定的代理不可用时，连接器保持离线并退避重连。

## 内置私网连接

完整版 `praxis relay` 和独立服务端 `praxis-relay` 都带有实验性 Rust 网络客户端。两端可以各自选用内置客户端或系统已有的网络。使用系统网络的一端按原来的方式监听或连接可达地址，省略该端的私网参数即可。内置方式无需额外安装 VPN 程序，也不创建系统网卡。

服务端 `serve` 仍按原配置监听 `bind`，同时在私网地址上监听同一 TCP 端口。只想通过私网接入主机时，把 `bind` 设为 `127.0.0.1:43879`。双入口时浏览器继续走 `public_bind`，在 `enable` 时用 `--public-url` 指定浏览器能访问的地址。原有注册令牌、设备配对、指纹确认和撤销流程保持不变。

### Tailscale

先在两台机器上分别登录。浏览器打开终端给出的授权链接，也可以在首次启动时设置 `TS_AUTH_KEY`。服务器登录和运行时请使用同一状态目录。以下示例假设已配置双入口和注册令牌。

```sh
# Relay 服务器
export PRAXIS_RELAY_STATE_DIR=/var/lib/praxis-relay
export TS_HOSTNAME=praxis-edge
praxis-relay tailscale login
praxis-relay serve --config /etc/praxis-relay.toml --tailscale
```

```sh
# 运行 Praxis Daemon 的主机
praxis relay --site office tailscale login
praxis relay --site office enable --tailscale \
  --relay-url http://praxis-edge:43879 --public-url https://relay.example
```

可以使用节点名或登录后显示的私网 IPv4。`--site` 区分本机身份。服务端密钥在 `<state_dir>/tailscale/server.json`，主机密钥在 `<state_dir>/tailscale/<site>.json`。妥善备份这两个目录。使用自定义控制服务器或设备名时，登录和后续运行进程都应设置相同的 `TS_CONTROL_URL`、`TS_HOSTNAME`。

`tailscale status` 会使用本地身份实际连接控制服务器，检查身份时先停止使用该身份的常驻连接。`tailscale logout` 只移除本地密钥。在管理控制台撤销已登记设备才能彻底取消访问权。SDK 尚在开发中，建议保留应用层认证和 HTTPS。

### WireGuard

双方分别使用标准 `.conf` 文件。服务端示例地址为 `10.81.3.1/24`，设置 `ListenPort = 51820`，对端 `AllowedIPs = 10.81.3.2/32`。主机使用 `10.81.3.2/24`，对端设置 `AllowedIPs = 10.81.3.1/32` 和 `Endpoint = vpn.example:51820`。配置各自的私钥和对方公钥。主机在 NAT 后时可设置 `PersistentKeepalive = 25`。

```sh
# Relay 服务器
praxis-relay serve --config /etc/praxis-relay.toml --wireguard /etc/praxis/server.conf

# Daemon 主机
praxis relay enable --site lab --wireguard /etc/praxis/client.conf \
  --relay-url http://10.81.3.1:43879 --public-url https://relay.example
```

程序使用配置中的第一个接口地址建立 TCP 连接，目标填写相同地址族的私网 IP。放行服务端 WireGuard UDP 端口。注册只记录配置文件绝对路径，连接器启动时重新读取。`PRAXIS_RELAY_WIREGUARD` 对应两端的 `--wireguard`。不要同时指定出站代理和私网连接。明文 HTTP 在私网隧道终点解密，浏览器入口仍建议使用 HTTPS。

### 独立 TCP 映射

两端也可以单独运行映射。以下示例中，第一条把本机已启用认证的 Web 服务开放给私网，第二条在另一台机器上连接该服务。已安装系统客户端的访问端可以直接访问私网地址。

```sh
praxis relay tailscale serve 127.0.0.1:39100 --port 8080
praxis relay tailscale connect praxis-edge:8080 --bind 127.0.0.1:18080
praxis relay wireguard --profile server.conf --serve 8080 127.0.0.1:39100
praxis relay wireguard --profile client.conf --bind 127.0.0.1:18080 10.81.3.1:8080
```

映射会把对端流量转给本机服务，请确保该服务没有给回环来源免登录的权限。服务端可使用 `praxis-relay tailscale --state-dir <目录> …` 或 `praxis-relay wireguard …`。每个身份或 WireGuard 监听端口同时只供一个进程使用。

## Cloudflare 命名隧道与 Relay

`praxis-relay serve` 内置 `libcfd`，可以把双入口中的一个或两个接入已有的命名隧道。为每个入口分配独立隧道和域名。每条隧道的请求由对应 Relay 路由直接处理。请使用专用隧道，不要与其他业务共享域名路由。

| 入口 | 服务端参数 | 环境变量 |
| --- | --- | --- |
| 浏览器 | `--cloudflare-token-file` | `PRAXIS_RELAY_CLOUDFLARE_TOKEN_FILE` |
| 主机 | `--cloudflare-host-token-file` | `PRAXIS_RELAY_CLOUDFLARE_HOST_TOKEN_FILE` |

参数值是存放隧道连接令牌的文件路径。配置 `public_bind` 后再使用。浏览器配对地址应包含 `public_path`。主机入口可使用 Cloudflare Access 的 Service Auth 策略。主机执行 `praxis relay enable --cf-access-file /etc/praxis/access.json …`，也可设置 `PRAXIS_RELAY_CF_ACCESS_FILE`。文件格式为 `{"client_id":"<ID>","client_secret":"<密钥>"}`。凭证只随主地址同源 HTTPS 请求发送，独立下载域名不会收到。Access 凭证与 Relay 注册令牌分别配置。

容器部署时把密钥文件只读挂载给容器用户 `65532`，将上述参数加入 Compose 的 `command` 数组。WireGuard 需要额外映射相应的 UDP 端口。Tailscale 可用 `docker compose run --rm relay tailscale --state-dir /var/lib/praxis-relay login` 完成登录，随后使用同一数据卷运行 `serve --tailscale`。

## 通用进程托管

在 Daemon 全局 `config.toml` 使用 `[[process]]`。每项自选程序、参数与环境，和 `[[bridge]]` 可以共存，共享启停、异常重启、状态及日志机制。示例中的程序路径按本机实际情况填写。

```toml
[[process]]
name = "worker"
command = "/opt/tools/worker"
args = ["--config", "/etc/worker.toml"]
login_shell = false
env = { LOG_LEVEL = "info" }
```

空闲时执行 `praxis daemon restart` 生效。用 `praxis daemon status` 查看进程，`praxis logs --bridge worker` 查看日志。子进程继承 Daemon 环境，可能包含密钥。只在用户全局配置中添加自己信任的命令。

## 用 Docker Compose 部署 Relay 与 Hosted Web

两个服务可部署在同一台服务器，也可分别部署。Web 镜像包含前端静态站点、Caddy HTTP 服务器及 Paseo 授权声明；浏览器直接连接邀请中指定的 Relay，只需在每个 Relay 的 `app_origins` 中列出允许配对的 Web 站点来源。

| 服务 | GHCR 镜像 | 部署文件 | 宿主机默认监听 |
| --- | --- | --- | --- |
| Relay 双入口，纯环境变量 | `ghcr.io/nerdneilsfield/praxis-relay` | [relay/compose.env.yaml](../relay/compose.env.yaml) | 主机 `127.0.0.1:43879`，浏览器 `127.0.0.1:43881` |
| Relay，TOML 加环境变量 | `ghcr.io/nerdneilsfield/praxis-relay` | [relay/compose.yaml](../relay/compose.yaml) | `127.0.0.1:43879` |
| Web | `ghcr.io/nerdneilsfield/praxis-web` | [web/compose.yaml](../web/compose.yaml) | `127.0.0.1:43880` |

在目标服务器安装 Docker Engine 与 Docker Compose，将上表所需的 `compose.yaml` 分别保存到 `~/.config/praxis-relay/` 与 `~/.config/praxis-web/`（无需克隆仓库或安装 Rust/Bun；私有镜像需先登录 GHCR，并将示例域名与 IP 替换为实际值）。

两个 Relay 模板选一个，均使用项目名 `praxis-relay` 和命名卷 `praxis-relay_routes`。切换模板前保留现有卷和令牌，避免执行 `docker compose down -v`。以下环境变量与双入口示例适用于 Relay 0.8.6 及以上版本。

### 使用 relay.env 部署双入口

将 `relay/compose.env.yaml` 保存为 `~/.config/praxis-relay/compose.yaml`。宿主机只需准备 `relay.env`，无需另建 `relay.toml`。新部署可以用以下命令创建文件，已有文件请直接编辑并保留原令牌。

```sh
cd "$HOME/.config/praxis-relay"
if [ ! -e relay.env ]; then
  (umask 077
   printf 'PRAXIS_RELAY_REGISTRATION_TOKEN=%s\n' "$(openssl rand -hex 32)" > relay.env
   cat >> relay.env <<'EOF_ENV'
PRAXIS_RELAY_APP_ORIGINS=https://app.example
PRAXIS_RELAY_PUBLIC_PATH=/office/relay
PRAXIS_RELAY_PUBLISH=127.0.0.1:43879
PRAXIS_RELAY_PUBLIC_PUBLISH=127.0.0.1:43881
EOF_ENV
  )
fi
```

替换示例来源后运行以下命令。直接使用仓库中的文件时，加上 `-f relay/compose.env.yaml` 并指定 `relay.env` 的实际路径。

```sh
docker compose --env-file relay.env up -d
docker compose --env-file relay.env logs --tail 20 relay
```

`PRAXIS_RELAY_PUBLISH` 和 `PRAXIS_RELAY_PUBLIC_PUBLISH` 控制宿主机映射。容器内分别监听 `43879` 和 `43881`，一般只改宿主机映射即可。若修改容器内端口，也要同步修改 `ports` 的目标端口。将主机和浏览器的 HTTPS 入口分别转发到对应端口，浏览器入口保留 `/office/relay` 前缀。详见[双入口说明](#主机与浏览器使用不同入口)。

### 使用 TOML 部署 Relay 服务器

将 `relay/compose.yaml` 保存为 `~/.config/praxis-relay/compose.yaml`。可在 `relay.env` 中通过 `PRAXIS_RELAY_CONFIG` 指定宿主机的 TOML 路径，Compose 会将其挂载到容器的 `/etc/praxis-relay.toml`。同一文件中也可设置其他服务端环境变量覆盖 TOML 字段。

将 `https://app.example` 替换为实际 Web 站点来源（保留协议与非默认端口，去掉路径与末尾斜杠）。配置文件不含令牌，容器内 UID `65532` 须有读权限：

```sh
mkdir -p "$HOME/.config/praxis-relay"
cat > "$HOME/.config/praxis-relay/relay.toml" <<'EOF_CONFIG'
bind = "0.0.0.0:43879"
state_dir = "/var/lib/praxis-relay"
app_origins = ["https://app.example", "https://other.example:8443"]
EOF_CONFIG
chmod 644 "$HOME/.config/praxis-relay/relay.toml"
```

生成注册令牌并妥善保存在仓库外，供获准注册的主机执行 `praxis relay enable` 时使用（切勿写入网页构建或日志）：

```sh
env_file="$HOME/.config/praxis-relay/relay.env"
if [ ! -e "$env_file" ]; then
  (umask 077 && printf 'PRAXIS_RELAY_REGISTRATION_TOKEN=%s\n' "$(openssl rand -hex 32)" > "$env_file")
fi
```

> **Caution:** 命名卷 `praxis-relay_routes` 保存全部主机注册数据库。重启或升级时切勿执行 `docker compose down -v`，否则会永久删除所有注册路由数据。

启动并验证服务：

```sh
cd "$HOME/.config/praxis-relay"
docker compose --env-file relay.env pull
docker compose --env-file relay.env up -d
docker compose --env-file relay.env logs --tail 20 relay
curl -i -X POST http://127.0.0.1:43879/v1/register
```

预期结果：日志显示 `praxis-relay listening on 0.0.0.0:43879`，无令牌的 `POST /v1/register` 返回空 HTTP `404`。这条请求只能确认端口有响应。注册失败时还需检查主机入口和两侧的注册令牌。

使用 [HTTPS 反向代理](#反向代理要求) 时可保持宿主机默认绑定 `127.0.0.1:43879`。仅在完全受信任的内网直接提供 HTTP 服务时，可在 `relay.env` 中设置 `PRAXIS_RELAY_PUBLISH=192.168.10.20:8080` 并重新执行 `up -d`（容器内部仍监听 `43879`，更改端口不会自动启用 TLS）。

### 部署 Hosted Web 服务器

Web 容器无需配置中继地址、注册令牌或主机列表；新增 Relay 时只需在该 Relay 上放行 Web 来源，Web 容器无需修改或重启：

```sh
cd "$HOME/.config/praxis-web"
docker compose pull
docker compose up -d
```

将 `https://app.example` 的全部路径反向代理到 `http://127.0.0.1:43880`。容器会将 `/d/*` 回退到首页并长期缓存带哈希的静态资源。访问站点首页预期可见「我的主机」。若反向代理设置了 `Content-Security-Policy`，需确保 `connect-src` 允许浏览器访问所用的中继地址与下载地址。

### 分别升级或固定镜像版本

默认拉取 `latest`；如需锁定版本，在 Relay 的 `relay.env` 设置 `PRAXIS_RELAY_IMAGE=ghcr.io/nerdneilsfield/praxis-relay:<版本>`，或在 Web 的 `.env` 设置 `PRAXIS_WEB_IMAGE=ghcr.io/nerdneilsfield/praxis-web:<版本>`，再进入对应目录执行 `pull` 与 `up -d`。

## 二进制部署 Relay（可选）

从仓库根目录编译 Relay（macOS 使用 `scripts/cargo-slot-macos.sh build --release -p praxis-relay`，Linux 使用 `scripts/cargo-slot.sh build -j2 --release -p praxis-relay`），将 `target/release/praxis-relay` 复制到服务器，并准备配置 `relay.toml`：

```toml
bind = "127.0.0.1:43879"
state_dir = "/var/lib/praxis-relay"
app_origins = ["https://app.example", "https://other.example:8443"]
max_routes = 10000
max_connections = 128
```

```sh
PRAXIS_RELAY_REGISTRATION_TOKEN="<你的高熵令牌>" praxis-relay serve --config relay.toml
```

**升级提醒**　直接运行二进制时，未设置 `PRAXIS_RELAY_REGISTRATION_TOKEN` 或令牌为空白会关闭新注册（HTTP `404`）。已登记的连接器仍可用原有密钥上线。要添加主机，在 Relay 进程和注册命令中配置相同的非空令牌。Compose 默认要求设置令牌。

两种部署方式均限制每分钟最多注册 60 次；登记记录保存在 `routes.sqlite3`，停用主机后原记录仍计入 `max_routes`。

## 地址规范与反向代理要求

### Relay 地址与端口

`--relay-url`、`--down-url`、`--public-url` 和 `--public-down-url` 支持 HTTP、HTTPS、自定义端口和路径前缀，必须为服务根地址（不含账号密码、查询参数、片段或末尾 `/v1`）。`--app-url` 须为 HTTPS 来源，仅回环地址允许 HTTP。

- **公网**：使用带可信证书的 HTTPS（如 `https://relay.example:8443`）。浏览器通常会拦截 HTTPS 页面访问公网 HTTP 中继；Chrome 访问内网 HTTP 中继时优先使用私有 IP 或 `.local` 域名并允许本地网络访问。
- **内网 HTTP 风险**：会话正文仍受端到端加密保护，但纯 HTTP 主地址会向网络暴露注册令牌、路由密钥与连接票据；单独使用 HTTP 下载地址会暴露下载票据。

### 主机与浏览器使用不同入口

只配置 `bind` 时，原有单端口部署继续工作。如果主机能走内网，浏览器需要从公网访问，在同一个 `relay.toml` 增加 `public_bind` 即可分开两个入口。以下示例假设两个 HTTPS 反向代理都运行在 Relay 所在机器上。

```toml
bind = "127.0.0.1:43879"
public_bind = "127.0.0.1:43881"
state_dir = "/var/lib/praxis-relay"
app_origins = ["https://app.example"]
```

| 用途 | HTTPS 入口 | 转发端口 | 可用接口 |
| --- | --- | --- | --- |
| 主机连接器 | `https://relay.internal.example` | `43879` | 注册、控制、上传、下载 |
| 浏览器 | `https://relay.example` | `43881` | 建连、上传、下载 |

只将浏览器入口对公网开放。两个端口共用同一进程的路由和连接队列，浏览器和连接器的票据只能在各自的入口上传、下载。启用 `public_bind` 后，原来指向主机端口的浏览器反代须切换到浏览器端口，主机端口不再接受 `/v1/open`。

使用 TOML 版 `compose.yaml` 时，容器内的两个监听地址应分别为 `0.0.0.0:43879` 和 `0.0.0.0:43881`。在 `compose.yaml` 的 `ports` 下保留原有主机端口映射，再取消第二条端口映射的注释，默认映射为 `127.0.0.1:43881:43881`。已有单端口部署无需添加映射。

主机注册示例（`--app-url` 仍指向承载 Web 页面的站点）

```sh
praxis relay enable --site office \
  --relay-url https://relay.internal.example \
  --public-url https://relay.example \
  --app-url https://app.example
```

- 主机通过 `--relay-url` 注册、接收控制通知和上传，下载默认使用相同地址，可用 `--down-url` 单独指定。
- 邀请、设备列表中的站点选项和 `relay status` 显示 `--public-url`。指定后，浏览器下载也默认使用这个地址，主机的 `--down-url` 不会写进邀请。若浏览器另有专用下载域名，传 `--public-down-url https://download.example`。
- 省略两个 `--public-*` 参数时，邀请沿用主机的主地址和下载地址。两个新参数也适用于多个反向代理共用一个 `bind` 的部署。
- 已有浏览器书签保存的是配对时的地址。迁移时保留原浏览器域名并修改反代目标即可沿用书签。更换浏览器域名后，需要使用新地址生成邀请并重新配对。

### 浏览器入口的可选路径前缀

双端口部署可以在 `relay.toml` 中设置 `public_path = "/office/relay"`。路径以 `/` 开头，无末尾斜杠，每段可以包含英文字母、数字、短横线和下划线。主机入口保持原路径。注册时将 `--public-url` 设为 `https://relay.example/office/relay`，浏览器请求 `/office/relay/v1/open`、`/office/relay/v1/up` 和 `/office/relay/v1/down`。使用单独的 `--public-down-url` 时，也要保证反向代理最终把相同前缀转给 Relay。

前缀默认关闭。启用后浏览器端口不再提供根路径 `/v1/*`。如果反向代理已经负责剥离前缀，保持 `public_path` 未设置即可。切换浏览器可见的路径会影响已有书签，可在反代保留原路径映射或用新地址重新配对。路径会出现在邀请、浏览器书签和反向代理日志中，不能当作访问凭据。

注册、控制接口不接受带 `Origin` 的请求。浏览器入口只为已配置的来源及对应请求方法返回跨域预检许可。错误凭证、非法建连参数、未知路径、带查询参数的请求和不匹配的方法统一返回空 `404`，跨域浏览器可能只显示网络错误。上传序号冲突、批次过大和限流仍分别返回 `409`、`413`、`429`。

每条在线路由最多同时容纳 8 个连接，其中最多 4 个等待双方领取下载流。建连突发额度为 8 次，每秒恢复 1 次，关闭连接不会立即返还建连额度。建连请求体须在 5 秒内读完，上限为 1 KiB。此限制按路由计算，不依赖反向代理转发的客户端 IP。

### 反向代理要求

用 HTTPS 反向代理将 `https://relay.example:8443/v1/` 转发至 `praxis-relay` 并保留 `/v1/` 前缀：

- 允许方法 `OPTIONS`、`GET`、`POST`，透传 `Authorization`、`Content-Type`、`X-Sequence` 请求头。
- 关闭缓存与响应缓冲，及时发送响应头；请求体上限至少 `256 KiB`，流式连接空闲超时大于 `90 s`。
- 关闭对上传请求的自动重试，不要记录完整请求路径、请求体、响应体或 `Authorization` 头，并对注册与建连接口按来源限流。
- `/v1/up` 接收按序密文，`/v1/down` 返回对端字节流。`/v1/control` 始终走连接器主地址。所有请求必须落到同一个 `praxis-relay` 进程（连接票据与队列仅存于内存）。

控制流空闲时每隔 15–25 秒发送保活，连接器和浏览器在各自连续 25–35 秒无发送时保活。主机控制流断开后会在 0.5–1 秒内首次重连，随后按指数退避并随机错峰，间隔上限 30 秒。

控制流与数据流分开处理。主机反向代理应透传 `/v1/control` 的 `X-Praxis-Connector` 请求头。Relay 验证主机凭证后用它识别本次连接器进程。控制流断开时暂停接受新连接，双方都已领取下载流且仍能传输的连接可继续工作约 30 秒。同一进程及时恢复控制流后可继续使用这些连接。更换连接器、超过保留时间或任一下载流中断都会关闭对应连接。没有进程标识时，控制流断开立即关闭数据连接。Relay 进程重启仍需重新建连。

浏览器合并同步发送的小消息，主机合并已就绪的 RPC 与 HTTP 回复。每个方向独立从 64 KiB 的批次上限开始，根据较大批次的发送与确认耗时调整上限，最高 256 KiB。每次只发送一个批次，上传确认丢失时关闭连接，不重放已提交的批次。浏览器在已连接后按加密记录计算 90 秒接收超时，单条大消息可以跨越多个计时周期。单次上传仍有 30 秒限制。

新版浏览器在加密的设备证明中声明支持填充，主机在加密的授权结果中确认。授权后，双方将小于 2 KiB 的单条消息连同标志和填充长度补齐到 128 字节的整数倍，再加密。空心跳与 1–126 字节的消息对应相同的 146 字节记录。每条短消息多占 1–128 字节，较大消息保持原分片方式。未协商填充的 v2 连接使用原格式。填充不隐藏握手、消息时间、流量总量或目标域名。

浏览器把 P-256 私钥与 HKDF 根密钥作为不可导出的 Web Crypto 密钥存入 IndexedDB，但站点脚本仍可派生 ML-DSA 私钥并读取已解密内容，因此务必使用受控 HTTPS 来源并避免引入第三方脚本。中继无需解密即可转发数据，但仍可见连接地址、路由、时间与流量大小。

## 本地构建与发布容器镜像

在仓库根目录执行（使用 `relay/Dockerfile.dockerignore` 与 `web/.dockerignore` 控制构建上下文）：

```sh
docker build -f relay/Dockerfile -t praxis-relay:local .
docker build -t praxis-web:local ./web
```

推送发布标签触发 GHCR 多架构（`linux/amd64`、`linux/arm64`）镜像构建，不会触发 CLI 或 Desktop 的 `v*` 发布流程（需 `GITHUB_TOKEN` 具备 `contents: read` 与 `packages: write`）：

```sh
# 发布 Praxis Relay
git tag relay-v1.2.3
git push origin relay-v1.2.3

# 发布 Praxis Web
git tag web-v1.2.3
git push origin web-v1.2.3
```

每次构建均写入 `sha-<完整提交哈希>`；正式版标签同步写入版本号与 `latest`，预发布标签（如 `web-v1.2.3-rc.1`）不更新 `latest`。在 GitHub Actions 手动触发 **Release Praxis Relay** 或 **Release Praxis Web** 时同样保留既有 `latest`。
