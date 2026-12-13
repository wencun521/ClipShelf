//! 真实 Win32 剪贴板链路自检。
//!
//! 覆盖阶段 1 的关键闭环：写剪贴板 → 收到系统通知 → 原文读取 → 去重写入 →
//! 写回不产生新记录 → 关库重开仍可查询。

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::domain::HistoryItem;
use crate::event::AppEvent;
use crate::infrastructure::database::{self, Command, Reply};
use crate::infrastructure::windows::clipboard;
use crate::session::Session;

const TIMEOUT: Duration = Duration::from_secs(5);

pub fn run() -> Result<(), String> {
    let path = temp_db_path();
    let result = run_with(&path);
    let _ = std::fs::remove_file(&path);
    for suffix in ["-wal", "-shm"] {
        let mut side = path.clone().into_os_string();
        side.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(side));
    }
    result
}

fn temp_db_path() -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "clipboard-history-selftest-{}-{stamp}.db",
        std::process::id()
    ))
}

fn run_with(path: &PathBuf) -> Result<(), String> {
    println!("== ClipShelf 剪贴板技术自检 ==");
    println!("临时数据库：{}", path.display());

    let conn = database::open(path).map_err(|e| e.to_string())?;
    let (command_tx, command_rx) = channel();
    let db_path = path.clone();
    let storage = thread::spawn(move || database::run(conn, db_path, command_rx));
    let mut session = Session::new(command_tx);

    let (event_tx, event_rx) = channel();
    clipboard::spawn(event_tx);

    wait_for_listener(&event_rx)?;
    step("监听窗口已注册，AddClipboardFormatListener 成功")?;

    // 1. 模拟外部应用复制：走真实 Win32 剪贴板写入 + 系统通知。
    let sample = "第一行\r\n  第二行\temoji 🙂 末尾空格  ";
    clipboard::write_text(sample)?;
    let (text, seq) = next_clipboard(&event_rx)?;
    eq_str(&text, sample, "读取到的文本与写入不一致")?;
    step("WM_CLIPBOARDUPDATE → 读取 CF_UNICODETEXT，原文（含 CRLF、Tab、Emoji、首尾空格）一致")?;
    check(
        !session.is_internal_write(seq, &text),
        "首次复制不应被当成内部写回",
    )?;

    let (first, is_new) = upserted(&mut session, &text)?;
    check(is_new, "首次复制应新建记录")?;
    eq_str(&first.content, sample, "数据库内容与原文不一致")?;
    step(&format!(
        "#{} 首次写入 SQLite，copy_count = {}",
        first.id, first.copy_count
    ))?;

    // 2. 从历史写回：应被抑制，不新增记录、不增加次数。
    session.write_back(&first.content)?;
    let (echo, echo_seq) = next_clipboard(&event_rx)?;
    eq_str(&echo, sample, "写回后系统通知里的文本不一致")?;
    check(
        session.is_internal_write(echo_seq, &echo),
        "内部写回未被识别，可能产生重复记录",
    )?;
    step("写回剪贴板 → 内部通知被序列号/哈希抑制")?;

    let after_write_back = get_item(&session, first.id)?;
    eq_i64(after_write_back.copy_count, 1, "写回不应增加复制次数")?;
    let count = record_count(&session)?;
    eq_i64(count, 1, "写回后记录数应保持 1")?;
    step("写回后记录数仍为 1，复制次数不变（无监听死循环）")?;

    // 3. 外部再次复制同样内容：应更新而不是新增。
    clipboard::write_text(sample)?;
    let (again, again_seq) = next_clipboard(&event_rx)?;
    check(
        !session.is_internal_write(again_seq, &again),
        "第二次外部复制被误判为内部写回",
    )?;
    let (second, is_new) = upserted(&mut session, &again)?;
    check(!is_new, "重复内容不应新增记录")?;
    eq_i64(second.copy_count, 2, "重复复制应累加次数")?;
    eq_i64(second.created_at, first.created_at, "首次记录时间不应变化")?;
    step("重复复制去重：copy_count = 2，created_at 不变")?;

    // 4. 关库重开：验证持久化。
    session.shutdown();
    storage.join().map_err(|_| "存储线程异常退出".to_string())?;

    let reopened = database::open(path).map_err(|e| e.to_string())?;
    let restored = database::load(&reopened, first.id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "重开数据库后记录丢失".to_string())?;
    eq_str(&restored.content, sample, "重开数据库后内容不一致")?;
    eq_i64(restored.copy_count, 2, "重开数据库后次数丢失")?;
    step("关闭并重开数据库：记录、内容和次数均恢复")?;

    println!("== 自检全部通过 ==");
    Ok(())
}

fn wait_for_listener(rx: &Receiver<AppEvent>) -> Result<(), String> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| "等待监听线程就绪超时".to_string())?;
        match rx.recv_timeout(left) {
            Ok(AppEvent::ListenerReady) => return Ok(()),
            Ok(AppEvent::ListenerStopped(reason)) => return Err(format!("监听启动失败：{reason}")),
            Ok(_) => continue,
            Err(_) => return Err("等待监听线程就绪超时".to_string()),
        }
    }
}

fn next_clipboard(rx: &Receiver<AppEvent>) -> Result<(String, u32), String> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| "等待剪贴板通知超时".to_string())?;
        match rx.recv_timeout(left) {
            Ok(AppEvent::Clipboard { text, seq }) => return Ok((text, seq)),
            Ok(AppEvent::ClipboardReadFailed(reason)) => {
                return Err(format!("读取剪贴板失败：{reason}"));
            }
            Ok(_) => continue,
            Err(_) => return Err("等待剪贴板通知超时".to_string()),
        }
    }
}

fn upserted(session: &mut Session, text: &str) -> Result<(HistoryItem, bool), String> {
    match session.upsert(text)? {
        Reply::Upserted { item, is_new, .. } => Ok((item, is_new)),
        Reply::Error(err) => Err(err),
        _ => Err("意外的存储回复".into()),
    }
}

fn get_item(session: &Session, id: i64) -> Result<HistoryItem, String> {
    match session.call(|reply| Command::Get { id, reply })? {
        Reply::Item(Some(item)) => Ok(item),
        Reply::Item(None) => Err(format!("没有 #{id}")),
        Reply::Error(err) => Err(err),
        _ => Err("意外的存储回复".into()),
    }
}

fn record_count(session: &Session) -> Result<i64, String> {
    match session.call(|reply| Command::Count { reply })? {
        Reply::Count(n) => Ok(n),
        Reply::Error(err) => Err(err),
        _ => Err("意外的存储回复".into()),
    }
}

fn check(condition: bool, message: &str) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message.to_string())
    }
}

fn eq_str(actual: &str, expected: &str, message: &str) -> Result<(), String> {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("{message}：期望 {expected:?}，实际 {actual:?}"))
    }
}

fn eq_i64(actual: i64, expected: i64, message: &str) -> Result<(), String> {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("{message}：期望 {expected}，实际 {actual}"))
    }
}

fn step(message: &str) -> Result<(), String> {
    println!("  ✓ {message}");
    Ok(())
}
