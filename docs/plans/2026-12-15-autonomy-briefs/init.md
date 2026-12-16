# 默认配置创建与 `praxis init`

先读仓库根目录 `AGENTS.md` 并照做（包括 Gotchas：cargo 经 `scripts/cargo-slot.sh`、`-j2`、`--test-threads=2`；新 worktree 先 build 出二进制）。工作目录：`git worktree add -b feat/init /tmp/praxis-wt/init master`，只在那里改，不 merge、不 push。额外规则：不要全局搜索文件系统或家目录；有成熟库就用库（TOML 用已依赖的 `toml`，CLI 用已依赖的 `clap`）；不做防御性分支；`git add` 只加具体路径。

## 用户要求（2026-12-15）

1. **第一次启动自动创建全局配置**。全局配置目录是 `config.toml` 所在目录：默认 `~/.config/praxis/`，`--config` / `PRAXIS_CONFIG` 指定时用它的目录（解析逻辑见 `src/config.rs` 的 `resolve` / `resolved_config_path`，以及本次新增的 `global_config_path`）。现在目录只在写 `auth.json`、`models.json` 时顺带建出，`config.toml` 从不生成。
2. **`praxis init --global`**：做与第 1 条相同的全局创建，逐个打印路径和"已创建"/"已存在，未改动"。
3. **`praxis init`**（不带参数）：初始化当前仓库（项目根按 `project_root` 的规则，git worktree 归主检出）：`.praxis/project.toml` 和根目录 `AGENTS.md`。同样逐个打印。
4. **已存在的文件一律不覆盖**，用户特别强调。用"不存在才创建"的原子方式写（例如 `OpenOptions::create_new`），不要先检查再写。目录已存在不算错误。

## 生成的内容

- 全局：
  - `config.toml`：写**当前默认值**（用户选择生效值而不是全注释）。但只有"显式写出默认值与不写行为完全相同"的键才写成生效值，例如 `[execution].shell`、`result_bytes`、`env_exclude`，`[sandbox]` 四项，`[tui].fullscreen`，`[agents]` 三项，`[decisions.*].on_timeout`。逐项看 `src/config.rs` 的加载逻辑确认。
    - 下面这些必须写成注释：没有默认值、或"不设置"本身有含义的键。全部 `[model]` 键都属于这一类：写 `name` / `base_url` 会关掉"按登录账户自动选模型"；写 `context_window = 128000` 会把所有模型固定成 128K，这正是用户刚报的问题。另外还有 `timeout_ms`、`[goal].check`、`[decisions.*].timeout`、`[workspaces]`、`[[remote]]`、`[[bridge]]`、`[[hooks]]`，每项附一行中文说明和示例。
    - 内容以 `docs/configuration.md` 的"全局 `config.toml`"表为准。
  - `AGENTS.md`：只有一行标题和一行说明"写给所有项目的全局指令"，不要长篇骨架，它每轮都进上下文。
  - `skills/` 空目录。
- 项目：
  - `.praxis/project.toml`：`[memory].dir` 写当前默认值（查代码里的默认，确认显式写出与不写等价）；`[[hooks]]` 写成注释示例。
  - 根目录 `AGENTS.md`：同样只有标题和一行说明（项目说明、命令、约定写在这里）。
- 模板放在源码里（`include_str!` 一个 `src/` 下的模板文件，或常量），生成后必须能被当前加载逻辑无错加载：加一个测试，用模板内容加载配置，断言与没有文件时的有效配置相同（至少比较几个关键字段，包括默认模型选择与 `context_window` 不变）。

## 自动创建的时机

- 只在本机：用 `--remote` 时不在本机创建（远端 daemon 自己处理）。
- 放在 TUI、`exec`、`chat` 等入口加载配置之前的一个地方调用一次，不要散落多处。创建失败（例如只读家目录）只打印一行警告，不阻止启动。
- 测试里大量用临时 HOME 启动，确认自动创建不会让现有测试失败（例如断言目录里没有 `models.json`/`auth.json` 的测试仍然成立）。

## 文档

`docs/configuration.md`（文件位置一节说明首次启动创建、不覆盖）、`docs/cli-and-tui.md` 和 `docs/design/cli.md` 的命令表加 `praxis init [--global]`。

## 验证和汇报

- 用临时 HOME 和临时 git 仓库实际运行：首次运行 `praxis models` 后全局文件出现；`praxis init --global` 第二次运行全部显示"已存在"；`praxis init` 在仓库里创建两个文件；先手写一个 `AGENTS.md` 再 `praxis init`，内容不变。
- `fmt --check`、`clippy -j2 --all-targets -- -D warnings`、相关测试套件；全量测试留给主代理。
- 汇报每个提交、实测输出、哪些键写成生效值、哪些写成注释及原因、没验证的部分。
