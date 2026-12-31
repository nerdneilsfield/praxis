# 安全模型与故障排查

本文第一部分说明 Praxis 的身份、权限、沙箱与数据保护边界；第二部分按实际症状给出低风险、可验证的故障排查步骤。

## 安全模型

Praxis 将访问路径清晰划分为四类安全边界，不把远程渠道、模型代码或 Bot 委派与主机 Owner 混为一谈。核心授权规则统一收敛在 `crates/praxis-policy` 中。

![本人设备配对访问与 Bot 跨主机委派边界图](assets/host-access.svg)

*图示对照了两条远端路径：本人通过已配对浏览器经 Relay 接入目标主机 Owner；Bot 通过按目标授予的独立权限向指定 Chat 发起操作并接收回执，二者身份与权限相互隔离。*

### 1. 本机 Owner 与已配对 Owner

- **同权原则**：本机客户端（CLI、TUI、ACP、Desktop、本机 `praxis web`）与经加密配对确认的 Relay 设备均具有完整 **Owner** 权限，可执行文件读写、终端、端口转发、Bot 管理与配置调整。
- **身份独立**：每台已配对设备保留独立的设备指纹（`owner_device`），由受信任的网关/连接器在 `initialize` 阶段注入，请求体中客户端自报的 `origin`、`owner_device`、`agent_session`、`bridge_channel`、`principal`、`delegation` 与 `caller` 字段均会在网关层（`praxis_policy::owner::browser_frame`）被剥离，无法伪造。
- **独立去重与撤销**：普通消息幂等作用域按主体区分（本机 Owner、配对设备 `owner:<device_id>`、Bridge `origin`、Agent `agent:<session>`），避免跨设备消息碰撞；撤销单台设备立即断开该设备在所有 Relay 站点上的连接，不影响其他已配对设备。

> **Warning:** 确认配对一台 Relay 设备即授予该浏览器对本机的完整 Owner 控制权（含文件编辑、命令执行与 Daemon 控制）。仅在逐字核对 32 位十六进制设备指纹一致且确认对方为本人受控设备后，再点击确认或输入 `y`。

### 2. 远程 Bridge（飞书、Telegram 等）

飞书与 Telegram 等独立 Bridge 进程通过 `[[remote]]` 声明允许接入的 `(channel, user)` 与权限集合（`read`、`message`、`control`、`decide`），并受以下硬边界约束：

- **项目信任边界**：Bridge 只能访问本机[已信任且已登记](workspace.md#项目信任)、目录仍存在的项目（记录于 `<state_dir>/trust.toml`）。未信任或不存在的路径统一返回不含路径信息的 `denied`。
- **方法级拦截**：`Principal::Bridge` 在 RPC 入口即拒绝全部 `bot/*`、`agent/*`、`relay/manage` 与宿主内部协作方法，并拒绝 `daemon/stop`、`daemon/logs`、`workspace/fileWrite`、`workspace/gitAction`、`session/markRead`、`session/askUser`、`session/export`、`session/import*`、`schedule/runs`、`jobs/start` 与 `terminal/*`。
- **禁止静默升权**：Bridge 调用 `decision/answer` 时不能设置 `remember = true`（只能逐次批准，不能写入本会话长期免审）；带 `origin` 的请求禁止传入 `config`、`base_url`、`env` 或 `state_dir_cli` 覆盖 Daemon 配置。

### 3. 模型与钩子沙箱（`[sandbox]`）

模型提交的 Bash/Python 程序、用户的 `!sh`/`!py`、目标检查命令与钩子（`[[hooks]]`、`.praxis/hooks/*.py`）均通过 `praxis sandbox` 在操作系统沙箱内启动（Linux 使用 Landlock + seccomp，macOS 使用 Seatbelt）：

- **四档权限预设**：`read-only`、`low`、`auto`（新装默认）、`full-access`。`plan` 模式强制叠加只读并禁用越权（`approval = "never"`）。
- **模型不能自行放权**：模型自身的宿主调用（`praxis.self.control` / `session/peerControl`）禁止修改任何会话的 sandbox 权限。
- **Unix socket 与 Daemon 保护**：`low` 与 `read-only` 模式下禁止沙箱内程序连接 Unix socket，防止沙箱内代码直连 `daemon.sock` 自行审批待决定事项。`auto` 在开启网络时允许访问 Unix socket；若需要阻止程序接触本机 socket，请切换为 `low` 或 `read-only`。
- **不静默降级**：Linux 内核不支持 Landlock 时，解释器直接报错拒绝启动，不会在无提示下退回无沙箱运行。

### 4. 跨主机 Bot 委派（`bot/delivery`）

全局 Bot 管理另一台主机上的 Chat 时，使用独立于 Owner 配对的 Noise 静态密钥与目标授权（`delivery_grants`）：

- **最小权限范围**：每条授权绑定来源 Bot 公钥、目标 Chat 与显式范围（默认仅 `send`；可按需勾选 `steer`、`stop`、`create`、`review`，其中 `create` 与 `review` 要求同时包含 `send`，且 `create` 仅允许以原生 Chat 为模板）。
- **永不升格为 Owner**：Bot 委派不能操作未授权的 Chat，不能修改主机配置或配对设备。撤销父授权会级联撤销由其创建的子授权，立即阻断未开始的投递与后续远端读取。

### 5. 凭据、项目信任与浏览器书签

- **文件权限**：`auth.json`、`active-accounts.json`、`daemon.sock` 与日志文件在 Unix 下权限设为 `0600`（日志目录与 Relay 配置目录为 `0700`）。不要将配置目录或状态目录提交到版本库。
- **子进程环境变量过滤**：模型程序与本地 `stdio` MCP 子进程启动前，Praxis 自动过滤模型目录、`models.json`、`mcp.json` 引用的密钥环境变量及 `[execution].env_exclude` 匹配的变量。注意：本地 `stdio` MCP 启动命令本身不在 `[sandbox]` 内运行，因此执行 `praxis trust allow` 前必须检查项目中的 `.praxis/mcp.json`、`.praxis/hooks/` 与 `.praxis/project.toml`。
- **撤销设备与忘记书签是两件事**：
  - 在主机（终端 `praxis relay revoke <指纹>` 或工作台「配对与设备 → 撤销设备」）执行**撤销**，会立即在主机所有 Relay 站点移除该设备公钥并断开其连接。
  - 在浏览器首页点击**忘记书签**，只删除该浏览器本地 IndexedDB 中的书签与私钥，不会撤销主机上的授权记录。设备遗失时必须从另一台受控设备或主机终端执行撤销。

---

## 故障排查

排查时遵循先无损诊断、再修改配置的顺序。通用第一步是运行环境自检与查看近期日志：

```bash
praxis doctor
praxis logs -n 100 --level warn
```

`praxis doctor` 会逐项检查工作区、配置文件语法、项目信任、默认模型、凭据、Daemon 与外部工具，存在 `FAIL` 时退出码为 `1`。

### 安装与运行环境

**症状**：命令提示找不到 `git`、`rg`、`bash`、`python3`，或 `praxis` 无法启动。

1. 运行 `praxis doctor` 定位缺失项。
2. 确认上述工具已安装并位于当前 Shell 的 `PATH` 中；若 Bash 不在 `/bin/bash`，在 `$HOME/.config/praxis/config.toml` 设置 `[execution].shell`。
3. 仅需连接远端主机时，可使用 `praxis-remote`（仅依赖 `ssh`）。

### 模型认证、代理与限流停靠

**症状 1**：在远端服务器上执行 `praxis auth login openai-codex`，浏览器登录完成后回调 `localhost:1455` 失败。
- **原因**：浏览器在本地电脑打开，无法访问远端机器的回环端口。
- **解决方法**：在本地浏览器完成登录后，直接复制地址栏里的完整回调 URL，粘贴回远端终端即可完成换取令牌（仅 CLI `praxis auth login` 支持粘贴，TUI `/login` 不读取粘贴）。

**症状 2**：本机已启动 Ollama / LM Studio / llama.cpp / vLLM，但模型列表未出现或无法连接。
- **诊断**：确认本机监听端口是否与默认回环地址一致（见[本地模型平台自动发现](configuration.md#本地模型平台自动发现免-api-key)），运行 `praxis models --refresh`。
- **说明**：Praxis 访问本机回环端点已自动绕过 `HTTP_PROXY` / `ALL_PROXY`。若本地模型服务监听非默认端口或局域网 IP，在 `models.json` 中为对应 provider 配置 `baseUrl`（无需填 `apiKey`）。

**症状 3**：会话出现 `quota_parked` 或长时间暂停，且在定时任务面板中看不到对应计划。
- **原因**：所有主模型与 `[model].fallback` 候选均进入限流或配额冷却，且预计恢复时间不超过 24 小时，Daemon 自动登记了系统恢复唤醒（`purpose = "quota-park"`），与个人定时计划分开管理。
- **处理**：运行 `praxis auth status` 查看各账户配额窗口与冷却倒计时；若希望立即切到其他可用模型，可取消当前等待并用 `/model` 或 `[model].fallback` 切换。

### 项目信任、技能、钩子与 MCP 未加载

**症状**：仓库中的 `AGENTS.md`、`.agents/skills/`、`.praxis/hooks/` 或 `.praxis/mcp.json` 未生效，提示 `project files skipped`。

1. 在项目根目录运行 `praxis trust status` 查看当前状态。
2. 检查上述项目文件内容安全后，运行 `praxis trust allow`。
3. 已打开的会话需运行 `/reload` 或 `praxis session <ID> reload` 才会重新读取入口快照、技能与 MCP 配置。

### 沙箱报错或意外只读

**症状 1**：Linux 上执行命令报错提示内核不支持 Landlock。
- **原因**：Praxis 默认拒绝在内核不支持 Landlock 时静默降级为无沙箱。
- **解决方法**：升级到支持 Landlock 的内核；若在受控隔离容器内确需关闭沙箱，可将 `[sandbox].mode` 设为 `"off"` 或按会话切换为 `/permissions full-access`。

**症状 2**：工作区无法写入，且无法切换为 `auto` 或 `full-access`。
- **原因**：当前会话处于 `plan` 模式，系统强制施加只读与 `approval = "never"`。
- **解决方法**：执行 `/plan build`（或批准模型提交的计划）切回 `build` 模式。

### Web 网关登录失败、`403` 或 `429`

先区分[直连和 Relay](relay.md#直连登录与-relay-配对怎么选)。直连 Web 登录码有效期为 30 分钟，期间可重复使用。Relay 邀请限用一次，默认 180 秒过期。

**症状**：经局域网、Tailscale 或反向代理访问 `praxis web` 时出现 `403 Forbidden`、`401 Unauthorized` 或 `429 Too Many Requests`。

1. 在运行 `praxis web` 的主机查看告警日志：`praxis logs -n 50 --level warn`，日志会列出被拒请求的 `origin`、`host`、`peer` 与 `x-forwarded-*` 头。
2. **反代场景报 `403`**：确认已传入 `--trust-proxies <反代IP或CIDR>`（或受控环境下 `--trust-proxy`），并核对反代透传了 `Host`、`X-Forwarded-Host`、`X-Forwarded-Proto` 与 WebSocket 升级头；使用不同浏览器来源时补充 `--allowed-origin <ORIGIN>`。
3. **局域网免密不生效**：确认 `--trust-clients` 包含真实客户端网段，且经反代接入时该反代已加入 `--trust-proxies`（非可信来源无法伪造 `X-Forwarded-For`）。
4. **报 `429`**：单个客户端 IP 在 60 秒内登录或配对失败达 20 次触发限流，等待 60 秒后使用正确口令或重新生成配对链接登录。

### Relay 注册或建连返回空 404

先确认请求到了正确的入口。双端口下主机使用 `bind` 注册、建立控制连接，浏览器使用 `public_bind` 建连。注册时两边的 `PRAXIS_RELAY_REGISTRATION_TOKEN` 必须非空且一致。浏览器地址要包含 `public_path`，除非反代已完成对应路径映射。核对 `app_origins` 中的协议、域名与端口。无凭证访问注册接口会得到同样的空 404，不能据此判断注册是否可用。详见[部署和反代](relay.md#地址规范与反向代理要求)。

### Relay 配对失败、主机密钥不匹配或设备被撤销

**症状 1**：扫码或打开 `#offer=` 链接提示邀请过期或无效。
- **原因**：Relay 邀请限用一次，有效期 180 秒，且同一站点生成新邀请会替换旧邀请；另外需确认目标主机 `praxis relay status` 显示 `online`，且该 Web 站点来源已列入中继服务器的 `app_origins`。
- **解决方法**：在主机重新生成邀请，并在 3 分钟内完成指纹核对。

**症状 2**：页面提示主机身份验证失败。
- **原因**：浏览器书签固定了配对时的主机公钥与 ML-DSA-65 签名密钥；若主机执行过 `praxis relay disable` 后重新注册，或配置地址有误，校验会故意中止且不会降级。
- **解决方法**：先在主机核实 `praxis relay status` 与站点地址。确认属于预期重建后，在浏览器忘记旧书签并重新配对。

**症状 3**：连接突然中断且无法重连，或误撤了当前设备。
- **原因**：该设备指纹已在主机侧被撤销。
- **解决方法**：从另一台已授权设备或直接在主机终端执行 `praxis relay pair` 重新配对。

### 跨主机 Bot 投递无法连接或提示权限不足

- **目标主机未开启投递监听**：跨主机接收端 Daemon 需在启动环境中设置 `PRAXIS_DELIVERY_LISTEN`（如监听地址与端口），修改后需重启目标 Daemon。
- **审阅意见或引导/停止被拒**：审阅意见绑定目标回合的差异版本，引导与停止绑定查询时的回合 ID；目标发生变化后需先重新查询状态或差异再操作。
- **创建 Chat 被拒**：`create` 范围要求同时授予 `send`，且模板目标必须是未归档的原生顶层 Chat（不支持 ACP 会话或子会话）。

### Daemon 无法停止与源码构建问题

**症状 1**：`praxis daemon stop` 或 `praxis daemon restart` 返回 `busy`。
- **原因**：仍有活动回合或待确认的文件撤销在运行。
- **解决方法**：运行 `praxis daemon status` 查看活动会话，等待回合完成或先执行 `praxis session <ID> cancel` 后再停止。若服务无响应或确认可中断全部工作，参见[强制停止与重启](cli-and-tui.md#停止或重启本机-daemon)。

**症状 2**：源码构建在低内存 Linux 开发机上被系统杀掉，或单测挂起。
- **处理**：Linux 下统一使用 `scripts/cargo-slot.sh`（单槽位、6 GB 内存上限、加 `-j2`）而非裸 `cargo`；macOS 使用 `scripts/cargo-slot-macos.sh`。在新 worktree 只编译 `--lib` 跑单测前，先构建出 `target/debug/praxis`（详见[开发指南](development.md#测试静态检查与资源受限构建脚本)）。

### 何时收集现场信息

若以上步骤仍无法恢复，收集以下无敏信息再提交 issue（切勿附带 `auth.json`、`relay.env`、API key 或一次性 `#offer=` 链接）：

- `praxis --version` 与 `praxis doctor --json` 输出
- `praxis config show --sources` 输出（该命令自动隐藏密钥）
- `praxis logs -n 200 --level info` 相关时间段日志（敏感查询参数与 Bearer token 已自动脱敏）
