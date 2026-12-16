你在交叉审阅里报告的 sandbox 问题，下面几条被采纳了，请你来修。工作目录：<wt>/fix-sandbox（分支 fix-sandbox，基于最新 master）。

1. 你的第 1 条：src/worktree.rs 的 git 封装统一加 `-c core.hooksPath=/dev/null -c core.fsmonitor=false`，与 src/inspect.rs 一致。
2. 你的第 2 条：每次执行的 input、log、status 不再放在 sandbox 可写的 /tmp/prx-* 下，改放到 sandbox 不可写的状态目录下（例如 <state_dir>/exec/<id>），普通执行和越权执行都一样，堵住替换越权代码和跨会话注入。执行目录里如果还有必须让解释器写的东西，只把那一项留在可写位置。
3. 你的第 3 条：git common dir 只在 `git rev-parse --absolute-git-dir` 位于 `<common>/worktrees/<name>` 之下（登记过的链接 worktree）时才加为可写根。
4. 你的第 5 条：web.fetch 读正文时设上限（用 bytes_stream 截断，上限取 `[execution].result_bytes` 的固定倍数，自己定一个合理倍数并在文档写明），超出时置 truncated；Content-Type 不是文本类（text/*、HTML、JSON、XML 等）时直接返回 invalid，不做有损解码。
5. 你的第 6 条：ProcessStart 用会话的 sandbox 策略，而不是越权用的 unconfined。
6. 你在"没有验证的点"里提到的：在默认 workspace-write sandbox 下，对一个依赖已缓存的小 Rust 项目执行 `praxis sandbox -- cargo build --offline` 和 `cargo test --offline`，看能不能跑。只做验证并汇报结果和原因，不要自行扩大可写根。

你的第 4 条（Landlock ABI）不采纳：Ruleset::default() 是 best-effort 兼容级别，旧内核会丢掉不支持的权限位，不会 EINVAL。第 7 条（writable_roots 不存在时报错）不采纳，属于防御性校验。

规则：
- 只在分配给你的 worktree 里改文件、跑命令，不要修改主检出 主检出。
- cargo 一律通过 `scripts/cargo-slot.sh` 在前台调用（参数同 cargo，例如 `scripts/cargo-slot.sh test -j2 --test rpc -- --test-threads=2`），不要放后台后结束回合。
- 每个 bug 先复现（写一个失败的测试或实际运行看到错误），再修，再确认失败消失。复现不出来的就别修，在汇报里说明。
- 不做全局搜索（不要 find /、find ~、对家目录 grep -r），不读 ~/.config/praxis、shell 历史和密钥。
- 能用成熟开源库就不手写；不写防御性代码，不过度工程化，只做下面列出的修复，不顺手重构。
- 只写必要的测试；文档描述了被修改的行为时同步更新中文文档。
- git add 写具体路径；每条修复单独提交，commit 末尾加 Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>；不 push。
- 全部提交完、跑过相关测试和 `scripts/cargo-slot.sh fmt --check`、`scripts/cargo-slot.sh clippy -j2 --all-targets -- -D warnings` 后再结束回合。
完成后用中文汇报：每条修了什么、怎么复现和验证的、实际结果、没修或没验证的原因、commit hash。
