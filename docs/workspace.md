# 工作区与扩展

## 信任管理

工作区信任控制 Praxis 是否读取项目内的 `AGENTS.md`、项目记忆、项目技能、`.praxis/project.toml` 以及项目级 `.praxis/mcp.json`；模型执行的 Shell 命令仍以当前用户权限运行。授权或调整当前目录信任状态：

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

MCP 服务定义在 Pi 兼容的 `mcp.json` 中，顶层字段为 `mcpServers`。Praxis 先读取全局配置目录（默认 `$HOME/.config/praxis/mcp.json`），工作区受信任时再叠加读取 `.praxis/mcp.json`。

### 传输类型与字段

`type` 支持以下三种传输方式：

- `"stdio"`：启动本地子进程服务，支持 `command`、`args`、`env` 与 `cwd`，相对路径的 `cwd` 基于当前工作区解析；未配置 `url` 且省略 `type` 时默认使用此项。
- `"streamable-http"`（别名 `"http"`）：通过 `url` 与可选 `headers` 连接 Streamable HTTP MCP 服务；配置了 `url` 且省略 `type` 时默认使用此项。
- `"sse"`：通过 `url` 与可选 `headers` 连接传统 HTTP SSE MCP 服务。

所有服务均支持 `enabled`（默认为 `true`）与单次请求超时 `timeout`，其中 `timeout` 单位为秒，并与当前执行的剩余截止时间取较小值。`command`、`args`、`url`、`cwd`、`env` 与 `headers` 中的 `$VAR` 或 `${VAR}` 会展开为环境变量值；若项目 `.praxis/mcp.json` 中某服务仅提供 `"enabled": false` 而不含 `command`、`url` 或 `type`，则仅切换全局同名服务的启用状态。

```json
{
  "mcpServers": {
    "files": {
      "type": "stdio",
      "command": "bun",
      "args": ["/absolute/path/to/mcp-files.ts", "/path/to/repo"],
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

### 隔离与重载

启动本地 MCP 子进程时，Praxis 会自动移除模型和 `mcp.json` 中引用到的敏感环境变量，以及全局 `execution.env_exclude` 匹配的变量。MCP 服务在首次被模型列出或调用时按需连接并在会话内复用，连接断线或异常会在后续调用时自动重连；修改 `mcp.json` 或调整工作区信任状态后，在会话中执行 `/reload` 即可重新加载服务配置。
