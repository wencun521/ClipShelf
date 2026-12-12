# 剪贴板历史管理器

> 暂定名称，正式产品名尚未确定。

一个 Windows 本地剪贴板历史工具：自动记录复制过的文本，使用 SQLite 持久化，并支持搜索、重新复制、置顶和删除。应用托盘常驻，通过全局快捷键呼出。

## 当前状态

- 阶段：阶段 1 技术验证进行中
- 代码：控制台原型（无 CPUI 界面），已覆盖剪贴板监听与 SQLite 闭环
- 已验证：系统复制通知 → 读取原文 → 去重写入 → 关闭重开恢复 → 写回剪贴板不产生重复记录，可用 `cargo run -- --selftest` 复跑
- 未验证：CPUI 窗口、托盘、全局快捷键、单实例、开机启动、CPUI Waker 唤醒

## 快速开始

```bash
cargo run                 # 启动监听，控制台输入 help 查看命令
cargo run -- --selftest   # 对真实 Win32 剪贴板链路做一次自检
cargo test                # 领域规则与 SQLite 集成测试
```

数据库默认位于 `%LOCALAPPDATA%\clipboard-history\history.db`，可用环境变量 `CLIPBOARD_HISTORY_DB` 覆盖（自检和测试依赖这一点）。

## 已确认的首版边界

- 平台：Windows 10 / Windows 11 64 位
- 内容：纯文本
- 存储：仅本地 SQLite，无账号、无云服务
- 交互：托盘常驻 + 全局快捷键
- 技术：Rust + CPUI + cpui-desktop + rusqlite
- 默认快捷键：`Ctrl + Shift + V`
- 默认容量：1,000 条去重后的记录，置顶记录不参与自动清理

## 文档索引

| 文档 | 内容 |
| --- | --- |
| [产品需求](docs/requirements.md) | 产品目标、功能范围、业务规则、非功能需求和验收标准 |
| [技术架构](docs/architecture.md) | 技术栈、模块边界、事件流、数据库设计和 Windows 集成方案 |
| [MVP 计划](docs/mvp-plan.md) | 技术验证、实施阶段、测试清单和待确认事项 |
| [ADR 0001：技术栈](docs/decisions/0001-technology-stack.md) | 选择 Rust、CPUI 和 SQLite 的原因、备选方案及风险 |

## 核心原则

1. 本地优先，首版不需要网络。
2. 记录必须持久化，重启后仍可恢复。
3. 保留原始文本，不擅自修改复制内容。
4. 剪贴板监听、业务逻辑和 UI 分层，避免框架绑定核心业务。
5. 明确敏感信息风险，不在日志中记录剪贴板正文。
6. 先验证系统能力，再投入完整界面开发。

## 下一步

按照 [MVP 计划](docs/mvp-plan.md) 执行第一阶段技术验证：跑通“系统复制通知 → 文本读取 → SQLite 写入 → 重启恢复 → 历史记录重新复制”的最小闭环。
