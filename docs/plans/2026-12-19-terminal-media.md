# 终端图片、阅读位置与协作

已授权实施。沿用 jcode 比较结论和 Praxis 的 ratatui-image、ImageRef、事件历史。工作区已有 55 个文件的改动，包括四级显示、目录、Bridge 登录环境和 Python 通知，不能覆盖或单独提交依赖缺失的片段。保留 inline 文本和 Mermaid Unicode 路径，不引入新协议库。

## 执行和验收

按顺序在仓库根目录运行，C 表示 rtk proxy scripts/cargo-slot-macos.sh。每组核对差异及依赖，可独立提交时按下列边界提交。恢复时从未验证项开始。

|编号和提交范围|行为和契约|验收|
|---|---|---|
|A 平台修复，四项原始失败均通过|config 统一 Git 路径；daemon 在 macOS 通过随 Child 关闭的管道让监护进程发现父进程死亡，保留 exec 和 argv。rpc、turn_smoke 测试分别检查实际写权限和进程存活，不放开沙箱。|C test --lib --test rpc --test turn_smoke -- project_root_follows escalation_runs_outside bridge_child_exits observing_the_leader_exit --test-threads=2，四项通过，强杀后收到 TERM。|
|B 图片，独立目录四项通过|pictures、view、app、driver、commands 共享按哈希的尺寸和展开级别，布局和绘制使用相同几何，按可见交集裁切。终端决定 auto 或显式协议，关闭时只显示标签。按需解码，预览独立于消息详情。工具用显式传入的图片字节复用附件存储，不让宿主按模型提供的路径读文件。|C test --lib -- tui:: --test-threads=2，通过彩色图片滚过视口、缩放、退出、切换协议和标签检查。Python 工具输出图片检查历史引用。|
|C 阅读，独立 108 项及工作区 112 项通过，依赖 B|按内容和布局复用已完成消息，滚动离底时记录可见消息和偏移，窗口或详情变化后恢复。连续滚轮加速、上下回复跳转。选取公式可取源码，模型选择沿用 picker。|同一 TUI 测试入口，用带长回复的会话改变宽度、切换详情、选择和筛选，检查阅读位置、原文和模型。|
|D 协作，三项通过，依赖既有未提交 peerHistory 与进度协议|Python report 复用历史返回结论、验证、阻塞和文件，任务标签源于用户任务，复用进度展示，不另发模型请求。|C test --test agents -- python_inspects_peer --test-threads=2，父会话能读到子任务及报告。|
|E 应急压缩，11 项通过|仅在 agent 的溢出恢复耗尽后本地保留既有摘要、引用和最新任务，不拆工具调用对，不删除历史，限制一次。|C test --test context -- --test-threads=2，强制压缩也溢出时保留任务并恢复，常规压缩不变。|

B 补充验收：预览 c 复制所显示原图的 RGBA 像素，s 在本地当前目录新建 PNG；临时目录读回像素并确认重名不覆盖，系统剪贴板不在自动测试中改写。

最终核查 C fmt --check、C clippy --lib、C check --no-default-features、git diff --check 和上述功能证据。无推送、部署或用户服务重启。

## 验收记录

A–E 已验证。默认 macOS 环境下 lib、agents、chat、context、rpc 和 turn_smoke 合计 382 项通过。一次 worktree 用例的清理阶段读取 daemon status 出现空输出，单跑与整组重跑均通过，未定位偶发原因。补充报告写入断言后重跑 4 项通过。PNG 保存和同名保护实测通过。Python 20 项、飞书 108 项、TypeScript 类型和构建、Rust 格式、Clippy、remote 和两仓库差异检查通过。未实机验证原生图片协议、Windows 剪贴板和飞书客户端。

平台、图片、阅读、压缩、导出、报告写入及标题已按范围本地提交。报告读取、自动通知、飞书任务标题及相关文档依赖先前工作区的 peerHistory、TurnProgress 与通知协议，保留工作区。无推送或部署。
