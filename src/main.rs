//! ClipShelf：Windows 本地剪贴板历史管理器。默认启动桌面应用；`--console` 为无界面调试模式，
//! `--selftest` 对真实 Win32 剪贴板链路做一次自检。

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod app;
mod domain;
mod event;
mod infrastructure;
mod selftest;
mod session;
mod ui;

use std::error::Error;
use std::sync::mpsc;
use std::thread;

use cpui::{Options, Shortcut};
use cpui_desktop::{Acquired, GlobalShortcuts, SingleInstance};

use app::{ALWAYS_ON_TOP_SETTING, APP_ID, APPEARANCE_SETTING, DEFAULT_SHORTCUT, HistoryApp, Setup};
use event::AppEvent;
use infrastructure::database::{self, Reply};
use session::{Session, print_item};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.iter().any(|arg| arg == "--selftest") {
        enable_utf8_console();
        std::process::exit(match selftest::run() {
            Ok(()) => 0,
            Err(err) => {
                eprintln!("自检失败：{err}");
                1
            }
        });
    }

    let console = args.iter().any(|arg| arg == "--console");
    let result = if console {
        enable_utf8_console();
        run_console()
    } else {
        run_gui()
    };

    if let Err(err) = result {
        eprintln!("错误：{err}");
        if !console {
            use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW};
            use windows::core::{HSTRING, w};
            let message = HSTRING::from(err.to_string());
            unsafe {
                let _ = MessageBoxW(None, &message, w!("ClipShelf 启动失败"), MB_ICONERROR);
            }
        }
        std::process::exit(1);
    }
}

fn prepare() -> Result<(Session, mpsc::Receiver<AppEvent>, event::EventSender), Box<dyn Error>> {
    let path = database::db_path();
    let conn = database::open(&path)?;

    let (command_tx, command_rx) = mpsc::channel();
    thread::spawn(move || database::run(conn, path, command_rx));

    let (event_tx, event_rx) = mpsc::channel();
    infrastructure::windows::clipboard::spawn(event_tx.clone());

    Ok((Session::new(command_tx), event_rx, event_tx))
}

fn run_gui() -> Result<(), Box<dyn Error>> {
    let instance = match SingleInstance::acquire(APP_ID) {
        Ok(Acquired::Held(instance)) => instance,
        Ok(Acquired::Forwarded) => return Ok(()),
        Err(err) => return Err(format!("单实例检查失败：{err}").into()),
    };

    let (session, events, _) = prepare()?;

    let shortcuts = GlobalShortcuts::new(APP_ID).map_err(|e| format!("全局快捷键不可用：{e}"))?;
    let default_shortcut = Shortcut::parse(DEFAULT_SHORTCUT).expect("合法快捷键");
    let mut shortcut = session
        .setting("shortcut")
        .ok()
        .flatten()
        .and_then(|text| Shortcut::parse(&text))
        .unwrap_or(default_shortcut);
    let mut shortcut_error = shortcuts
        .register(shortcut, "唤出 ClipShelf")
        .err()
        .map(|e| e.to_string());
    // 保存的快捷键被占用时退回默认值，保证仍有全局入口。
    if shortcut_error.is_some() && shortcut != default_shortcut {
        shortcut = default_shortcut;
        shortcut_error = shortcuts
            .register(shortcut, "唤出 ClipShelf")
            .err()
            .map(|e| e.to_string());
    }

    let appearance = app::appearance_from_setting(
        session
            .setting(APPEARANCE_SETTING)
            .ok()
            .flatten()
            .as_deref(),
    );
    let always_on_top = app::always_on_top_from_setting(
        session
            .setting(ALWAYS_ON_TOP_SETTING)
            .ok()
            .flatten()
            .as_deref(),
    );

    let app = HistoryApp::new(Setup {
        session,
        events,
        instance,
        shortcuts,
        shortcut,
        shortcut_error,
        appearance,
        always_on_top,
    });

    let options = Options::new("ClipShelf")
        .decorations(false)
        .appearance(appearance)
        .always_on_top(always_on_top)
        .size(440, 640)
        .min_size(345, 440)
        .centered()
        .icon(ui::brand::icon().clone())
        .app_id(APP_ID);
    if let Err(err) = cpui::run(options, app) {
        return Err(format!("界面启动失败：{err}").into());
    }
    Ok(())
}

fn run_console() -> Result<(), Box<dyn Error>> {
    let (session, event_rx, event_tx) = prepare()?;
    let mut session = session;
    spawn_stdin_reader(event_tx);

    println!("ClipShelf · 控制台模式");
    println!("数据库：{}", database::db_path().display());
    println!("监听已启动。复制文本、图片或文件试试，输入 help 查看命令。\n");

    while let Ok(event) = event_rx.recv() {
        match event {
            AppEvent::Clipboard {
                content,
                seq,
                source_exe,
                ..
            } => {
                if content.is_empty() || session.is_internal_write(seq, &content) {
                    continue;
                }
                match session.upsert(content, source_exe) {
                    Ok(Reply::Upserted {
                        item,
                        is_new,
                        evicted,
                    }) => {
                        print_item(is_new, &item);
                        if evicted > 0 {
                            println!("   ↳ 已自动清理 {evicted} 条最旧的非置顶记录");
                        }
                    }
                    Ok(Reply::Error(err)) => println!("✗ 写入失败：{err}"),
                    Ok(_) => {}
                    Err(err) => return Err(err.into()),
                }
            }
            AppEvent::ClipboardReadFailed(reason) => {
                println!("⚠ 本次复制读取失败：{reason}");
            }
            AppEvent::Input(line) => {
                if session.handle_input(&line)? {
                    break;
                }
            }
            AppEvent::ListenerReady => {}
            AppEvent::ListenerStopped(reason) => {
                eprintln!("监听已停止：{reason}");
                break;
            }
        }
    }

    session.shutdown();
    println!("已退出。");
    Ok(())
}

fn spawn_stdin_reader(sender: event::EventSender) {
    use std::io::BufRead;
    thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut line = String::new();
        loop {
            line.clear();
            match stdin.lock().read_line(&mut line) {
                Ok(0) | Err(_) => {
                    let _ = sender.send(AppEvent::Input("quit".into()));
                    break;
                }
                Ok(_) => {
                    let _ = sender.send(AppEvent::Input(line.trim_end().to_string()));
                }
            }
        }
    });
}

#[cfg(windows)]
fn enable_utf8_console() {
    #[cfg(not(debug_assertions))]
    unsafe {
        use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        // GUI 子系统不会自动继承终端。只在命令行模式尝试连接父控制台。
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
    use windows::Win32::System::Console::{SetConsoleCP, SetConsoleOutputCP};
    unsafe {
        let _ = SetConsoleOutputCP(65001);
        let _ = SetConsoleCP(65001);
    }
}
