# 工作区、扩展与 ACP

本文说明项目信任、`AGENTS.md` 与持久记忆、内置与自定义技能、MCP 服务、钩子、目标阻塞，以及编辑器 ACP 服务端与外部 ACP Agent 客户端配置。

## 项目信任

项目信任决定 Praxis 是否加载工作区内的 `AGENTS.md`、`AGENTS.local.md`、项目记忆、项目技能（`.agents/skills/`）、`.praxis/project.toml`、`.praxis/mcp.json` 以及 `.praxis/hooks/` 下的 Python 钩子。打开左栏的 **新建或添加工作区**，切换 **默认信任全部工作区**。开关立即保存，无需新建目录。TUI 和 Web 可用 `/trust all on` 与 `/trust all off`。

| CLI 命令 | 当前主机的行为 |
| --- | --- |
| `praxis trust all` | 查看默认值 |
| `praxis trust all on` | 已有和新增项目继承信任，项目配置、钩子、MCP 和技能按受信任项目加载 |
| `praxis trust all off` | 关闭默认信任，保留逐项允许和拒绝的决定 |

每个 Daemon 在自己的 `<state_dir>/trust.toml` 中保存 `trust_all`，新安装默认关闭。显式决定优先。开启时添加的项目继承主机的默认值，关掉后不会遗留一条永久允许记录。默认关闭时，主动添加一个从未设置过的项目仍会按原有流程信任它。重新添加已拒绝的项目会保留原决定。

项目列表来自已登记目录和会话，按项目根去重。已配置的远程渠道用户可在其操作权限内访问受信任项目。打开主机默认信任也会覆盖未单独设置的全局 Bot 共享目录。要给某个项目设置例外，可在项目目录执行以下命令。

```bash
praxis trust status
praxis trust allow
praxis trust deny
```

> **Warning:** 执行 `praxis trust allow` 后，Praxis 会在创建或重载会话时自动加载项目目录下的 `AGENTS.md`、`AGENTS.local.md`、记忆、`.agents/skills/`、`.praxis/hooks/` 钩子，以及 `.praxis/mcp.json` 中声明的本地 `stdio` MCP 启动命令。模型程序与钩子在 `[sandbox]` 内运行，但本地 `stdio` MCP 启动命令**不经过 sandbox**，项目信任也不会提升隔离强度。在信任任何外部仓库前，先审查上述文件。

信任状态按项目记录在 `<state_dir>/trust.toml` 中（记录主机默认值和单项决定，不再对项目配置文件做 SHA-256 哈希校验，修改 `.praxis/project.toml`、技能或钩子不会反复触发重新信任；旧版 `projects.toml` 已不再读取）。

- **项目归并规则**：Git 仓库的 `project` 为主检出根目录（git common dir 设置了 `core.worktree` 时按其解析，否则取 `git worktree list` 首项；工作区必须位于主检出或已登记的 worktree 之内，防止伪造 `.git` 冒充其他项目）。主检出与所有 linked worktree 共用同一条信任记录；非 Git 目录自成一个项目。
- **撤销信任**：执行 `praxis trust deny` 后，既有会话在下次打开、运行或 `/reload` 时不再加载项目扩展，且远程 Bridge 立即失去对该项目的访问权。

## 指令文件与持久记忆

### 固定入口快照

创建会话时，Praxis 将以下入口文件固定为上下文快照，使长对话期间提示前缀保持稳定、利于 Prompt Cache 命中：

- **全局范围**：`$HOME/.agents/AGENTS.md`（始终单独加载，不受 `--config` 或 `PRAXIS_CONFIG` 影响），随后是全局配置目录下的 `AGENTS.md` 与 `memories/MEMORY.md`（默认 `$HOME/.config/praxis/`）。
- **项目范围**（仅项目受信任时）：工作区根目录下的 `AGENTS.md`、`AGENTS.local.md`（本地私人项目指令，不提交 Git）与 `<memory_dir>/MEMORY.md`（`<memory_dir>` 默认 `.praxis/memories`，可在 `.praxis/project.toml` 或 `[workspaces."<abs_path>"]` 覆写）。

运行 `/context` 或 `/reload` 可查看当前快照中包含的非空入口文件及其路径。修改入口文件或切换项目信任后，在 TUI 输入 `/reload` 或运行 `praxis session <ID> reload` 使其生效。

### Route A Markdown 持久记忆

除 `MEMORY.md` 概览文件外，Praxis 采用「磁盘 Markdown 单一事实来源 + SQLite FTS5 自动同步索引」的持久记忆机制：

- **文件即真相**：全局记忆卡片位于 `<config_dir>/memories/*.md`，受信任项目记忆卡片位于 `<memory_dir>/*.md`，每条卡片使用 YAML front matter 记录 `id`、`kind`（`fact` / `preference` / `decision` / `lesson` / `episode`）、`title`、`tags`、`importance`、`pinned` 与 `auto_inject`。可直接编辑或纳入 Git，访问前按文件 mtime/size 自动同步到 SQLite `memories` / `memories_fts` 索引。
- **不重复注入**：`MEMORY.md` 概览卡同样可检索与编辑，但不会在系统提示之外再次作为动态记忆重复注入。
- **召回模式**：通过 `praxis memory mode auto|pinned|off`、TUI `/memory mode ...` 或 Web「记忆」面板切换：`auto` 同时注入置顶卡片与按当前提问 FTS5 召回的卡片，`pinned` 仅注入置顶卡片，`off` 关闭动态注入。
- **整理与提炼**：
  - `praxis memory list|search|add|pin|unpin|delete|digest`（或 TUI `/memory`、`/digest`、Web 记忆面板、Python `praxis.memory`、MCP `praxis_memory_*`）用于读写与阶段提炼。
  - `/refine [global]` 或 `praxis session <ID> refine [--global] [--yes]` 整理记忆并展示完整 diff，确认后才落盘（不修改 `AGENTS.md`）。
  - `/distill [global] <goal>` 或 `praxis session <ID> distill [--global] [--yes] <goal>` 提取可复用技能或脚本：默认写入受信任项目的 `.agents/skills/`，带 `global` / `--global` 时写入全局 `<config_dir>/skills/<skill-name>/SKILL.md` 及辅助脚本（无需项目信任）。

## 内置技能与自定义技能

每个技能目录包含一份 `SKILL.md`，顶部使用 YAML front matter 声明名称与描述。Praxis 随二进制提供 14 个技能。它们在目录中排在前面，作用域为 `builtin`，路径显示为 `builtin:<name>`。可用 `praxis skill <名称>` 查看内置用法。

| 任务 | 内置技能 |
| --- | --- |
| 查操作签名、用 Bash 或 Python、处理超时和权限错误 | `praxis-python`、`praxis-host`、`praxis-interpreters` |
| 追溯决策、查归档日志、恢复压缩前的证据、接手工作 | `praxis-history`、`praxis-handoff` |
| 管理后台作业、唤醒、定时任务、预览端口 | `praxis-jobs` |
| 读写文档、生成图片、交付附件、展示交互图表或独立页面 | `praxis-files`、`praxis-charts`、`answer-me-with-html` |
| 协作、跨回合调查、接入外部 Agent、分享可复用经验 | `praxis-agents`、`praxis-workflow`、`praxis-acp`、`praxis-forum` |
| 搜索和读取网页 | `web-search` |

自定义技能按以下顺序扫描，同名时后者覆盖前者（覆盖内置技能时沿用原位置）：

1. `$HOME/.agents/skills/`
2. `<config_dir>/skills/`
3. 受信任项目根目录的 `.agents/skills/`

```markdown
---
name: review
description: Inspect diffs for correctness regressions and concrete bugs
---

Inspect the staged or unstaged diff and report concrete failing scenarios.
```

- **禁止模型自主调用**：在 front matter 加入 `disable-model-invocation: true` 后，技能仅出现在 `praxis skills` / `/skills` 中，不暴露给模型目录；只有人类用户消息里的 `$skill-name` 会展开它，智能体间转发的消息不展开。
- **目录预算控制**：技能目录按字符估算超过当前模型 `context_window` 的 `2%` 时，非内置技能退化为名称列表并提示模型通过 `await praxis.skills.list()` 读取简介；内置技能始终保留简介。
- **显式触发**：在消息中写 `$skill-name` 会将该技能正文作为 `<skill>` 块注入本回合（未匹配的 `$PATH` 等标记原样保留）；TUI 与 Web 输入 `$` 均支持补全。

## MCP 服务

MCP 服务器定义在 Pi 兼容的 `mcp.json` 中（顶层键 `mcpServers`）。先加载全局 `<config_dir>/mcp.json`，项目受信任时再合并 `.praxis/mcp.json`。若项目配置中同名条目仅包含 `"enabled": false`（不含 `command`、`url`、`type` 等定义字段），则仅停用该全局服务。

### 传输类型与字段

- `"stdio"`（未设 `url` 且省略 `type` 时默认）：启动本地子进程 MCP 服务，支持 `command`、`args`、`env`、`cwd`（相对路径基于工作区解析）。
- `"streamable-http"`（别名 `"http"`，配置了 `url` 且省略 `type` 时默认）：连接远端 Streamable HTTP 服务，支持 `url` 与可选 `headers`。

两种方式均支持 `enabled`（默认 `true`）与单次调用超时 `timeout`（秒，与当前执行剩余超时取较小值）。`command`、`args`、`url`、`cwd` 支持 `$VAR` / `${VAR}` 与 `~` 展开；`env` 与 `headers` 另支持 `!` 开头的 `/bin/sh -c` 命令取值（如 `"!pass show mcp/token"`）。

```json
{
  "mcpServers": {
    "files": {
      "type": "stdio",
      "command": "node",
      "args": ["/path/to/mcp-server.js", "${WORKSPACE}"],
      "timeout": 15
    },
    "remote-docs": {
      "type": "streamable-http",
      "url": "https://mcp.example.com/mcp",
      "headers": {
        "Authorization": "Bearer ${MCP_TOKEN}"
      }
    }
  }
}
```

启动本地 `stdio` MCP 子进程时，Praxis 自动过滤模型目录、`models.json`、`mcp.json` 引用的敏感环境变量及全局 `[execution].env_exclude` 匹配的变量。连接在会话内按需建立并复用，变更配置或信任状态后执行 `/reload` 生效。

## 钩子与目标阻塞

- **钩子**：支持全局 `config.toml` 与受信任项目 `.praxis/project.toml` 中的 `[[hooks]]` 命令钩子，以及 `<config_dir>/hooks/*.py` 与 `.praxis/hooks/*.py` 中的 Python 钩子。按「全局命令 → 项目命令 → Python 钩子」顺序在 `[sandbox]` 内执行，运行时机、事件 JSON 与退出码见 [配置参考 · 钩子](configuration.md#钩子)，Python 写法见 [Python 库 · 钩子](design/python.md#钩子)。
- **目标阻塞（`goal_blocked`）**：在目标模式或 `/auto` 下遇到缺凭据、需求未决等外部阻碍时，模型可调用 `praxis.goal.block(reason, category=...)` 写入 `goal_blocked` 事件并在 TUI、Web 与 `sessions/list` 展示阻塞原因。处于 `/auto` 时自动暂停后续续跑（原因为 `blocked: <reason>`），直到人类用户发来新消息或变更、完成、清除目标后解除。

## 编辑器接入与外部 Agent（ACP）

### Praxis 作为 ACP 服务端（接入 Zed 等编辑器）

通过 `praxis acp` 将 Praxis 作为基于 stdio 的 Agent Client Protocol 服务端接入支持的编辑器（如 Zed）或 Paseo 插件（[paseo-praxis](https://github.com/nerdneilsfield/paseo-praxis)）：

```json
{
  "agent_servers": {
    "Praxis": {
      "command": "praxis",
      "args": ["acp"]
    }
  }
}
```

如需为编辑器新建的会话传递 `--model`、`--effort`、`--base-url` 或 `--remote`，将参数写在 `acp` 之前（例如 `"args": ["--model", "gpt-5.4", "acp"]`）。编辑器会话配置下拉菜单直接暴露 `model`、`mode`（`build` / `plan`）、`effort`（`default` 表示回到配置默认值）与 `permissions`（`read-only` / `low` / `auto` / `full-access`）。`praxis acp` 不在通道内弹出登录或信任交互，接入前需先在终端完成 `praxis trust allow` 与 `praxis auth login`。

### Praxis 作为 ACP 客户端（托管外部 Agent）

Praxis 可将外部 ACP Agent（如 `codex`、`claude`、`opencode`、`pi`、`gemini`、`cursor`、`kilo`、`agy` 等，见 [配置参考 · 外部 ACP Agent](configuration.md#外部-acp-agent)）作为一等会话或子代理接入，共用同一个 Daemon 历史库、TUI/Web/Desktop 界面与 `praxis mcp serve` 协作工具注入。双向同步 `Plan`/`Build` 模式与权限预设，并在 Daemon 重启或子进程重建后按 `loadSession` 能力恢复会话。完整协议边界见 [ACP 设计规范](design/acp.md)。
