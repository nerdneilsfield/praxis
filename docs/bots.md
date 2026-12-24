# 用 Bots 管理跨项目任务

一个 Bot 有自己的名称、长期职责、工作目录和对话记录。你可以让它查看同一台 Daemon 上多个项目的 Chat，向已有 Chat 派活，再把执行结果汇总到 Bot 的对话里。项目文件由目标 Chat 在自己的工作区处理。

## 创建第一个 Bot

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

Web 和 Desktop 可创建 Bot、修改名称与职责、归档和恢复。归档会隐藏列表中的条目，保留对话记录。若两端看到不同的名单，先检查是否连接了同一个 Daemon。

## 允许飞书或 Telegram 访问

先按 [Bridge 配置](design/bridge.md#信任模型) 设置渠道所有者和 `[[remote]]` 权限。列出 Bot 需要 `read`，发送任务还需要 `message`。

**授权前请确认访问范围。** Bot 能读取同一 Daemon 的跨项目会话目录和历史，并向其他 Chat 派活。信任 Bot 目录会让具备相应权限的远程渠道接触这些能力。只授权给可以管理这些项目的用户。长期职责会出现在有权读取该会话的客户端收到的摘要中，请勿写入密钥。

1. 在 Daemon 主机上运行 `praxis sessions --all --json`。按名称找到 Bot，复制 `workspace` 的完整值。路径位于状态目录的 `bots/` 下，末尾的目录名与 `session_id` 分别生成。
2. 把下方示例路径换成刚复制的目录。在使用自定义状态目录或配置时，沿用创建 Bot 时的 `--state-dir` 和 `--config`。

   ```bash
   BOT_DIR='/absolute/path/to/state/bots/directory-id'
   praxis --workspace "$BOT_DIR" trust allow
   praxis --workspace "$BOT_DIR" trust status
   ```

3. 确认输出为 `trusted`，在聊天里发送 `/bots` 并选择目标。需要查找归档条目时发送 `/bots archived`。用 `/sessions` 切回普通 Chat，或用 `/workspace` 选择项目后再执行 `/new`。
4. 要撤销访问，在主机上运行 `praxis --workspace "$BOT_DIR" trust deny`。重新发送 `/bots` 检查列表。归档和撤销信任是两个独立操作。

开发接口见 [Python](design/python.md#bot-跨项目派活) 和 [RPC](design/rpc.md#方法)。
