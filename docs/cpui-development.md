# CPUI 开发指南

适用于本仓库的 Windows 桌面应用。2026-12-13 核对了 [Cargo.lock](../Cargo.lock) 中的 `cpui 0.3.0` 和 `cpui-desktop 0.3.0`。升级后优先核对锁定版本的 API 与示例。本文区分当前实现和后续建议，功能进度以 [MVP 计划](mvp-plan.md) 为准。

`cpui-desktop` 以本地副本 [vendor/cpui-desktop](../vendor/cpui-desktop) 引入：右键托盘图标改为发出 `TrayEvent::ContextMenu`，菜单由应用在独立的小窗口中用 CPUI 绘制；升级依赖时先比对该目录与上游的差异。

## 先定位改动

| 要改什么 | 从哪里读起 | 改完重点检查 |
| --- | --- | --- |
| 窗口、单实例、全局快捷键 | [main.rs](../src/main.rs) 的 `run_gui` | 第二次启动、快捷键冲突、窗口隐藏后呼出 |
| 托盘、暂停、退出、后台消息 | [app.rs](../src/app.rs) 的 `wire_sources`、`update`、`close_requested` | 隐藏后继续记录，明确退出后进程结束 |
| 搜索、列表、键盘、弹层 | [history.rs](../src/ui/history.rs) 的 `history` | 零结果、重排、焦点、按键是否穿透 |
| 数据刷新、详情快照、操作结果 | [app.rs](../src/app.rs) 的 `refresh`、`load_more`、`open_detail`、`perform` | 选中项、总数、错误反馈是否一致 |
| 查询、写回、去重 | [session.rs](../src/session.rs)、[database.rs](../src/infrastructure/database.rs)、[clipboard.rs](../src/infrastructure/windows/clipboard.rs) | 原文保真、外部复制计数、内部写回抑制 |
| 应用图标、品牌资产 | [brand.rs](../src/ui/brand.rs)、[docs/brand](brand/brand-guidelines.md) | 16 / 24 px 是否清晰，托盘缩放后是否发糊 |

有关窗口尺寸、文案和交互设计，见 [界面设计](ui-design.md) 和 [布局决策](decisions/0003-ui-layout-and-detail-sheet.md)。线程和存储结构见 [技术架构](architecture.md)。

## 1. 一帧中哪些代码会重复执行

CPUI 用 CPU 绘制即时模式界面。应用把查询词、筛选、选中项和记录等保存在 `HistoryApp` 中，`App::ui` 根据这些值声明组件。空闲时框架可以停止绘制。**一次输入或布局变化可能让同一帧的 `ui()` 运行两次**，交互结果只在第一遍返回。详见[入门指南第 3 节](https://cpui.io/zh-cn/guides/guide/)。

以清空历史为例（当前入口在设置页「存储」），按钮负责打开确认框。每次绘制都声明确认框，只有用户确认时才发出删除动作。下面摘自现有逻辑，省略样式。

```rust
let confirmed = ui.alert_dialog("clear", "清空历史？")
    .description("将删除所有非置顶记录，置顶记录会保留。此操作无法撤销。")
    .confirm("清空非置顶")
    .cancel("取消")
    .confirmed();
if confirmed {
    ui.close_dialog("clear");
    self.perform(Action::Clear);
}
```

- 组件声明、读取主题和展示缓存可以重复执行。写库、写剪贴板、发起任务应由 `.clicked()`、`.changed()`、`.confirmed()` 或一次性消息触发。
- 可编辑的值不要只改局部副本。设置页习惯把字段复制到局部变量再渲染，`number_input`、`switch` 改的是这个副本；若不回写，下一帧又会从 `self` 复制回旧值，表现为「加减没反应」。容量输入就是在帧末写回 `self.capacity`，落库仍等「保存」。
- 弹层处于打开状态会持续多帧。把 `open_dialog` 放在打开动作中，避免用户刚关闭就又弹出来。首次隐私提示是个例外：它需要一直存在到用户确认为止，所以在声明结果为 `None`（未打开）时补一次 `open_dialog`。
- 当前 GUI 的 `Action::Clear` 调用 `session.clear(false)`，始终保留置顶。若实现 [HIST-009](requirements.md)，应把用户选择传给动作，并让确认文案和实际删除范围一致。

## 2. 搜索、虚拟列表与详情

**分页限制查询量，虚拟列表限制绘制量。** 当前每页取 50 条，`load_more` 追加已加载结果。列表按已加载行数调用 `ui.list(rows.len())`。查询总数 `total` 可能更大，只用于计数和判断能否继续加载。

1. 查询词或筛选变化时，重置选中位置并从第一页刷新。检查空列表后再计算末行索引。
2. 保留 `.row_key(|index| rows[index].id)`。置顶、搜索和新记录都会改变下标。键盘导航使用下标，复制、置顶、删除使用记录 ID。若要刷新后仍选中同一条记录，另存 ID 并在新列表中重新定位，行键不会自动维护应用的 `selected`。
3. 当前行高为 80。左侧为固定 48 × 42 的图标区，首行高度固定，悬停时右上角显示操作按钮，标题按剩余宽度截断，第二行辅助信息的位置不变。改字号、间距或按钮大小时，同时验证窄窗口和高缩放。文件图标按路径惰性读取 Windows Shell 图标并缓存，刷新行快照时不访问系统。键盘移动后通过 `ui.scroll_to_row` 跟随选中行。悬停状态按记录 ID 保存，避免列表重排时在同一索引上误显按钮。`children_with_response` 返回时已声明完行内组件，悬停目标变化后调用 `ui.request_repaint()` 补一帧。
4. 通过 `RowView::from_item` 缓存预览。打开详情时才计算字符数、行数和时间，绘制时借用正文。短计数可用 `format_args!`。避免在绘制循环里反复扫描或克隆全文。
5. 详情用 [sheet](https://cpui.io/zh-cn/components/sheet/)，清空用确认框。弹层打开时，暂停底层列表的方向键、Enter 和 Esc 处理；首次隐私提示同样计入弹层状态，避免 `take_key` 抢走弹层的 Esc。设置页是独立窗口（`Window::named("settings")`），不在历史窗口里切换；用 `ui.open_window` 在帧内创建，不要放进 `update()` 排队，因为 `update` 只在启动、被唤醒和关窗后运行。新增其他设置分类时使用 `sidebar_item` 扩展左侧导航。
6. 右键菜单用 `ui.context_menu`，并在列表层级声明：行内声明会落入虚拟列表的裁剪范围。行闭包里只记录右键命中的记录 ID，帧末按该 ID 读取行快照并重新声明菜单；菜单打开期间同样暂停列表的键盘处理，方向键、Enter 和 Esc 由菜单接管。菜单动作表放在 [item_menu.rs](../src/ui/item_menu.rs)，详情「更多」复用同一函数，避免两份行为漂移。

**待回归的边界**：列表的 Esc 处理已移到非空判断外，搜索无结果时应单独验证。双击触发 `Action::Paste`，普通复制触发 `Action::Copy`，写回失败均保留窗口。双击额外通过 [paste.rs](../src/infrastructure/windows/paste.rs) 检查原窗口、焦点及剪贴板序列号。发送按键成功不代表目标已接收文本。复制次数遵循[写回与计数决策](decisions/0002-write-back-and-counting.md)。

参考[布局指南](https://cpui.io/zh-cn/guides/layout/)、[组件索引](https://cpui.io/zh-cn/components/)和[性能指南](https://cpui.io/zh-cn/guides/performance/)。

## 3. 后台消息与桌面生命周期

标题行使用 `drag_window()`，最大化按钮标记 `maximize_button()`，关闭按钮与系统关闭请求共用 `hide_to_tray()`。Windows 自绘标题栏已使用 `Options::decorations(false)`。CPUI 0.3.0 的 `integrated_title_bar(true)` 仅在 macOS 扩展内容。窗口控制、启动模式和回归要求见 [Winc 界面调研](winc-ui-notes.md)。

当前 GUI 在 `run_gui` 中先获取单实例，再启动存储和监听线程。应用持有单实例、快捷键和托盘对象，`wire_sources` 连接唤醒器，托盘创建后单独绑定。窗口隐藏时仍由 `App::update` 消费消息。关闭主窗口走隐藏路径，托盘退出走 `app.quit()`。详见[桌面集成](https://cpui.io/zh-cn/guides/desktop/)。

新增后台来源时遵循以下顺序。

1. 在工作线程完成耗时操作，先将结果发送到通道，再调用 `Waker::wake()`。通道携带数据，唤醒器通知应用处理数据。
2. 在 `update` 中用 `try_recv` 消费待处理消息。多个事件可以合并一次刷新，避免依赖可见窗口里的 `ui()` 接收消息。
3. 仅在需要定时更新时使用 `request_repaint_after`。例如要让相对时间在窗口静置时变化，还需要在到期后重算缓存。单纯重绘会继续显示旧字符串。

### 后续建议：异步搜索

当前 SQLite 连接归存储线程所有，但 `Session::call` 使用 `reply_rx.recv()` 等待响应。搜索、计数和写入仍可能阻塞界面。可先在 release 构建下用一万条测试记录测量连续输入时的响应。

若改为异步查询，给每轮搜索分配递增序号，结果带回序号、筛选条件和分页偏移。仅接收当前轮次的结果，追加页还要核对偏移与已加载数量。切换筛选、刷新第一页或清空搜索时使旧请求失效。测试时让旧查询最后返回，检查列表、总数和错误提示均未被旧结果覆盖。

## 4. 后续建议：设置与主题

当前默认跟随系统外观，设置页「外观」可切换跟随系统／浅色／深色并持久化。设置页宽度小于 520 时用标题栏 `select` 切换分类，更宽时用左侧 `sidebar_item` 导航。CPUI 的侧边栏条目用 `theme.muted` 画选中和悬停底色；若侧边栏容器也使用 `muted`，选中态会与背景重合，需通过 `ui.with_theme` 给条目主题的 `muted` 混入少量强调色。全局快捷键已支持录制与持久化（`settings.shortcut`，默认 `mod-shift-v`）：录制时先注销旧快捷键，从 `ui.input().shortcuts` 读取组合键，注册成功才保存；取消或离开设置页恢复旧快捷键。主题偏好存于 `settings.appearance`（`system`／`light`／`dark`），启动时用 `Options::appearance` 恢复，切换时调用 `ui.set_appearance` 并写入设置。

「存储」分类展示数据库路径，用 `FileDialog::open_folder` 选择目标文件夹，结果由 `file_dialog_outcome` 在后续帧返回；迁移走 `Session::move_database`，由存储线程执行 `VACUUM INTO`、写 `config.txt` 并热切换连接。清空历史的确认框也在这里声明，避免历史页再保留第二套弹层入口。

| 需求 | CPUI 0.3.0 接入点 | 应用负责的部分 |
| --- | --- | --- |
| 启动时恢复主题 | `Options::appearance` | 启动前读取偏好，缺失或无法识别时用 `Appearance::System` |
| 运行时切换 | `ui.set_appearance(...)` | 映射 `System`、`Light`、`Dark`，保存选择，重启验证 |
| 自定义强调色 | `ui.set_themes(light, dark)` | 同时配置浅色和深色，检查选中行、悬停、图标和错误文字的对比度 |
| 修改全局快捷键 | `Shortcut::parse`、`GlobalShortcuts` | 区分解析失败与系统注册失败。失败时确保旧快捷键仍可用，并保留托盘入口 |
| 选择数据库位置 | `FileDialog::open_folder`、`file_dialog_outcome` | 校验目标是否已有 `history.db`，迁移后保存 `config.txt`，失败时保留原库可用 |

设置表单可用临时值支持取消。预览主题时记住原值，取消时恢复。持久化通过现有存储线程处理，保存失败应明确提示。图标按钮沿用列表的 `aria_label` 和 `tooltip`。参考[主题指南](https://cpui.io/zh-cn/guides/theming/)与[无障碍指南](https://cpui.io/zh-cn/guides/accessibility/)。

## 5. 开发与验证

在仓库根目录运行以下命令，按改动范围选择。

```powershell
cargo test --locked
cargo doc --locked -p cpui -p cpui-desktop --no-deps
cargo run --locked --release
```

本地 API 文档入口为 `target/doc/cpui/index.html` 和 `target/doc/cpui_desktop/index.html`。性能和动画用 release 构建评估。手测删除、清空前先退出已有实例，在独立 PowerShell 窗口运行以下命令，避免第二次启动只激活日常实例。

```powershell
$env:CLIPBOARD_HISTORY_DB = Join-Path $env:TEMP ("clipboard-ui-" + [guid]::NewGuid() + ".db")
cargo run --locked --release
```

测试后从托盘退出。临时数据库会保留在磁盘上，关闭该终端前可用 `$env:CLIPBOARD_HISTORY_DB` 查看位置。**测试实例仍使用系统剪贴板**，只复制测试文本。`cargo run --locked -- --selftest` 会写入真实剪贴板，`--console` 会输出内容预览，避免将含有实际正文的终端输出放进问题报告。

| 验证层次 | 适合覆盖的行为 |
| --- | --- |
| 现有 `cargo test` | 文本规则、去重、搜索转义、分页、类型/收藏/置顶筛选和容量清理 |
| 建议补充的 [cpui-test](https://cpui.io/zh-cn/guides/testing/) | 用 `Harness` 按角色和名称操作控件，断言空结果、取消清空、弹层按键隔离、主题切换。仓库尚未引入该依赖，先将视图测试与真实托盘、全局快捷键初始化分离 |
| Windows 实机 | 中文输入法候选确认、快捷键冲突、托盘菜单、二次启动激活、隐藏后记录、写回失败、退出后监听停止 |

将实测结果写回 [MVP 测试矩阵](mvp-plan.md)，注明构建模式、复现步骤和结果。升级框架时重新验证窗口生命周期、输入法和快捷键。
