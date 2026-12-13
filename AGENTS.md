# 项目开发约束

- 方向大致成立就直接做，遇到实际问题再调整。不要把不确定性当作停工或反复询问的理由。
- 禁止防御性编程和过度工程。只解决当前问题，去掉重复校验、猜测性分支、兜底和多余抽象。
- 优先复用现有代码、标准库和成熟的高性能第三方库。不要重新实现通用功能。
- 使用稳定版 Rust，依赖由 Cargo 管理，提交 Cargo.lock。正式发布前不做向后兼容，改动接口时同步更新调用方。
- 验证主要行为和真实故障。不要做局部消融或为覆盖率堆测试。

## 参考项目

设计和实现前，按相关性对照多个项目的源码，比较它们解决的问题、适用条件和取舍。采用适合 Praxis 的做法，避免照搬上游架构。

- [jcode](https://github.com/1jehuang/jcode)
- [Prime Agent](https://github.com/PrimeIntellect-ai/prime-agent)
- [FreeHand](https://github.com/microsoft/FreeHand)
- [OpenCode](https://github.com/anomalyco/opencode)
