# 项目开发约束

- 通用能力优先复用已有实现、标准库或成熟的第三方库。已有合适方案时不要重复实现，也不要增加只转发调用的封装。
- 选库时比较正确性、维护状态、性能和依赖成本。只有现成方案存在明确缺口时才手写，并将自定义代码限制在缺口范围内。
- 使用稳定版 Rust。依赖由 Cargo 管理，只启用实际需要的功能，提交 Cargo.lock。
- 正式发布前不考虑向后兼容。直接调整设计，同步更新调用方、测试和文档，不为旧接口保留兼容层。
- 用实际运行结果验证行为。性能结论要有测量依据，明确区分已验证结果和推断。

## 参考项目

设计和实现前，按相关性对照多个项目的源码，比较它们解决的问题、适用条件和取舍。采用适合 Praxis 的做法，避免照搬上游架构。

- [jcode](https://github.com/1jehuang/jcode)
- [Prime Agent](https://github.com/PrimeIntellect-ai/prime-agent)
- [FreeHand](https://github.com/microsoft/FreeHand)
- [OpenCode](https://github.com/anomalyco/opencode)
