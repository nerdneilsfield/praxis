补充：sandbox（T2）已经合进 master，现在 master 是 c6adb3e。当前工作提交完以后：
1. 在 <wt>/auto 里把 feat/auto 变基到 master（git rebase master），冲突两边都保留。
2. 补上之前留出位置的那条检查：sandbox 模式为 off 时拒绝开启自主模式，并说明原因。读 sandbox 的配置字段即可，不加新配置项。
3. 跑相关测试、fmt --check、clippy -D warnings，提交，然后用中文汇报 commit hash 和实际结果。
cargo 仍然只通过 scripts/cargo-slot.sh 在前台运行。
