//! 阶段 1 技术原型：系统复制 → 监听 → 读文本 → SQLite 去重 → 重启可查 → 写回不循环。
//!
//! 运行 `clipboard-history.exe --selftest` 可对真实 Win32 剪贴板链路做一次自检。

mod domain;
mod event;
mod infrastructure;
mod selftest;
mod session;

use std::error::Error;
use std::io::{self, BufRead};
use std::sync::mpsc;
use std::thread;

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

    if let Err(err) = run() {
        eprintln!("错误：{err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    enable_utf8_console();

    let path = database::db_path();
    let conn = database::open(&path)?;

    let (command_tx, command_rx) = mpsc::channel();
    let storage = thread::spawn(move || database::run(conn, command_rx));

    let (event_tx, event_rx) = mpsc::channel();
    infrastructure::windows::clipboard::spawn(event_tx.clone());
    spawn_stdin_reader(event_tx);

    println!("剪贴板历史管理器 · 技术原型（阶段 1）");
    println!("数据库：{}", path.display());
    println!("监听已启动。复制任意文本试试，输入 help 查看命令。\n");

    let mut session = Session::new(command_tx);

    while let Ok(event) = event_rx.recv() {
        match event {
            AppEvent::Clipboard { text, seq } => {
                if session.is_internal_write(seq, &text) || text.is_empty() {
                    continue;
                }
                match session.upsert(&text) {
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

    let _ = session.shutdown();
    let _ = storage.join();
    println!("已退出。");
    Ok(())
}

fn spawn_stdin_reader(sender: event::EventSender) {
    thread::spawn(move || {
        let stdin = io::stdin();
        let mut line = String::new();
        loop {
            line.clear();
            match stdin.lock().read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    let _ = sender.send(AppEvent::Input(line.trim_end().to_string()));
                }
                Err(_) => break,
            }
        }
    });
}

#[cfg(windows)]
fn enable_utf8_console() {
    use windows::Win32::System::Console::{SetConsoleCP, SetConsoleOutputCP};
    unsafe {
        let _ = SetConsoleOutputCP(65001);
        let _ = SetConsoleCP(65001);
    }
}
