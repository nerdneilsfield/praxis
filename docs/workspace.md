# 工作区与扩展

## 信任管理

工作区信任控制 Praxis 是否读取项目内的 `AGENTS.md`、项目记忆、项目技能与 `.praxis/project.toml` 检查命令；模型执行的 Shell 命令仍以当前用户权限运行。授权或调整当前目录信任状态：

```bash
praxis trust
praxis trust status
praxis untrust
```

信任状态按仓库根目录记录在状态目录的 `projects.toml` 中。执行 `praxis untrust` 撤销信任后，曾在受信任状态下创建的会话需要重新执行 `praxis trust` 才能恢复。

## 指令文件与记忆

Praxis 在创建会话时读取全局配置目录（默认 `$HOME/.config/praxis/`）下的 `AGENTS.md` 与 `memories/MEMORY.md`；在受信任工作区同时读取仓库根目录的 `AGENTS.md` 与 `<memory_dir>/MEMORY.md`，`<memory_dir>` 默认为 `.praxis/memories`。

- 修改上述入口文件后，在会话中执行 `/reload` 可使最新内容生效。
- 在会话中执行 `/refine` 整理工作区记忆，或执行 `/refine global`（CLI 传参时写作 `"/refine global"`）整理全局记忆；Praxis 会先展示每个待改文件的完整 diff，输入 `y` 或 `yes` 才写入磁盘。
- 记忆体积超过全局 `config.toml` `[memory]` 中的 `warn_lines`（默认 `100`）或 `warn_tokens`（默认 `1500`）时，会在创建会话与 `/reload` 时提醒。

## 自动检查

在受信任的工作区配置 `.praxis/project.toml` 的 `[check]` 后，当某轮对话改动了工作区文件，Praxis 会在回合结束时执行指定命令并将日志保存为产出物：

```toml
[check]
command = ["cargo", "test", "--locked"]
on = "workspace_changed"
repair_rounds = 1
```

`repair_rounds` 为 `0` 时仅报告退出码与日志路径；设为 `1` 时，检查失败会触发模型读取检查日志并执行一轮修复后再次检查。项目配置在每轮开始前重读，修改后无需重启会话。

## 自定义技能

每个技能是一个包含 `SKILL.md` 的目录，文件顶部通过 YAML front matter 声明名称与触发说明。Praxis 按以下顺序发现技能（同名后者覆盖前者）：

1. 全局 `$HOME/.agents/skills/`
2. 全局配置文件同级的 `skills/` 目录
3. 受信任工作区的 `.agents/skills/`

```markdown
---
name: review
description: Review changes for correctness and regressions
---

Inspect the diff and callers, then report concrete defects.
```

若不希望某项技能被模型主动检索和读取，在 front matter 中添加 `disable-model-invocation: true`。

## MCP 服务

Praxis 通过 stdio 传输启动 MCP 服务，配置写在全局 `config.toml` 的 `[mcp.servers.<name>]` 下，服务工作目录为当前工作区根目录。启动 MCP 子进程时，系统会自动移除模型密钥环境变量以及 `execution.env_exclude` 匹配的变量。

```toml
[mcp.servers.files]
command = "bun"
args = ["/absolute/path/to/mcp-files.ts", "/path/to/repo"]
```

MCP 服务在首次被模型调用时按需连接并在会话内复用；修改全局配置中的服务列表后，在会话中执行 `/reload` 即可重新加载配置。
