# 用 Bots 管理工作区和跨项目任务

每个 Bot 都有名称、长期职责和独立的对话记录。创建时选择活动范围。升级前创建的 Bot 保持全局范围。修改名称或职责时，范围和工作目录保持不变。

| 选择 | 运行目录 | 适合的任务 |
| --- | --- | --- |
| 当前工作区 | 创建时指定的已登记目录 | 直接修改本地文件，查阅本工作区的历史，向同一目录的 Chat 派活 |
| 全局 | Daemon 状态目录下独立的 `bots/<目录 ID>` | 跨项目查看同一 Daemon 上的 Chat，让目标 Chat 在各自工作区执行任务并汇总回报 |

## 创建工作区 Bot

1. 在已登记的目录中运行 `praxis bots`，或运行 `praxis --workspace /path/to/workspace bots`。远程连接时请指定主机上的工作区路径。
2. 确认 `w` 旁边显示的目录正确，输入 `w`，填写名称和职责，例如“维护前端测试。修改前先列出影响范围。”单独输入一行 `.` 结束。
3. 发送“列出当前工作区的 Chat 和最近一次测试结果”。切到另一个工作区后，回到原目录才能从当前工作区列表找到它。

如果菜单没有 `w`，用 `praxis --list-workspaces` 核对目录，并用 `praxis --workspace /path/to/workspace trust status` 检查项目是否受信任。即使两个目录属于同一个 Git 项目，工作区 Bot 的会话列表、历史搜索、派活和新建 Chat 也只覆盖绑定的目录。文件和命令权限仍由现有沙箱及审批设置决定。

## 创建全局 Bot

在终端运行 `praxis bots`，无需先进入项目目录。

1. 输入 `n` 并回车，填写一个未使用的名称，例如 `发布协调员`。
2. 输入长期职责，例如“先汇总各项目最近的测试结果。只向我点名的 Chat 派活。汇报时区分已完成、失败和等待确认的任务。”另起一行输入 `.` 并回车。
3. 在打开的对话中发送“列出这台主机上未归档的项目 Chat，按项目分组，先不要派活”。核对工作区、名称和会话 ID。
4. 选定目标后发送“请让刚才列出的 API 项目测试 Chat 运行现有测试。等它回报后，列出失败用例和日志位置”。前面有任务时，新消息会排队。投递成功只表示消息已送达，执行结果以目标 Chat 的回报为准。

关闭终端后，再运行 `praxis bots` 并输入列表编号即可继续。长期职责用于后续请求。创建 Bot 本身不会开启定时巡检。

## 从其他入口继续

| 入口 | 操作 |
| --- | --- |
| 已打开的 TUI | 输入 `/bots`，选择已有 Bot |
| Web，含手机浏览器 | 点击 **Bots** 或打开 `#/bots`。`#/bots/<session_id>` 可直接进入指定 Bot |
| Desktop | 在 **工作区 → Bots** 打开，macOS 按 `⌘⇧B`，其他平台按 `Ctrl+Shift+B` |
| Desktop 深链 | `praxis://bots` 沿用当前主机或连接中心的默认选择。`praxis://bots?profile=My%20Host` 指定名为 `My Host` 的连接 |
| 飞书、Telegram | 在主机上完成下方授权，再发送 `/bots` 选择 Bot |

Web 和 Desktop 的 **Bots** 页面有 **全局** 和 **当前工作区** 两个列表。先在项目页选好工作区，再打开 **Bots → 新建 Bot**，确认运行范围和路径。两个列表均可修改名称与职责、归档和恢复。归档会隐藏列表中的条目，保留对话记录。若两端看到不同的名单，先检查是否连接了同一个 Daemon。

## 修改 Bot 权限

新安装后，普通 Chat、工作区 Bot 和全局 Bot 都默认使用 `auto`，可使用网络、Unix socket 和 GPU，模型请求在沙箱外执行时自动放行。全局 Bot 可以直接处理项目文件，也可以委派给项目 Chat。已有的 `[sandbox]` 配置会继续用于新会话。

在 Web 或 Desktop 打开 **Bots → 目标 Bot → 权限**，也可以在 Bot 对话中发送 `/permissions` 或 `/trust`。Plan 模式下工作区只读，先切换到 Build 再选择执行权限。执行权限只影响当前 Bot，工作区 Bot 可查看和调度的会话范围保持不变。

以下命令适用于新版 Web、Desktop 和 TUI。

| 需要 | 命令 |
| --- | --- |
| 自动允许沙箱外执行 | `/permissions auto` |
| 低权限模式，可允许一次或在本会话记住同一命令 | `/permissions low` |
| 关闭执行沙箱，允许命令使用主机账户权限 | `/permissions full-access` |
| 信任或撤销信任 | `/trust on` 或 `/trust off` |

信任全局 Bot 的目录只影响该 Bot。工作区 Bot 与项目下的其他 Bot 和普通 Chat 共用项目信任。

## 允许飞书或 Telegram 访问

先按 [Bridge 配置](design/bridge.md#信任模型) 设置渠道所有者和 `[[remote]]` 权限。列出 Bot 需要 `read`，发送任务还需要 `message`。

工作区 Bot 沿用所属项目的信任设置。先发送 `/workspace` 选择它所在的工作区，再发送 `/bots`。列表也会显示已授权的全局 Bot。绑定工作区 Bot 时，`/new` 会在同一目录创建普通 Chat。撤销项目的信任会同时影响该项目下的普通 Chat 和工作区 Bot。

### 单独授权全局 Bot

**授权前请确认访问范围。** 全局 Bot 能读取同一 Daemon 的跨项目会话目录和历史，并向其他 Chat 派活。信任 Bot 目录会让具备相应权限的远程渠道接触这些能力。只授权给可以管理这些项目的用户。长期职责会出现在有权读取该会话的客户端收到的摘要中，请勿写入密钥。

1. 在 Daemon 主机上运行 `praxis sessions --all --json`。按名称找到 `bot_scope` 为 `global` 的 Bot，复制 `workspace` 的完整值。路径位于状态目录的 `bots/` 下，末尾的目录名与 `session_id` 分别生成。
2. 把下方示例路径换成刚复制的目录。在使用自定义状态目录或配置时，沿用创建 Bot 时的 `--state-dir` 和 `--config`。

   ```bash
   BOT_DIR='/absolute/path/to/state/bots/directory-id'
   praxis --workspace "$BOT_DIR" trust allow
   praxis --workspace "$BOT_DIR" trust status
   ```

3. 确认输出为 `trusted`，在聊天里发送 `/bots` 并选择目标。需要查找归档条目时发送 `/bots archived`。用 `/sessions` 切回普通 Chat，或用 `/workspace` 选择项目后再执行 `/new`。
4. 要撤销访问，在主机上运行 `praxis --workspace "$BOT_DIR" trust deny`。重新发送 `/bots` 检查列表。归档和撤销信任是两个独立操作。

开发接口见 [Python](design/python.md#bot-跨项目派活) 和 [RPC](design/rpc.md#方法)。
