# ClipShelf

> Windows 本地剪贴板历史管理器。Rust + [CPUI](https://cpui.io/zh-cn/)，纯 CPU 渲染，不依赖 GPU。

![ClipShelf 封面](docs/assets/cover.png)

ClipShelf 常驻系统托盘，自动记录复制过的文本、图片和文件路径。按下 `Ctrl + Shift + V` 呼出，搜索、置顶、收藏、查看全文，双击把内容写回并粘贴到原窗口。历史只保存在本机 SQLite，不联网。

| 项目 | 说明 |
| --- | --- |
| 平台 | Windows 10 / Windows 11 64 位 |
| 界面 | CPUI 0.3，CPU 渲染，无 GPU 依赖 |
| 存储 | 本地 SQLite（WAL），保存位置可迁移 |
| 网络 | 不使用 |
| 状态 | 早期预览 |
| 许可 | MIT |

## 功能

- **自动记录与去重**：监听系统剪贴板通知，相同内容只保留一条，更新最后复制时间与次数。
- **文本、图片与文件**：文本完整保存；复制的图片以 PNG 入库，列表显示缩略图、详情可看大图和尺寸；复制的文件/文件夹单独成一条记录，显示名称，里面有图片时列表直接显示图片缩略图，写回后可在资源管理器粘贴真实文件。普通文件优先使用 Windows 系统图标，文件夹使用单色图标并省略字节数。
- **搜索与筛选**：按字面匹配中文、英文和符号，`全部 / 图片 / 文件 / 收藏 / 置顶` 五个图标从左到右排列，悬停可查看分类和准确条数。每页 50 条按需加载。
- **全文详情**：列表首行显示正文摘要、图片尺寸或文件名，第二行显示类型、大小和时间。可打开右侧抽屉查看完整正文、字符数、行数与相对时间。
- **重新复制与粘贴**：`Enter` 只写回剪贴板；双击记录会恢复原窗口并发送一次 `Ctrl + V`。
- **置顶、收藏与清理**：置顶记录优先展示，置顶和收藏都不参与容量清理；单条删除在列表与详情里完成，清空非置顶记录在设置页完成。
- **托盘与快捷键**：全局快捷键可修改，关闭窗口收进托盘，单实例运行，可选开机启动。
- **窗口固定**：标题栏图钉按钮可把主窗口固定在其他窗口之前，状态写入设置并在重启后保持。
- **主题**：跟随系统、雾银浅色、石墨深色三种外观，切换后立即生效并持久化。
- **存储位置**：可把数据库迁移到其他文件夹，现有记录一并带走，环境变量指定时只读。
- **暂停与隐私**：复制敏感内容前可暂停记录；首次启动提示数据风险，数据库未加密。

| 雾银浅色 | 石墨深色 |
| --- | --- |
| ![浅色历史列表](docs/assets/history-list.png) | ![深色历史列表](docs/assets/history-dark.png) |

> 截图使用示例数据。全部、图片、文件、收藏和置顶共用双行布局，每条记录高 80 像素。当前窗口默认 345 × 640，最小 345 × 440。窄窗口中可用设置页顶部的下拉框切换分类。

## 快速开始

需要 Windows 10 / 11 64 位、稳定版 Rust（edition 2024），以及提供 `rc.exe` 的 Windows SDK（构建时把应用图标写入 exe）。

```powershell
git clone https://github.com/wencun521/ClipShelf.git
cd ClipShelf
cargo run --release
```

日常使用可直接运行 `target\release\clipboard-history.exe`。Release 使用 Windows GUI 子系统，启动时不弹出终端。

| 命令 | 用途 |
| --- | --- |
| `cargo run --release` | 启动桌面应用（推荐） |
| `cargo run` | 开发调试，性能以 Release 为准 |
| `cargo test --locked` | 领域规则、SQLite、配置与粘贴校验 |
| `cargo run -- --console` | 无界面调试模式，输入 `help` 查看命令 |
| `cargo run -- --selftest` | 真实 Win32 剪贴板链路自检（会改写系统剪贴板） |

## 使用

| 操作 | 行为 |
| --- | --- |
| `Ctrl + Shift + V` | 呼出或隐藏历史窗口，可在设置页修改 |
| `↑` / `↓` | 移动选中项 |
| `Enter` | 复制选中记录并隐藏窗口 |
| `Ctrl + Enter` | 打开全文详情 |
| `Esc` | 关闭详情、弹层或隐藏窗口 |
| 双击记录正文 | 写回剪贴板，并向原窗口发送一次 `Ctrl + V`；窗口固定时面板保持显示，方便连续取用 |
| 右键记录 | 粘贴、复制、详情、收藏、置顶、删除；图片和图片文件可用系统默认应用预览，剪贴板图片还可另存为，文件可粘贴为路径、复制路径或打开所在位置 |
| 鼠标悬停记录 | 在记录右上角显示详情、复制、收藏、置顶和删除按钮。移开后全部隐藏，键盘选中仍保留高亮 |
| 标题栏「更多」 | 暂停或恢复记录、设置、最小化、最大化或还原。暂停时也可点击标题栏「已暂停」恢复 |
| 标题栏图钉按钮 | 固定窗口在最前或取消固定，选择重启后保持 |

托盘右键菜单可以打开历史、暂停/恢复记录、进入设置或退出。设置页包含快捷键、容量、存储、启动、外观与关于；清空历史也在「存储」分类中，确认后只删除非置顶记录。

## 数据与隐私

- 数据库默认位于 `%LOCALAPPDATA%\clipboard-history\history.db`，可在设置页「存储」迁移。
- 文本、文件路径和图片（PNG 原图 + 缩略图）都保存在这个数据库里，图片会让数据库体积明显增大，可用容量上限控制记录条数。
- 自定义位置保存在 `%LOCALAPPDATA%\clipboard-history\config.txt`；`CLIPBOARD_HISTORY_DB` 环境变量的优先级更高。
- 所有记录只保存在本机，不上传网络，日志不写入剪贴板正文。
- 预览优先打开原图片文件。截图或原文件不可用时，程序会将已保存的 PNG 写入系统临时目录，正常退出时尝试删除。异常退出或文件被占用时可能残留。
- 数据库未加密。密码、验证码、令牌等敏感文本，以及截图和复制的文件路径，都可能被完整记录，首次启动会提示；复制前可用托盘或标题栏「更多」菜单暂停记录。

## 当前边界

- 只读取一种内容：文件列表优先，其次是图片，最后是文本；复制文件或文件夹时记录路径。若包含图片，还会保存第一张受支持图片的 PNG 和缩略图。单张图片文件显示为「图片文件」，仍归入「文件」筛选。
- 图片以剪贴板提供的 PNG 或 CF_DIB 位图为准，暂不支持 16 位色深、RLE 压缩等少见位图格式；单张图片超过 6400 万像素时跳过记录。
- 双击粘贴要求目标窗口支持 `Ctrl + V`，无法恢复原窗口时不会向其他窗口发送按键；图片粘贴到文本编辑器里不会生效。
- 暂不记录富文本和 HTML，不做云同步，也不加密数据库。

## 技术栈

- Rust 2024 · [CPUI](https://cpui.io/zh-cn/) / cpui-desktop 0.3（CPU 渲染、系统托盘、全局快捷键、单实例）
- rusqlite（bundled SQLite，WAL）· chrono · sha2 · png · windows crate
- 本地副本 [vendor/cpui-desktop](vendor/cpui-desktop)：托盘右键改为应用自绘菜单
- `build.rs` 用 tauri-winres 把品牌图标写入 exe

## 项目文档

| 文档 | 内容 |
| --- | --- |
| [产品需求](docs/requirements.md) | 功能范围、业务规则、非功能需求与验收标准 |
| [技术架构](docs/architecture.md) | 线程、存储、Windows 集成与错误处理 |
| [MVP 计划](docs/mvp-plan.md) | 阶段进度、测试矩阵与实机验证记录 |
| [界面设计](docs/ui-design.md) | 单列面板、详情抽屉、设置页与托盘菜单 |
| [CPUI 开发指南](docs/cpui-development.md) | 组件用法、即时模式约定与回归清单 |
| [Winc 界面调研](docs/winc-ui-notes.md) | 启动、标题栏、主题与面板的取舍 |
| [界面美化与性能方案](docs/ui-performance-plan.md) | 视觉规范、性能预算与对比方法 |
| [品牌规范](docs/brand/brand-guidelines.md) | 应用图标、色彩与字号 |
| [ADR 0001](docs/decisions/0001-technology-stack.md) · [0002](docs/decisions/0002-write-back-and-counting.md) · [0003](docs/decisions/0003-ui-layout-and-detail-sheet.md) | 技术栈、写回计数与界面布局决策 |

## 开发与验证

```powershell
cargo test --locked
cargo run --locked --release
```

当前 `cargo test --locked --offline` 共 52 项通过，覆盖去重、收藏与类型筛选、容量清理、搜索转义、路径解析、文件列表与位图解析、缩略图生成、WIC 图片解码、数据库迁移、粘贴目标校验、主题偏好、窗口固定偏好与存储迁移。手测时建议使用隔离数据库，避免影响日常记录：

```powershell
$env:CLIPBOARD_HISTORY_DB = Join-Path $env:TEMP ("clipboard-ui-" + [guid]::NewGuid() + ".db")
cargo run --locked --release
```

> ClipShelf 目前是早期预览版：Windows 10、高 DPI 和 10,000 条记录的性能仍在验证。已知限制见上方「当前边界」，详细验收记录在 [MVP 计划](docs/mvp-plan.md)。

## 致谢

- [CPUI](https://cpui.io/zh-cn/) 与 [cpui-desktop](https://github.com/DEEIX-AI/cpui)：CPU 渲染的 Rust 原生界面、托盘与快捷键。
- [Winc](https://github.com/DEEIX-AI/Winc)：标题栏、启动与主题的交互参考。
- [rusqlite](https://github.com/rusqlite/rusqlite)、[chrono](https://github.com/chronotope/chrono)、[sha2](https://github.com/RustCrypto/hashes) 与 [tauri-winres](https://github.com/tauri-apps/winres)。

## 许可证

本项目使用 [MIT License](LICENSE)。
