# 剪贴板历史管理器

> 暂定名称，正式产品名尚未确定。

一个 Windows 本地剪贴板历史工具：自动记录复制过的文本（复制文件/文件夹时记录其路径），使用 SQLite 持久化，并支持搜索、重新复制、置顶和删除。应用托盘常驻，通过全局快捷键呼出。

## 当前状态

- 阶段：阶段 1、2 完成，阶段 3 进行中
- 代码：CPUI 桌面原型（单列命令面板 + 详情抽屉 + 独立设置页 + 托盘 + 全局快捷键 + 单实例）
- 已完成：自动记录与去重、文件/文件夹复制记录为路径文本、搜索、置顶筛选、分页加载（每页 50 条）、全文详情抽屉、重新复制、置顶、删除、清空确认（设置页）、暂停、容量清理、数据库位置迁移、关闭到托盘、设置页（快捷键录制、容量上限、存储位置、开机启动、主题偏好、首次隐私提示）
- 未完成：清空时可选保留置顶

## 快速开始

```bash
cargo run --release       # 启动桌面应用（Ctrl+Shift+V 呼出；日常使用推荐）
cargo run                 # 开发调试（CPU 渲染，动画会比 release 慢）
cargo run -- --console    # 无界面调试模式，控制台输入 help
cargo run -- --selftest   # 对真实 Win32 剪贴板链路做一次自检
cargo test                # 领域规则、SQLite、粘贴目标校验与按键序列
```

> CPUI 在 CPU 上渲染，界面动画的流畅度请以 release 构建为准；debug 构建会明显更慢。
>
> 构建时 `build.rs` 会用 `tauri-winres` 把 `docs/brand/assets/app.ico` 写进 exe，需要 Windows SDK 的 `rc.exe`（装 Visual Studio C++ 工具链时自带）。图标规范与导出脚本见[品牌规范](docs/brand/brand-guidelines.md)。

日常使用可直接打开 `target\release\clipboard-history.exe`。Release 使用 Windows GUI 子系统，启动时不会新建终端。Debug 保留控制台。标题栏和品牌栏已合并，双击空白区可最大化或还原，右上角关闭按钮收进托盘。实测范围见[窗口验证记录](docs/mvp-plan.md#window-check)。

数据库默认位于 `%LOCALAPPDATA%\clipboard-history\history.db`，可在设置页「存储」迁移到其他文件夹；配置文件 `%LOCALAPPDATA%\clipboard-history\config.txt` 保存该位置，环境变量 `CLIPBOARD_HISTORY_DB` 优先级更高（自检和测试依赖这一点）。

界面操作：搜索框自动获得焦点，`↑`/`↓` 选择，`Enter` 复制并隐藏窗口，`Ctrl+Enter` 或行内详情按钮打开全文，`Esc` 隐藏；点遮罩或在详情内按 `Esc` 关闭详情。关闭窗口收进托盘；托盘右键菜单由应用自绘，与应用同一套 CPUI 主题并出现在鼠标位置，可打开历史、暂停/恢复记录、设置和退出。标题栏齿轮或托盘「设置…」进入独立设置页（左侧分类、右侧设置区），可录制新的呼出快捷键并保存；录制中按 `Esc` 取消，再按 `Esc` 或「返回」回到历史。设置页另有容量上限（保存后立即按新上限清理）、存储位置（迁移现有记录并立即切换）、清空历史、开机启动开关、主题偏好和关于；首次启动会显示一次隐私提示，确认后不再出现。

**双击粘贴**：先将光标放在目标输入框，按 `Ctrl+Shift+V` 呼出历史，双击记录正文即可向原窗口发送一次 `Ctrl+V`。目标应用需支持该快捷键。无法确认目标时请手动粘贴。按 `Enter` 仍只复制。

## 已确认的首版边界

- 平台：Windows 10 / Windows 11 64 位
- 内容：纯文本；复制文件/文件夹时按路径文本记录，不保存文件内容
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
| [CPUI 开发指南](docs/cpui-development.md) | 界面更新、列表与弹层、桌面事件、设置开发和回归测试 |
| [MVP 计划](docs/mvp-plan.md) | 技术验证、实施阶段、测试清单和待确认事项 |
| [界面设计](docs/ui-design.md) | 单列命令面板的结构、交互、状态和 CPUI 组件映射 |
| [界面美化与性能验证方案](docs/ui-performance-plan.md) | 候选视觉规范、Release 性能预算、基线与回归方法 |
| [Winc 界面调研与推进顺序](docs/winc-ui-notes.md) | Windows 启动、标题栏、主题和历史面板的取舍与验收 |
| [品牌规范](docs/brand/brand-guidelines.md) | 应用图标「叠页」、色彩与字号、托盘与标题栏用法、落地清单 |
| [ADR 0001：技术栈](docs/decisions/0001-technology-stack.md) | 选择 Rust、CPUI 和 SQLite 的原因、备选方案及风险 |
| [ADR 0002：写回与计数](docs/decisions/0002-write-back-and-counting.md) | 写回剪贴板的循环抑制，以及复制次数为何不计内部写回 |
| [ADR 0003：界面布局与详情](docs/decisions/0003-ui-layout-and-detail-sheet.md) | 单列命令面板、详情 sheet 的选择依据与性能约定 |

## 核心原则

1. 本地优先，首版不需要网络。
2. 记录必须持久化，重启后仍可恢复。
3. 保留原始文本，不擅自修改复制内容。
4. 剪贴板监听、业务逻辑和 UI 分层，避免框架绑定核心业务。
5. 明确敏感信息风险，不在日志中记录剪贴板正文。
6. 先验证系统能力，再投入完整界面开发。

## 下一步

按 [MVP 计划](docs/mvp-plan.md) 继续推进阶段 3：

1. 补测标题栏拖动、边角缩放、阴影及跨版本表现。
2. 方案 A 已接入 CPUI 内置图标和下划线筛选，见[离屏对比](docs/mvp-plan.md#panel-a)。继续补测整机性能与交互。
3. 继续补齐清空范围选择（HIST-009）；快捷键、容量、开机启动、隐私提示和主题偏好已可在设置页调整。

具体步骤见 [Winc 界面调研](docs/winc-ui-notes.md)。每次改动先验证，再更新相关文档，最后提交。
