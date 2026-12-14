# 从 Winc 学习桌面界面设计

2026-12-13 · 阶段 3 调研与实施建议。当前界面见[界面设计](ui-design.md)，实测进度见 [MVP 测试矩阵](mvp-plan.md)。第 1 步已接入，部分实机行为待复核，见[窗口验证记录](mvp-plan.md#window-check)。面板已采用方案 A，见[离屏验证](mvp-plan.md#panel-a)。主题偏好在设置页「外观」提供跟随系统／浅色／深色，见[主题偏好记录](mvp-plan.md#theme-preference)。

优先解决双击启动多出终端、窗口标题重复两个问题。两者可以独立交付。保留 [ADR 0003](decisions/0003-ui-layout-and-detail-sheet.md) 的单列面板和右侧详情，沿用 CPUI 组件、列表虚拟化和行快照。

## Winc 的做法与取舍

依据 [Winc 快照 3d6fe88](https://github.com/DEEIX-AI/Winc/tree/3d6fe88c88985f2973d300d753baf71bca4e84aa)。它的[应用依赖](https://github.com/DEEIX-AI/Winc/blob/3d6fe88c88985f2973d300d753baf71bca4e84aa/crates/winc-app/Cargo.toml)包含 winit、cpui-render 和 cpui-icons。我们使用更高层的 cpui 与 cpui-desktop 0.3.0。参考交互和分层，自行实现，无需为界面美化更换渲染层。

| 关注点 | Winc 的实现 | 剪贴板项目的选择 |
| --- | --- | --- |
| 启动 | [GUI 子系统](https://github.com/DEEIX-AI/Winc/blob/3d6fe88c88985f2973d300d753baf71bca4e84aa/crates/winc/src/main.rs)与[连接父控制台](https://github.com/DEEIX-AI/Winc/blob/3d6fe88c88985f2973d300d753baf71bca4e84aa/crates/winc-app/src/windows.rs#L165-L171)分开处理 | 正常启动不弹终端，调试模式保留输入、输出及退出码 |
| 标题栏 | [切换系统装饰](https://github.com/DEEIX-AI/Winc/blob/3d6fe88c88985f2973d300d753baf71bca4e84aa/crates/winc-app/src/app/lifecycle/title_bar.rs)，自绘窗口按钮，区分拖动区和操作区 | 将品牌栏与窗口按钮合为一行，空白区可拖动，关闭仍隐藏到托盘 |
| 窗口边缘 | [按 Windows 版本处理阴影与圆角](https://github.com/DEEIX-AI/Winc/blob/3d6fe88c88985f2973d300d753baf71bca4e84aa/crates/winc-app/src/windows/corners.rs) | 优先使用 CPUI 自带行为，避免重复设置 DWM 属性 |
| 主题 | [Palette 与 ViewFonts](https://github.com/DEEIX-AI/Winc/blob/3d6fe88c88985f2973d300d753baf71bca4e84aa/crates/winc-app/src/theme.rs)统一颜色、字号和行高，区分悬停、选中和失焦 | 从系统浅深色主题取值，集中定义正文、辅助文字、焦点、危险操作和行状态。暂缓外部主题导入 |
| 快速打开 | [搜索结果绘制](https://github.com/DEEIX-AI/Winc/blob/3d6fe88c88985f2973d300d753baf71bca4e84aa/crates/winc-app/src/view/overlays.rs#L90-L115)区分选中与悬停，[快捷键提示](https://github.com/DEEIX-AI/Winc/blob/3d6fe88c88985f2973d300d753baf71bca4e84aa/crates/winc-app/src/view/overlays.rs#L630-L638)按文字宽度右对齐 | 方向键选中始终可辨，鼠标移过其他行时保留选中提示。行内按钮预留固定宽度，避免正文跳动 |

## 阶段 3 推进顺序

### 1. 分开验证启动与窗口行为

**1a · 启动。** 从 [main.rs](../src/main.rs) 入手，先验证 Release 使用 Windows GUI 子系统。保留 Debug 调试便利。按需连接父控制台，确认没有终端时启动错误仍有可见反馈。不要仅凭构建成功判断完成。

- 从资源管理器双击 exe，无额外终端。再次启动只激活已有实例。
- 在已有终端分别核对 `--console` 的中文输入、输出和退出，以及 `--selftest` 的输出和退出码。自检会写真实剪贴板，使用测试文本和隔离数据库。

**1b · 标题栏。** 先用 CPUI 做最小原型。锁定版本的 [Options 文档](https://docs.rs/cpui/0.3.0/cpui/struct.Options.html#method.decorations)说明，`integrated_title_bar(true)` 只在 macOS 扩展内容。Windows 优先试 `decorations(false)`，保留可缩放、不透明窗口。框架声明支持系统阴影和 Windows 11 圆角，实际表现待测。

- 在品牌栏空白区使用 `Container::drag_window`。最小化用 `Ui::minimize_window`，最大化与还原用 `window_maximized` 和 `set_window_maximized`。关闭复用 [HistoryApp](../src/app.rs) 的隐藏逻辑，仅托盘退出结束进程。
- 验证拖动、双击空白区、四边四角缩放、最大化还原、贴靠和高缩放。暂停、清空及窗口按钮不可误触拖动。分开记录 Windows 10 与 11 的阴影、边线和圆角表现。
- 回归快捷键、托盘、单实例和双击粘贴（T13–T15、T21）。若窗口无法可靠找回或焦点恢复异常，保留系统标题栏继续其他工作。仅对可复现的框架缺口考虑 Windows 适配。

### 2. 统一视觉规则

改动前先按[界面美化与性能验证方案](ui-performance-plan.md)采集 Release 基线。第 2、3 步共用该方案的候选样式与回归流程。

建议在 `src/ui/theme.rs` 集中维护字号、行高、留白、圆角和颜色用途。先沿用系统外观，后续再持久化偏好。用同一组测试数据对比浅色和深色下的普通、悬停、选中、失焦、暂停和错误状态。焦点边框应清晰，暂停与错误要有文字提示。

### 3. 调整历史面板

在 [history.rs](../src/ui/history.rs) 先整理品牌栏与搜索框，再调整筛选、列表、详情和底栏。顶部显示监听状态，底部留给操作反馈和键盘提示。保留搜索自动聚焦、稳定行键、每页 50 条和按需显示操作按钮。

以 600 × 640 和最小 345 × 440 验证中文、长文本、空结果 Esc、加载更多、键盘跟随及弹层按键隔离。Enter 只复制，双击正文才尝试粘贴。T21 需要检查目标文字、光标位置和复制次数。动画与滚动使用 Release 评估。

### 4. 接入设置与首版缺口

先通过现有存储线程实现设置读写，再接入面板和托盘入口。优先验证快捷键冲突后旧键仍可用、容量调整保护置顶、重启恢复设置。随后接入开机启动、首次隐私提示和系统／浅色／深色偏好。暂停状态仍不跨重启。清空入口已移至设置页「存储」，仍需按 HIST-009 补齐清空范围选择并复测 T11。

## 每次交付

1. **先验证。** 运行 `cargo test --locked --offline`，按改动执行相关实机用例。隔离数据库的方法见 [CPUI 开发指南](cpui-development.md#5-开发与验证)。
2. **再更新文档。** 在 MVP 计划记录构建模式、系统环境、步骤、结果及未测项。同步受影响的 README、需求、架构和界面设计。改变已接受的技术决策时补充 ADR。
3. **最后提交。** 核对差异与暂存范围，执行 `git diff --cached --check`，只提交本次相关代码与文档。
