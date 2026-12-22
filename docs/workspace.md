# 工作区与扩展

## 项目信任

项目信任决定 Praxis 是否读取工作区内的 `AGENTS.md`、`AGENTS.local.md`、项目记忆、项目技能、`.praxis/project.toml`、`.praxis/mcp.json` 以及 `.praxis/hooks/` 下的 Python 钩子。在项目目录或命令行执行下列子命令查询或变更信任状态：

```bash
praxis trust status
praxis trust allow
praxis trust deny
```

> 警示：执行 `praxis trust allow` 后，Praxis 会在创建或重载会话时自动加载项目目录下的 `AGENTS.md`、`AGENTS.local.md`、记忆、`.agents/skills/`、`.praxis/hooks/` 下的钩子以及 `.praxis/mcp.json` 中配置的本地 `stdio` MCP 启动命令。模型调用的本地命令和钩子在 `[sandbox]` 设定的 sandbox 里以当前用户权限运行，MCP 启动命令不经过 sandbox，项目信任本身也不改变隔离程度，授权不可信仓库可能导致任意本地命令被执行；授权前先检查上述项目文件。

信任状态按项目记录在状态目录的 `trust.toml` 中（仅记录允许或拒绝，不再对项目配置文件做 SHA-256 哈希校验，修改 `.praxis/project.toml`、技能或钩子时不会反复失效或弹出重新信任提示）。旧的 `projects.toml` 不再读取，需要重新信任一次。Git 仓库的项目是主检出：git common dir 设了 `core.worktree`（submodule 就是这样）时按它解析，否则取 `git worktree list` 的第一项。工作区必须位于这个主检出或它列出的某个 worktree 之内，否则工作区自成一个项目，所以一个目录不能靠自己的 `.git` 文件或 `core.worktree` 冒充别的项目。主检出和它的所有 worktree 共用同一条记录；非 Git 目录的项目就是该目录。执行 `praxis trust deny` 撤销项目信任后，之前创建的会话在下一次打开、运行或重载之前需要重新执行 `praxis trust allow` 才能继续以受信任状态访问扩展配置。

## 指令文件与记忆

Praxis 在创建会话时把下列入口文件内容固定为上下文快照，使长对话期间前缀保持稳定：

- 全局范围：`$HOME/.agents/AGENTS.md`，全局配置目录下的 `AGENTS.md` 与 `memories/MEMORY.md`（默认 `$HOME/.config/praxis/`）；前者更宽泛，排在配置目录指令之前，且不受 `--config` 或 `PRAXIS_CONFIG` 影响；
- 项目范围：项目受信任时，读取工作区根目录下的 `AGENTS.md`、`AGENTS.local.md`（不进 git 的私人项目指令）与 `<memory_dir>/MEMORY.md`。`<memory_dir>` 默认为 `.praxis/memories`，可通过 `.praxis/project.toml` 或 `[workspaces."<abs_path>"]` 修改。

`/context` 与 `reload` 报告会列出快照中非空的入口文档及其路径。

修改上述文件或切换项目信任后，可在 TUI 输入 `/reload` 或运行 `praxis session <ID> reload` 重新加载入口快照、项目信任、技能与 MCP 配置。

除 `MEMORY.md` 概览文件外，Praxis 采用 Markdown 单一事实来源 + SQLite FTS5 自动同步索引的持久记忆模式（Route A）：

- **磁盘文件即真相**：全局记忆卡片存放在 `<config_dir>/memories/*.md`，受信任项目的记忆卡片存放在 `<memory_dir>/*.md`（默认 `.praxis/memories/`），每条卡片使用 YAML front matter 记录 `id`、`kind`（`fact` / `preference` / `decision` / `lesson` / `episode`）、`title`、`tags`、`importance`、`pinned` 与 `auto_inject`；可直接用任意编辑器修改或纳入 Git，Praxis 会在访问前按文件 mtime/size 自动同步到 SQLite `memories` / `memories_fts` 索引。
- **统一展示、不重复注入**：`MEMORY.md` 概览卡也会出现在记忆面板与列表中供检索和编辑，但不会在系统提示之外再次作为动态记忆重复注入。
- **召回模式**：通过 `praxis memory mode auto|pinned|off`、TUI `/memory mode ...` 或 Web「记忆」面板切换：`auto` 自动结合置顶卡片与当前提问的 FTS5 关键词召回注入上下文，`pinned` 仅注入置顶卡片，`off` 关闭动态注入。
- **提炼与管理**：通过 `praxis memory list|search|add|pin|unpin|delete|digest`、TUI `/memory` / `/digest`、Web 右侧抽屉「记忆」面板，以及模型侧 `praxis.memory`（Python SDK）、`praxis host memory` 与 MCP `praxis_memory_*` 读写；`/digest` 可从当前会话已提交历史自动提炼可编辑的阶段摘要卡片。

需要整理经验时，运行 `/refine` 或 `praxis session <ID> refine [--yes]` 整理项目记忆，运行 `/refine global` 或 `praxis session <ID> refine --global [--yes]` 整理全局记忆；需要提炼可复用技能或脚本时，运行 `/distill <goal>` 或 `praxis session <ID> distill [--yes] <goal>` 写入项目 `.agents/skills/`（需项目受信任），或传入 `global` / `--global`（`/distill global <goal>`、`praxis session <ID> distill --global [--yes] <goal>`）直接写入全局 `<config_dir>/skills/<skill-name>/SKILL.md` 及辅助脚本，无需项目信任即可被 `Skills::from_config` 自动发现。模型生成待变更文件后，Praxis 先展示完整 diff，等待终端确认 `y`、`yes` 或命令行传入 `--yes` 后再写入磁盘。记忆整理只调整记忆文件，不修改 `AGENTS.md`。

## 自定义技能

每个技能对应一个包含 `SKILL.md` 的目录，文件顶部通过 YAML front matter 声明名称与用途。二进制内置十个技能（`praxis-python`、`praxis-agents`、`praxis-host`、`praxis-interpreters`、`praxis-charts`、`praxis-handoff`、`web-search`、`praxis-workflow`、`praxis-acp`、`praxis-forum`，范围 `builtin`，路径显示为 `builtin:<名字>`），它们在所有技能列表中固定排在最前，其余技能按名称排序。Praxis 先载入内置技能，再按以下顺序扫描并加载其余技能，同名时后者覆盖前者（覆盖内置技能的同名技能沿用其位置）：

1. 全局 `$HOME/.agents/skills/`
2. 全局配置目录下的 `skills/`
3. 受信任项目工作区根目录下的 `.agents/skills/`

```markdown
---
name: review
description: Inspect diffs for correctness regressions and concrete bugs
---

Inspect the staged or unstaged diff and report concrete failing scenarios.
```

在 front matter 中加入 `disable-model-invocation: true` 后，该技能只出现在 `praxis skills` / `/skills` 列表中，不会放入提供给模型按需调用的技能目录。技能目录按字符估算超过当前模型 `context_window` 的 `2%` 时，系统提示只列出技能名称并提示模型通过 `await praxis.skills.list()` 读取简介；内置技能始终保留简介。

在消息中写入 `$skill-name` 可在该回合把对应技能正文作为 `<skill>` 块随用户消息注入上下文，未匹配到技能名的标记（如 `$PATH`）会原样保留；在 TUI 输入 `$`（不在首行 `/` 命令中）会弹出匹配技能名与简介的补全菜单，按 `Tab` 或 `Enter` 插入 `$<name> `。仅直接由用户发出的消息会展开带有 `disable-model-invocation: true` 的技能，智能体之间转发的消息不会展开此类技能。

## MCP 服务

MCP 服务器定义在 Pi 兼容的 `mcp.json` 中，顶层字段为 `mcpServers`。Praxis 先加载全局 `<config_dir>/mcp.json`，当项目受信任时再合并项目根目录中的 `.praxis/mcp.json`。若项目 `.praxis/mcp.json` 中同名服务只配置了 `"enabled": false`，而没有 `command`、`url`、`type` 等定义字段，则仅停用对应全局服务。

### 传输类型与字段

- `"stdio"`：启动本地子进程 MCP 服务，使用 `command`、`args`、`env` 与 `cwd`，其中相对路径的 `cwd` 基于工作区解析。未配置 `url` 且省略 `type` 时默认使用此方式。
- `"streamable-http"`（别名 `"http"`）：通过 `url` 与可选 `headers` 连接远端 Streamable HTTP 服务。配置了 `url` 且省略 `type` 时默认使用此方式。

两种方式均支持 `enabled` 与单次调用超时 `timeout`。`enabled` 默认为 `true`；`timeout` 单位为秒，并与当前执行的剩余超时取较小值。`command`、`args`、`url`、`cwd` 支持 `$VAR` / `${VAR}` 与 `~` 展开；`env` 与 `headers` 除 `$VAR` / `${VAR}` 与 `~` 外，也支持以 `!` 开头的 `/bin/sh -c` 命令取值，如 `"!pass show mcp/token"`。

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

### 环境变量过滤与重载

启动本地 `stdio` MCP 子进程时，Praxis 自动过滤模型目录（内置 provider 与 `models.json` 中所有 provider 和模型）与 `mcp.json` 引用的敏感环境变量以及全局 `[execution].env_exclude` 匹配的变量，防止子进程继承账户或服务密钥。MCP 连接在会话内按需首次建立并复用，断线后于下次调用重连；变更配置或信任状态后运行 `/reload` 或 `praxis session <ID> reload` 使新配置生效。

## 钩子

用户可在全局配置与项目配置中定义两类钩子：全局 `config.toml` 或受信任项目 `.praxis/project.toml` 中的 `[[hooks]]` 命令钩子，以及 `<config_dir>/hooks/*.py` 或受信任项目 `.praxis/hooks/*.py` 中的 Python 钩子。执行时先运行全局配置，再运行项目配置，最后按路径顺序运行 Python 钩子。运行时机、事件字段与退出码约定见[配置参考](configuration.md#钩子)，Python 写法见 [Python 库](design/python.md#钩子)。

## 目标阻塞

在 `/auto` 或目标模式下遇到缺少凭据、需求不明确等外部阻塞时，模型可调用 `praxis.goal.block(reason, category=...)`（宿主操作 `goal.block`）写入一条 `goal_blocked` 历史事件，并在 TUI、Web 与 `sessions/list` 中展示阻塞原因。处于 `/auto` 模式时，活动的 `goal_blocked` 状态会暂停后续自动回合（停止原因为 `blocked: <reason>`），直到用户直接发送新消息或变更、完成、清除目标后才解除；智能体之间转发的消息不会解除该状态。

## 编辑器接入（ACP）

通过 `praxis acp` 可将 Praxis 作为基于 stdio 的 Agent Client Protocol（ACP）服务端接入支持的编辑器（例如 Zed）：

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

需要将 `--model`、`--base-url` 或 `--remote` 等选项应用于编辑器建立的会话时，将参数写在 `acp` 之前（例如 `"args": ["--model", "gpt-5.4", "acp"]`）。编辑器的会话配置里可以直接切换模型、模式（`build` / `plan`）、推理强度（`default` 表示回到配置默认值）与权限预设（`permissions`：`read-only` / `default` / `auto` / `full-access`），效果等同 TUI 的 `/model`、`/plan`、`/effort` 与 `/permissions`。`praxis acp` 作为 Daemon 客户端运行，不会自动弹出登录或项目信任交互，需先在终端完成对应项目的 `praxis trust allow` 与 `praxis auth login`。

作为 ACP 客户端调用外部 Agent（`[agents.profiles.<name>]`）时，Praxis 深度适配了 `codex`、`claude`、`opencode`、`pi`、`cursor`、`kilo` 等 Agent：自动识别 `opencode` / `pi`（含 `pi-acp` / `pi-agent`）配置项与子代理状态，双向同步 `Plan`/`Build` 模式与权限预设，并在 Daemon 重启或外部子进程重建重连时自动恢复已持久化的会话权限与模式。
