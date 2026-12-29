//! 真实 Win32 剪贴板链路自检。
//!
//! 覆盖关键闭环：写剪贴板（文本 / 文件列表 / 图片）→ 收到系统通知 → 读取并识别类型 →
//! 去重写入 → 写回不产生新记录 → 关库重开仍可查询。

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::domain::{ClipboardCapture, HistoryItem, ItemKind};
use crate::event::AppEvent;
use crate::infrastructure::database::{self, Command, Reply};
use crate::infrastructure::image::encode_png;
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

    // 1. 模拟外部应用复制文本：走真实 Win32 剪贴板写入 + 系统通知。
    let sample = "第一行\r\n  第二行\temoji 🙂 末尾空格  ";
    clipboard::write_text(sample)?;
    let (content, seq) = next_clipboard(&event_rx)?;
    eq_str(text_of(&content)?, sample, "读取到的文本与写入不一致")?;
    step("WM_CLIPBOARDUPDATE → 读取 CF_UNICODETEXT，原文（含 CRLF、Tab、Emoji、首尾空格）一致")?;
    check(
        !session.is_internal_write(seq, &content),
        "首次复制不应被当成内部写回",
    )?;

    let (first, is_new) = upserted(&mut session, &content)?;
    check(is_new, "首次复制应新建记录")?;
    eq_str(&first.content, sample, "数据库内容与原文不一致")?;
    step(&format!(
        "#{} 首次写入 SQLite，copy_count = {}",
        first.id, first.copy_count
    ))?;

    // 2. 从历史写回：应被抑制，不新增记录、不增加次数。
    session.write_back(&first)?;
    let (echo, echo_seq) = next_clipboard(&event_rx)?;
    eq_str(text_of(&echo)?, sample, "写回后系统通知里的文本不一致")?;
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
    check(
        second.last_copied_at >= first.last_copied_at,
        "重复复制时间不应早于首次记录",
    )?;
    step("重复复制去重：copy_count = 2，created_at 不变")?;

    // 4. 文件列表：CF_HDROP → 文件记录，写回仍是文件列表。
    let paths = vec![
        std::env::temp_dir()
            .join("clipselftest-报告.docx")
            .display()
            .to_string(),
        std::env::temp_dir()
            .join("clipselftest-文件夹")
            .display()
            .to_string(),
    ];
    clipboard::write_files(&paths)?;
    let (content, seq) = next_clipboard(&event_rx)?;
    check(
        matches!(&content, ClipboardCapture::Files(found) if found == &paths),
        "文件列表读取结果不一致",
    )?;
    check(
        !session.is_internal_write(seq, &content),
        "外部文件复制被误判为内部写回",
    )?;
    let (files, is_new) = upserted(&mut session, &content)?;
    check(is_new, "文件复制应新建记录")?;
    check(files.kind == ItemKind::Files, "记录类型应为文件")?;
    eq_str(
        &files.content,
        &paths.join("\r\n"),
        "文件记录路径内容不一致",
    )?;
    session.write_back(&files)?;
    let (echo, echo_seq) = next_clipboard(&event_rx)?;
    check(
        session.is_internal_write(echo_seq, &echo),
        "文件写回未被识别，可能产生重复记录",
    )?;
    step("复制文件/文件夹 → CF_HDROP → 文件记录，写回后通知被抑制")?;

    // 5. 图片：CF_DIB / PNG → 图片记录，保留原图与缩略图。
    let rgba = [200u8, 30, 30, 255].repeat(4);
    let png = encode_png(&rgba, 2, 2)?;
    clipboard::write_image(&png)?;
    let (content, seq) = next_clipboard(&event_rx)?;
    let read_png = content
        .image_png()
        .ok_or_else(|| "图片复制未被识别为图片".to_string())?;
    check(
        read_png == png.as_slice(),
        "读取到的图片与写入的 PNG 不一致",
    )?;
    check(
        !session.is_internal_write(seq, &content),
        "外部图片复制被误判为内部写回",
    )?;
    let (image, is_new) = upserted(&mut session, &content)?;
    check(is_new, "图片复制应新建记录")?;
    check(image.kind == ItemKind::Image, "记录类型应为图片")?;
    check(
        (image.image_width, image.image_height) == (2, 2),
        "图片尺寸记录不正确",
    )?;
    check(image.thumbnail.is_some(), "图片记录应保存缩略图")?;

    // 写回需要原图，因此重新读取完整记录。
    let full_image = get_item(&session, image.id)?;
    check(
        full_image.image.as_deref() == Some(png.as_slice()),
        "完整记录应带原图 PNG",
    )?;
    session.write_back(&full_image)?;
    let (echo, echo_seq) = next_clipboard(&event_rx)?;
    check(
        session.is_internal_write(echo_seq, &echo),
        "图片写回未被识别，可能产生重复记录",
    )?;
    step("复制图片 → 原图 + 缩略图入库，写回后通知被抑制")?;

    // 6. 关库重开：验证持久化。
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

fn text_of(content: &ClipboardCapture) -> Result<&str, String> {
    match content {
        ClipboardCapture::Text(text) => Ok(text),
        other => Err(format!("期望文本内容，实际是{}", other.label())),
    }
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

fn next_clipboard(rx: &Receiver<AppEvent>) -> Result<(ClipboardCapture, u32), String> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| "等待剪贴板通知超时".to_string())?;
        match rx.recv_timeout(left) {
            Ok(AppEvent::Clipboard { content, seq, .. }) => {
                // 系统在剪贴板被清空时也会发通知；跳过空内容，不消耗写回抑制。
                if content.is_empty() {
                    continue;
                }
                return Ok((content, seq));
            }
            Ok(AppEvent::ClipboardReadFailed(reason)) => {
                return Err(format!("读取剪贴板失败：{reason}"));
            }
            Ok(_) => continue,
            Err(_) => return Err("等待剪贴板通知超时".to_string()),
        }
    }
}

fn upserted(
    session: &mut Session,
    content: &ClipboardCapture,
) -> Result<(HistoryItem, bool), String> {
    match session.upsert(content.clone(), None)? {
        Reply::Upserted { item, is_new, .. } => {
            let full = get_item(session, item.id)?;
            Ok((full, is_new))
        }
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
