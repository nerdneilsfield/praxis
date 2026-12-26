# 通过一个站点访问多台 Praxis 主机

一个 Web 站点可以连接多个 Relay，每台主机可以使用自己的中继。打开站点首页查看已配对的主机，或收藏 `/d/<alias>` 直接进入某台主机。书签依赖当前浏览器在该站点的 IndexedDB 中保存的设备密钥。换浏览器或清除站点数据后需要重新配对。主机列表不会上传到站点。

## 端到端加密

浏览器与主机连接器必须同时使用 Relay v2。旧邀请不能使用，连接失败时不会降级。中继的 HTTP 路径仍使用 `/v1/`。

每次连接都在 Noise NKpsk2 中结合临时 ML-KEM-768 和 X25519，使用 ChaCha20-Poly1305 加密消息。浏览器先核对邀请中固定的主机密钥和主机的 ML-DSA-65 签名，再发送邀请凭证及设备证明。连接器要求设备的 P-256 和 ML-DSA-65 签名都有效。查看[握手与配对协议](plans/2026-12-26-relay-pq.md)了解细节。

如果页面报告主机身份验证失败，请先在主机上核实配置和站点地址。确认主机密钥已更换后，通过本机终端重新配对。

## 用 Docker Compose 部署

两个服务可以部署在同一台机器上，也可以分别部署。Web 镜像包含网站、Caddy HTTP 服务器和 Paseo 的授权与修改声明。浏览器直接连接邀请指定的 Relay。在每个 Relay 的 `app_origins` 中列出允许配对的 Web 站点。

| 服务 | GHCR 镜像 | 部署文件 | 宿主机监听地址 |
| --- | --- | --- | --- |
| Relay | `ghcr.io/nerdneilsfield/praxis-relay` | [relay/compose.yaml](../relay/compose.yaml) | `127.0.0.1:43879` |
| Web | `ghcr.io/nerdneilsfield/praxis-web` | [web/compose.yaml](../web/compose.yaml) | `127.0.0.1:43880` |

在目标服务器上安装 Docker Engine 和 Docker Compose。将上表中需要的 `compose.yaml` 分别保存到 `~/.config/praxis-relay/` 和 `~/.config/praxis-web/`，无需克隆仓库、安装 Rust 或 Bun，也无需另外上传网页文件。以下命令假定镜像已发布且有拉取权限。私有包需先登录 GHCR。请将示例域名和 IP 地址换成实际部署地址。

### Relay 服务器

首次部署时，将 `https://app.example` 换成浏览器访问的网页源，保留协议和非默认端口，去掉路径和末尾的斜杠。配置文件不含令牌，容器内的 UID 65532 需要能读取它。

```sh
mkdir -p "$HOME/.config/praxis-relay"
cat > "$HOME/.config/praxis-relay/relay.toml" <<'EOF_CONFIG'
bind = "0.0.0.0:43879"
state_dir = "/var/lib/praxis-relay"
app_origins = ["https://app.example", "https://other.example:8443"]
EOF_CONFIG
chmod 644 "$HOME/.config/praxis-relay/relay.toml"
```

用 OpenSSL 生成注册令牌，保存在仓库外。将同一令牌安全地提供给获准注册的主机，用于 `praxis relay enable`。不要把令牌写入网页构建或日志。

```sh
env_file="$HOME/.config/praxis-relay/relay.env"
if [ ! -e "$env_file" ]; then
  (umask 077 && printf 'PRAXIS_RELAY_REGISTRATION_TOKEN=%s\n' "$(openssl rand -hex 32)" > "$env_file")
fi
```

启动或升级中继时，复用已有的配置和令牌。重建容器会中断活动连接，已注册的主机可以重新连接。命名卷 `praxis-relay_routes` 保存注册数据库。**不要执行 `down -v`，它会删除注册数据。**

```sh
cd "$HOME/.config/praxis-relay"
docker compose --env-file relay.env pull
docker compose --env-file relay.env up -d
docker compose --env-file relay.env logs --tail 20 relay
curl -i -X POST http://127.0.0.1:43879/v1/register
```

日志应显示 `praxis-relay listening on 0.0.0.0:43879`。上面的请求没有携带注册令牌，应返回 `401`。Compose 默认在宿主机的 `127.0.0.1:43879` 发布 HTTP 端口。使用 [HTTPS 反向代理](#反向代理)时可以保留这个默认值，让代理在外部端口（例如 `8443`）终止 TLS。

如需在受信任的内网直接提供 HTTP 服务，在 `relay.env` 中设置 `PRAXIS_RELAY_PUBLISH=192.168.10.20:8080`，使用宿主机实际的内网 IP。重新执行 `docker compose --env-file relay.env up -d` 后，主机与浏览器通过 `http://192.168.10.20:8080` 连接。容器内部仍监听 `43879`。更改端口不会自动启用 TLS。

### Web 服务器

Web 容器无需配置中继地址、注册令牌或服务器列表。添加新的 Relay 时，在该 Relay 上允许站点来源，然后在主机上配置地址。Web 站点无需改动或重启。

```sh
cd "$HOME/.config/praxis-web"
docker compose pull
docker compose up -d
```

将 `https://app.example` 的全部路径反代到 `http://127.0.0.1:43880`。容器会把 `/d/*` 回退到首页，并长期缓存带哈希的资源。访问站点首页应能看到“我的主机”。如果反向代理设置了内容安全策略，请确保 `connect-src` 允许浏览器访问所用的中继和下载地址。

### 分别升级或固定版本

只在需要升级的服务目录执行对应命令。默认拉取 `latest`，也可以在 Relay 的 `relay.env` 中设置 `PRAXIS_RELAY_IMAGE=ghcr.io/nerdneilsfield/praxis-relay:1.2.3`，或在 Web 的 `.env` 中设置 `PRAXIS_WEB_IMAGE=ghcr.io/nerdneilsfield/praxis-web:1.2.3`。版本号仅为示例，请替换为已发布的版本。

```sh
# Relay
cd "$HOME/.config/praxis-relay"
docker compose --env-file relay.env pull
docker compose --env-file relay.env up -d

# Web
cd "$HOME/.config/praxis-web"
docker compose pull
docker compose up -d
```

## 可选的中继二进制部署

从仓库根目录构建 `praxis-relay` 和 `praxis`。下面使用 macOS 的项目脚本，Linux 使用 `scripts/cargo-slot.sh build -j2 --release --workspace`。

```sh
scripts/cargo-slot-macos.sh build --release --workspace
```

将 `target/release/praxis-relay` 放到中继服务器上。把下面的配置保存为 `relay.toml`，替换示例域名，为服务用户准备可写的持久目录。`app_origins` 至少填写一个可信来源。每项只包含协议、主机名和可选端口，末尾没有斜杠。使用一个站点时可写成 `app_origins = ["https://app.example"]`。

```toml
bind = "127.0.0.1:43879"
state_dir = "/var/lib/praxis-relay"
app_origins = ["https://app.example", "https://other.example:8443"]
max_routes = 10000
max_connections = 128
```

```sh
praxis-relay serve --config relay.toml
```

对外开放之前，给中继进程和获准注册的主机上的 `praxis relay enable` 命令提供相同的环境变量 `PRAXIS_RELAY_REGISTRATION_TOKEN`。不要将它注入网页构建或记录在日志中。直接运行二进制时，未设置此变量将允许匿名注册。Compose 要求令牌非空。

两种部署方式每分钟最多允许注册 60 次。登记信息保存在 `routes.sqlite3`，停用主机后登记记录仍计入 `max_routes`。

## Relay 地址与端口

`--relay-url` 和 `--down-url` 都支持 HTTP、HTTPS、自定义端口和路径前缀。地址应为服务根地址，不含账号、密码、查询参数、片段或末尾的 `/v1`。配对链接会保留所选协议和端口。`--app-url` 仍需使用 HTTPS 来源，只有回环地址可使用 HTTP。

- 公网建议使用带可信证书的 HTTPS，例如 `https://relay.example:8443`。浏览器通常会拦截 HTTPS 网页向公网 HTTP 地址发起的请求。在 Chrome 中访问内网 HTTP 中继时，优先使用私有 IP 或 `.local` 域名，并按提示授予本地网络访问权限。普通域名即使解析到内网 IP，也可能被拦截。
- 普通 HTTP 仅建议用于可信网络。会话内容仍受端到端加密保护，但 HTTP 主地址会暴露注册令牌、路由密钥和连接票据。单独使用 HTTP 下载地址也会暴露下载票据。

## 反向代理

用 HTTPS 反向代理把 `https://relay.example:8443/v1/` 转发给此进程，保留 `/v1/` 前缀。允许 `OPTIONS`、`GET`、`POST` 和 `Authorization`、`Content-Type`、`X-Sequence` 请求头。关闭缓存和响应缓冲，及时发送响应头，允许至少 256 KiB 的请求体和超过 90 秒的流式连接空闲时间。关闭对上传请求的自动重试。不要记录请求体或授权头。按来源限制注册和打开连接的频率，知道路由标识的人也能消耗该路由的待领取名额。

`/v1/up` 接收按序提交的密文，`/v1/down` 持续返回对端的字节流。可将后者代理到独立域名，在主机注册时用 `--down-url` 指定。配对链接会携带该地址，省略时下载走主地址。控制流 `/v1/control` 始终走主地址。两侧的所有请求都要到达同一个中继进程，连接票据和队列只保存在内存中。

浏览器把 P-256 私钥与 HKDF 根密钥作为不可导出的 Web Crypto 密钥存入 IndexedDB。站点脚本仍能派生 ML-DSA 私钥并读取已解密内容。请使用受控的 HTTPS 来源，避免第三方脚本。中继无需解密会话就能转发数据，仍能观察连接地址、路由、时间及流量大小。分离上下行不保证通信不可识别。

## 配对和撤销

在主机的全局配置 `$HOME/.config/praxis/config.toml` 指定默认配对站点。将示例域名替换成你信任的 Praxis Web 站点。使用 `--config` 时，`pair` 读取指定的文件。

```toml
[relay]
app_url = "https://app.example"
```

在每台主机上为 `praxis relay enable` 安全地设置 `PRAXIS_RELAY_REGISTRATION_TOKEN`，注册成功后即可从命令环境中移除。使用自定义状态目录时，给每条命令和 daemon 传入相同的 `--state-dir`。

```sh
# 在工作站上执行
praxis relay enable --relay-url https://relay.example:8443 --name 工作站

# 在笔记本上执行，使用另一个中继和独立下载域名
praxis relay enable --relay-url https://relay-b.example --down-url https://down-b.example:9443 \
  --name 笔记本
```

注册不会重启正在工作的 daemon。下次启动时 daemon 会管理连接器，已有任务请等空闲后再重启。`praxis relay connect` 供前台运行连接器使用，不能和同一状态目录的托管连接器并行。在每台主机上确认 `praxis relay status` 显示 `online` 后，运行 `praxis relay pair`。

上例中两台主机生成的链接都以 `https://app.example/#offer=` 开头。片段包含该主机的中继地址、可选下载地址、路由、主机公钥信息、名称和一次性邀请凭证。请只打开可信主机生成的链接，打开时浏览器就会联系其中指定的中继。主机和浏览器都必须能访问这些地址。

### 更换配对站点

`praxis relay pair --app-url https://other.example:8443` 只替换本次邀请链接和二维码中的站点。省略该选项时优先用 `relay enable --app-url` 指定的站点，其次用全局 `[relay].app_url`。没有指定站点时，配对命令会提示设置一个。修改全局默认值后重新生成邀请即可，无需重启 daemon。

也可以在首次打开前手动将 `https://app.example/#offer=…` 改为 `https://other.example:8443/#offer=…`。完整保留 `#offer=` 及其后的内容。片段是 Base64URL 编码的 JSON，含一次性凭证，请勿分享给第三方。换站点不会更换 Relay，也不需要重新注册主机。

新站点必须运行兼容的 Praxis Web，并获得 Relay 的 `app_origins` 授权。修改该列表后重启 Relay。新站点能读取邀请及解密后的会话内容，务必确认域名。不同来源之间不共享浏览器密钥和书签。已经使用过的邀请不能在另一站点复用，需重新执行配对命令。

### 确认设备与管理授权

1. 用目标浏览器打开终端中的链接或扫描二维码。邀请限用一次，有效期为 180 秒。页面读取后会清除 URL 中的邀请片段。确认网页显示的中继地址与主机配置一致。
2. 对照网页和终端的 32 位十六进制设备指纹。只有相符时才在终端输入 `y`。保持网页打开，直至终端显示 `Paired`。主机在确认后会通过加密通道再次检查浏览器是否在线。配对成功后，浏览器按主机保存中继和下载地址。刷新书签时不需要再次使用邀请。
3. 默认授权为读取该 daemon 的全部受信任项目。需要发送消息、上传和取消时使用 `praxis relay pair --message`。需要回答待处理决策时另加 `--decide`。远程页面不提供终端、端口转发或文件编辑。
4. 在本机用 `praxis relay devices` 查看设备，执行 `praxis relay revoke <设备指纹>` 断开并撤销该设备。仅从网页移除主机会删除浏览器书签和设备密钥，主机侧仍需撤销。`praxis relay disable` 停用该主机的远程访问并清除本地注册和设备记录。

## 单独构建和发布镜像

在仓库根目录按需构建。两个命令分别使用 `relay/Dockerfile.dockerignore` 和 `web/.dockerignore` 限制构建上下文。用本地镜像时，将对应的 `PRAXIS_RELAY_IMAGE` 或 `PRAXIS_WEB_IMAGE` 设为下方镜像名，跳过 `pull`，直接执行对应的 `up -d`。

```sh
docker build -f relay/Dockerfile -t praxis-relay:local .
docker build -t praxis-web:local ./web
```

发布到 GHCR 时，在要发布的提交上执行对应的一组命令。两个工作流独立构建 `linux/amd64` 和 `linux/arm64`，不会触发 CLI 或 Desktop 的 `v*` 发布。仓库的 `GITHUB_TOKEN` 需要 `contents: read` 和 `packages: write` 权限。首次发布后确认包的可见性和拉取权限。

```sh
# Release Praxis Relay
git tag relay-v1.2.3
git push origin relay-v1.2.3

# Release Praxis Web
git tag web-v1.2.3
git push origin web-v1.2.3
```

每次发布都写入 `sha-<完整提交哈希>`。推送正式版标签还会写入对应的版本号（如 `1.2.3`）并更新该服务的 `latest`。推送 `web-v1.2.3-rc.1` 等预发布标签只增加版本号，不更新 `latest`。

手动发布时，在 GitHub Actions 中选择 **Release Praxis Relay** 或 **Release Praxis Web**，点击 **Run workflow**。选择分支只发布提交哈希标签。指定对应组件的版本标签还会发布该版本号。手动执行始终保留原有的 `latest`。
