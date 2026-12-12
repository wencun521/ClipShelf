# ADR 0001：采用 Rust、CPUI 与本地 SQLite

- 状态：已接受
- 日期：2026-12-12
- 适用范围：Windows 文本剪贴板历史管理器首版

## 1. 背景

项目需要一个可长期后台运行的 Windows 桌面应用，核心能力包括：

- 全局剪贴板文本监听。
- SQLite 持久化。
- 历史搜索和重新复制。
- 系统托盘、全局快捷键和单实例。
- 本地离线运行。

用户明确希望使用 Rust，并提供 CPUI 作为候选 UI 框架。

## 2. 决策

采用以下技术组合：

- Rust 作为全部应用代码的主要语言。
- CPUI 作为桌面 UI 框架。
- cpui-desktop 提供托盘、全局快捷键和单实例。
- windows crate 实现全局剪贴板通知和文本读写。
- rusqlite + bundled SQLite 实现本地持久化。
- 标准库线程、channel 和 CPUI Waker 处理后台事件，首版不引入 Tokio。

截至决策日期，crates.io 上 `cpui` 和 `cpui-desktop` 最新版本均为 0.3.0，最低 Rust 版本为 1.89。实施时使用相互匹配的版本并提交 `Cargo.lock`。

## 3. 选择理由

### CPUI

- 符合 Rust 技术栈，不需要 WebView、JavaScript 或 Node.js。
- CPU 渲染、空闲不重绘，适合长期驻留的桌面工具。
- 提供文本输入、虚拟列表、菜单、对话框、主题等首版所需组件。
- 支持中文显示、输入法和复制粘贴。
- 支持后台线程通过 Waker 唤醒应用。
- 官方 cpui-desktop 已覆盖托盘、全局快捷键和单实例，减少集成碎片。

### SQLite

- 嵌入式、本地、离线，无需服务进程。
- 支持事务、唯一约束、索引和版本化迁移。
- 适合去重、条件删除、容量清理和参数化搜索。
- rusqlite 的 bundled 模式降低用户环境依赖。

### 标准库并发

- 首版只有少量专用线程和消息传递需求。
- CPUI 示例和桌面扩展均可与 Waker/channel 配合。
- 暂不需要为简单事件流引入完整异步运行时。

## 4. 备选方案

| 方案 | 优点 | 未采用原因 |
| --- | --- | --- |
| Tauri + React/TypeScript | Web UI 生态成熟，复杂界面开发效率高 | 引入 WebView 和前端工具链，不符合本次纯 Rust、轻量方向 |
| Slint + Rust | Rust 技术体系、较成熟、工具支持较好 | 用户提出 CPUI，且 CPUI 的后台、托盘和快捷键组合更贴合本次验证方向 |
| egui + Rust | 纯 Rust、即时模式、生态较广 | CPUI 的桌面集成和中文能力更符合当前需求；仍可作为阻塞时的替代 UI |
| 直接原生 Win32 UI | 无额外 UI 框架、系统控制完整 | 界面开发成本过高，不利于快速完成 MVP |

## 5. 影响

### 正面影响

- 全部核心和界面代码均可使用 Rust。
- 不需要维护前后端两套语言和数据模型。
- 无浏览器运行时，符合轻量、本地工具定位。
- 核心服务、SQLite 和 Windows 适配器可独立测试。

### 负面影响与风险

- CPUI 仍处于 0.x 快速迭代阶段，API 和系统行为可能变化。
- 框架生态与实际项目积累少于成熟方案。
- CPUI 普通剪贴板能力不等于全局历史监听，仍需编写 Win32 代码。
- 托盘、全局快捷键和单实例需要真实 Windows 环境验证。
- 遇到框架缺陷时，修复或升级成本可能高于成熟 UI 方案。

## 6. 风险控制

- 第一阶段只做系统能力原型，通过后再开发完整 UI。
- 领域服务和数据库不引用 CPUI 类型。
- Windows 剪贴板代码封装在独立适配器。
- 提交 `Cargo.lock`，不盲目升级依赖。
- 升级前阅读 Breaking Changes，并重跑系统验证矩阵。
- 不在 CPUI `ui()` 中执行可重复副作用。
- 如果 CPUI 成为阻塞点，优先替换 UI 层，保留领域、数据库和 Windows 监听实现。

## 7. 参考资料

- CPUI 中文指南：<https://cpui.io/zh-cn/guides/guide/>
- CPUI 设计说明：<https://cpui.io/guides/design>
- CPUI crates.io：<https://crates.io/crates/cpui>
- cpui-desktop crates.io：<https://crates.io/crates/cpui-desktop>
- cpui-desktop 源码与示例：<https://github.com/DEEIX-AI/cpui/tree/main/crates/cpui-desktop>
- 技术架构：[../architecture.md](../architecture.md)
- MVP 验证计划：[../mvp-plan.md](../mvp-plan.md)
