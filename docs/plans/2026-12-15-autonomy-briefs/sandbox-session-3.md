两处要改：
1. 恢复 plan 模式下强制 `approval = Approval::Never`（你在 effective_config 里删掉了这一行）。plan 模式的设计是"只读并禁用越权"（docs/design/python.md、core.md 都这么写），会话级 sandbox 覆盖只影响 build 模式。effective_config 的注释和文档相应写清：plan 模式下 mode 为 read-only、approval 为 never；其余情况 network、writable_roots、approval 取配置。
2. master 已前进（新增文本题提问 0a6b927 等，改了 src/tui/popup.rs、view.rs、tests.rs、context.rs 和若干 docs/plans 文件）。提交后在 <wt>/sbx 里 git rebase master，冲突两边都保留，再跑相关测试、fmt --check、clippy -D warnings，汇报新的 commit hash。不用跑全量测试，合并前由协调者跑。
cargo 一律经 scripts/cargo-slot.sh 在前台运行。
