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
- **来源应用**：识别成功时，记录左上角显示应用图标，悬停可查看应用名称。重复复制同一内容时，来源随最近一次复制更新。旧记录和来源未知的记录显示内容类型图标。
- **文本、图片与文件**：文本完整保存；复制的图片以 PNG 入库，列表显示缩略图、详情可看大图和尺寸；复制的文件/文件夹单独成一条记录，显示名称，里面有图片时列表直接显示图片缩略图，写回后可在资源管理器粘贴真实文件。文件默认使用 Windows 系统图标，文件夹不显示字节数。
- **搜索与筛选**：按字面匹配中文、英文和符号，`全部 / 图片 / 文件 / 收藏 / 置顶` 五个图标从左到右排列，悬停可查看分类和准确条数。每页 50 条按需加载。
- **列表预览与全文详情**：正文摘要、图片尺寸和文件名随列表宽度自动换行，最多显示三行。预览下方显示类型、大小和复制时间。可打开右侧抽屉查看完整正文、字符数、行数与相对时间。
- **重新复制与粘贴**：`Enter` 只写回剪贴板；双击记录会恢复原窗口并发送一次 `Ctrl + V`。
- **置顶、收藏与清理**：置顶记录优先展示，置顶和收藏都不参与容量清理；单条删除在列表与详情里完成，清空非置顶记录在设置页完成。
- **托盘与快捷键**：全局快捷键可修改，关闭窗口收进托盘，单实例运行，可选开机启动。
- **窗口固定**：标题栏图钉按钮可把主窗口固定在其他窗口之前，状态写入设置并在重启后保持。
- **主题**：跟随系统、浅色、深色三种外观，切换后立即生效并持久化。
- **存储位置**：可把数据库迁移到其他文件夹，现有记录一并带走，环境变量指定时只读。
- **暂停与隐私**：复制敏感内容前可暂停记录；首次启动提示数据风险，数据库未加密。

| 历史列表 | 全文详情 |
| --- | --- |
| ![历史列表](docs/assets/history-list.png) | ![全文详情](docs/assets/history-detail.png) |

> 截图使用示例数据。每条记录高 80 像素，预览会随窗口宽度自动换行，最多显示三行。主窗口默认 440 × 640，最小 345 × 440。设置入口会打开独立的 640 × 520 设置窗口。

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
| 鼠标悬停记录 | 在预览下方显示详情、复制、收藏、置顶和删除按钮，移开后恢复复制时间。置顶和收藏的记录始终显示状态图标 |
| 鼠标悬停来源图标 | 查看来源应用名称 |
| 标题栏图钉按钮 | 固定窗口在最前或取消固定，选择重启后保持 |

托盘右键菜单可以打开历史、暂停/恢复记录、进入设置或退出。设置是一个独立窗口：左侧为快捷键、容量、存储、启动、外观与关于六个分类，右侧为对应设置项；清空历史也在「存储」分类中，确认后只删除非置顶记录。

## 数据与隐私

- 数据库默认位于 `%LOCALAPPDATA%\clipboard-history\history.db`，可在设置页「存储」迁移。
- 文本、文件路径和图片（PNG 原图 + 缩略图）都保存在这个数据库里，图片会让数据库体积明显增大，可用容量上限控制记录条数。
- 识别到的来源应用可执行文件路径保存在本机数据库中。
- 自定义位置保存在 `%LOCALAPPDATA%\clipboard-history\config.txt`；`CLIPBOARD_HISTORY_DB` 环境变量的优先级更高。
- 所有记录只保存在本机，不上传网络，日志不写入剪贴板正文。
- 预览优先打开原图片文件。截图或原文件不可用时，程序会将已保存的 PNG 写入系统临时目录，正常退出时尝试删除。异常退出或文件被占用时可能残留。
- 数据库未加密。密码、验证码、令牌等敏感文本，以及截图和复制的文件路径，都可能被完整记录，首次启动会提示；复制前可用托盘或标题栏按钮暂停记录。

## 当前边界

- 只读取一种内容：文件列表优先，其次是图片，最后是文本；复制文件或文件夹时记录路径。若包含图片，还会保存第一张受支持图片的 PNG 和缩略图。单张图片文件显示为「图片文件」，仍归入「文件」筛选。
- 来源优先取 Windows 剪贴板所有者的进程。系统未提供所有者时参考通知到达时的前台应用，因此后台程序写入的内容可能归到当时的前台应用。
- 图片以剪贴板提供的 PNG 或 CF_DIB 位图为准，暂不支持 16 位色深、RLE 压缩等少见位图格式；单张图片超过 6400 万像素时跳过记录。
- 双击粘贴要求目标窗口支持 `Ctrl + V`，无法恢复原窗口时不会向其他窗口发送按键；图片粘贴到文本编辑器里不会生效。
- 暂不记录富文本和 HTML，不做云同步，也不加密数据库。

## 技术栈

- Rust 2024 · [CPUI](https://cpui.io/zh-cn/) / cpui-desktop 0.3（CPU 渲染、系统托盘、全局快捷键、单实例）
- rusqlite（bundled SQLite，WAL）· chrono · sha2 · png · windows crate
- 本地副本 [vendor/cpui-desktop](vendor/cpui-desktop)：托盘右键改为应用自绘菜单
- `build.rs` 用 tauri-winres 把品牌图标写入 exe

## 开发与验证

```powershell
cargo test --locked
cargo run --locked --release
```

当前 `cargo test --locked --offline` 共 54 项通过，覆盖去重、收藏与类型筛选、容量清理、搜索转义、路径解析、文件列表与位图解析、缩略图生成、WIC 图片解码、数据库迁移、来源应用记录、粘贴目标校验、主题偏好、窗口固定偏好与存储迁移。手测时建议使用隔离数据库，避免影响日常记录：

```powershell
$env:CLIPBOARD_HISTORY_DB = Join-Path $env:TEMP ("clipboard-ui-" + [guid]::NewGuid() + ".db")
cargo run --locked --release
```

验证来源时，可从资源管理器复制文件，再从记事本复制一段足够长的文字。确认两条记录显示各自的应用图标，悬停可查看名称，并拖动窗口检查文字是否随宽度重新换行。

> ClipShelf 目前是早期预览版：Windows 10、高 DPI 和 10,000 条记录的性能仍在验证。已知限制见上方「当前边界」。

## 自动测试与发布

- 分支推送和拉取请求会在 GitHub Actions 的 Windows 环境运行 `cargo test --locked`。也可以在 Actions 页手动运行 **Windows CI**。
- 推送 `v主版本.次版本.修订号` 形式的 Git 标签后，**Windows Release** 会先运行测试，再编译 Windows x64 版并将 `clipboard-history.exe` 上传到 GitHub Releases。

发版时，在包含本次发布内容的提交上创建并推送版本标签。将下面的 `v0.2.0` 替换为要发布的版本。

```powershell
git tag -a v0.2.0 -m "ClipShelf v0.2.0"
git push origin v0.2.0
```

## 致谢

- [CPUI](https://cpui.io/zh-cn/) 与 [cpui-desktop](https://github.com/DEEIX-AI/cpui)：CPU 渲染的 Rust 原生界面、托盘与快捷键。
- [Winc](https://github.com/DEEIX-AI/Winc)：标题栏、启动与主题的交互参考。
- [rusqlite](https://github.com/rusqlite/rusqlite)、[chrono](https://github.com/chronotope/chrono)、[sha2](https://github.com/RustCrypto/hashes) 与 [tauri-winres](https://github.com/tauri-apps/winres)。

## 许可证

本项目使用 [MIT License](LICENSE)。
