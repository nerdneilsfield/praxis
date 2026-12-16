补充：master 已前进到 31b7b87（合入了自主模式 /auto，改动集中在 src/daemon.rs 的 close() 和 src/agent.rs）。你的工作提交完后，在 <wt>/plan 里 git rebase master，冲突两边都保留，再跑相关测试、fmt --check、clippy -D warnings，然后汇报。
