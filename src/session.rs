//! 控制台会话：把用户命令翻译成存储线程命令，并维护写回抑制状态。

use std::error::Error;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};

use chrono::Datelike;

use crate::domain::service::{
    FILES_DOMAIN, IMAGE_DOMAIN, bytes_hash, content_hash, files_content,
};
use crate::domain::{ClipboardCapture, HistoryItem, ItemKind};
use crate::infrastructure::database::{
    Command, ImagePayload, NewItem, PreparedRestore, Reply, Scope, Stats,
};
use crate::infrastructure::image;

/// 应用自己写回剪贴板后，记录预期的序列号和内容哈希，用于抑制内部通知。
#[derive(Debug)]
struct Suppression {
    hash: String,
    seq: u32,
}

pub struct Session {
    commands: Sender<Command>,
    suppression: Option<Suppression>,
}

impl Session {
    pub fn new(commands: Sender<Command>) -> Self {
        Self {
            commands,
            suppression: None,
        }
    }

    pub fn call(&self, build: impl FnOnce(Sender<Reply>) -> Command) -> Result<Reply, String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.commands
            .send(build(reply_tx))
            .map_err(|_| "存储线程已停止".to_string())?;
        reply_rx.recv().map_err(|_| "存储线程无响应".to_string())
    }

    /// 把一次剪贴板内容写入历史。图片先转成原图 + 缩略图两份 PNG；
    /// 复制文件时如果里面有图片，也会读取一张作为列表预览。
    pub fn upsert(
        &self,
        capture: &ClipboardCapture,
        source_exe: Option<String>,
    ) -> Result<Reply, String> {
        let item = match capture {
            ClipboardCapture::Text(text) => NewItem::Text(text.clone()),
            ClipboardCapture::Files(paths) => {
                let preview = paths
                    .iter()
                    .map(Path::new)
                    .find(|path| image::looks_like_image(path))
                    .and_then(|path| image::prepare_file(path).ok())
                    .map(|prepared| ImagePayload {
                        png: prepared.png,
                        thumbnail: prepared.thumbnail,
                        width: prepared.width,
                        height: prepared.height,
                    });
                NewItem::Files {
                    paths: paths.clone(),
                    preview,
                    byte_size: total_file_size(paths),
                }
            }
            ClipboardCapture::Image(png) => {
                let prepared = image::prepare(png.clone())?;
                NewItem::Image(ImagePayload {
                    png: prepared.png,
                    thumbnail: prepared.thumbnail,
                    width: prepared.width,
                    height: prepared.height,
                })
            }
        };
        self.call(|reply| Command::Upsert {
            item,
            source_exe,
            reply,
        })
    }

    pub fn get(&self, id: i64) -> Result<Option<HistoryItem>, String> {
        match self.call(|reply| Command::Get { id, reply })? {
            Reply::Item(item) => Ok(item),
            Reply::Error(err) => Err(err),
            _ => Err("意外的存储回复".into()),
        }
    }

    pub fn list(
        &self,
        offset: u32,
        limit: u32,
        scope: Scope,
    ) -> Result<(Vec<HistoryItem>, i64), String> {
        match self.call(|reply| Command::List {
            offset,
            limit,
            scope,
            reply,
        })? {
            Reply::Items { items, total } => Ok((items, total)),
            Reply::Error(err) => Err(err),
            _ => Err("意外的存储回复".into()),
        }
    }

    pub fn search(
        &self,
        query: &str,
        offset: u32,
        limit: u32,
        scope: Scope,
    ) -> Result<(Vec<HistoryItem>, i64), String> {
        match self.call(|reply| Command::Search {
            query: query.to_string(),
            offset,
            limit,
            scope,
            reply,
        })? {
            Reply::Items { items, total } => Ok((items, total)),
            Reply::Error(err) => Err(err),
            _ => Err("意外的存储回复".into()),
        }
    }

    /// 各类记录的条数，用于筛选标签上的计数。
    pub fn counts(&self) -> Result<Stats, String> {
        match self.call(|reply| Command::Counts { reply })? {
            Reply::Counts(stats) => Ok(stats),
            Reply::Error(err) => Err(err),
            _ => Err("意外的存储回复".into()),
        }
    }

    pub fn set_pinned(&self, id: i64, pinned: bool) -> Result<usize, String> {
        match self.call(|reply| Command::SetPinned { id, pinned, reply })? {
            Reply::Done { affected } => Ok(affected),
            Reply::Error(err) => Err(err),
            _ => Err("意外的存储回复".into()),
        }
    }

    pub fn set_favorite(&self, id: i64, favorite: bool) -> Result<usize, String> {
        match self.call(|reply| Command::SetFavorite {
            id,
            favorite,
            reply,
        })? {
            Reply::Done { affected } => Ok(affected),
            Reply::Error(err) => Err(err),
            _ => Err("意外的存储回复".into()),
        }
    }

    pub fn delete(&self, id: i64) -> Result<usize, String> {
        match self.call(|reply| Command::Delete { id, reply })? {
            Reply::Done { affected } => Ok(affected),
            Reply::Error(err) => Err(err),
            _ => Err("意外的存储回复".into()),
        }
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>, String> {
        match self.call(|reply| Command::Setting {
            key: key.to_string(),
            reply,
        })? {
            Reply::Setting(value) => Ok(value),
            Reply::Error(err) => Err(err),
            _ => Err("意外的存储回复".into()),
        }
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), String> {
        match self.call(|reply| Command::SetSetting {
            key: key.to_string(),
            value: value.to_string(),
            reply,
        })? {
            Reply::Done { .. } => Ok(()),
            Reply::Error(err) => Err(err),
            _ => Err("意外的存储回复".into()),
        }
    }

    pub fn excluded_apps(&self) -> Result<Vec<String>, String> {
        match self.call(|reply| Command::ExcludedApps { reply })? {
            Reply::ExcludedApps(apps) => Ok(apps),
            Reply::Error(err) => Err(err),
            _ => Err("意外的存储回复".into()),
        }
    }

    pub fn set_app_excluded(&self, path: String, excluded: bool) -> Result<Vec<String>, String> {
        match self.call(|reply| Command::SetAppExcluded { path, excluded, reply })? {
            Reply::ExcludedApps(apps) => Ok(apps),
            Reply::Error(err) => Err(err),
            _ => Err("意外的存储回复".into()),
        }
    }

    pub fn export_backup(&self, target: PathBuf) -> Result<(), String> {
        match self.call(|reply| Command::ExportBackup { target, reply })? {
            Reply::Done { .. } => Ok(()),
            Reply::Error(err) => Err(err),
            _ => Err("意外的存储回复".into()),
        }
    }

    pub fn prepare_restore(&self, source: PathBuf) -> Result<PreparedRestore, String> {
        match self.call(|reply| Command::PrepareRestore { source, reply })? {
            Reply::RestoreReady(backup) => Ok(backup),
            Reply::Error(err) => Err(err),
            _ => Err("意外的存储回复".into()),
        }
    }

    pub fn restore_backup(&self, backup: PreparedRestore) -> Result<PathBuf, String> {
        match self.call(|reply| Command::RestoreBackup { backup, reply })? {
            Reply::Restored { previous_backup } => Ok(previous_backup),
            Reply::Error(err) => Err(err),
            _ => Err("意外的存储回复".into()),
        }
    }

    /// 把现有记录迁移到新位置并立即切换到新数据库。
    pub fn move_database(&self, target: &Path) -> Result<(), String> {
        match self.call(|reply| Command::MoveDatabase {
            target: target.to_path_buf(),
            reply,
        })? {
            Reply::Done { .. } => Ok(()),
            Reply::Error(err) => Err(err),
            _ => Err("意外的存储回复".into()),
        }
    }

    pub fn clear(&self, include_pinned: bool) -> Result<usize, String> {
        match self.call(|reply| Command::Clear {
            include_pinned,
            reply,
        })? {
            Reply::Done { affected } => Ok(affected),
            Reply::Error(err) => Err(err),
            _ => Err("意外的存储回复".into()),
        }
    }

    /// 按当前容量上限清理最旧的非置顶记录，返回删掉的条数。
    pub fn trim(&self) -> Result<usize, String> {
        match self.call(|reply| Command::Trim { reply })? {
            Reply::Done { affected } => Ok(affected),
            Reply::Error(err) => Err(err),
            _ => Err("意外的存储回复".into()),
        }
    }

    pub fn trim_expired(&self) -> Result<usize, String> {
        match self.call(|reply| Command::TrimExpired { reply })? {
            Reply::Done { affected } => Ok(affected),
            Reply::Error(err) => Err(err),
            _ => Err("意外的存储回复".into()),
        }
    }

    pub fn set_retention(&self, days: i64) -> Result<usize, String> {
        match self.call(|reply| Command::SetRetention { days, reply })? {
            Reply::Done { affected } => Ok(affected),
            Reply::Error(err) => Err(err),
            _ => Err("意外的存储回复".into()),
        }
    }

    /// 按记录类型写回剪贴板，并登记抑制信息：序列号 + 内容哈希，双重兜底。
    pub fn write_back(&mut self, item: &HistoryItem) -> Result<u32, String> {
        let (sequence, signature) = match item.kind {
            ItemKind::Text => (
                crate::infrastructure::windows::clipboard::write_text(&item.content)?,
                content_hash(&item.content),
            ),
            ItemKind::Files => {
                let paths: Vec<String> = item.file_paths().iter().map(|p| p.to_string()).collect();
                let content = files_content(&paths);
                (
                    crate::infrastructure::windows::clipboard::write_files(&paths)?,
                    bytes_hash(FILES_DOMAIN, content.as_bytes()),
                )
            }
            ItemKind::Image => {
                let png = item.image.as_deref().ok_or("图片数据缺失，请重新复制")?;
                (
                    crate::infrastructure::windows::clipboard::write_image(png)?,
                    bytes_hash(IMAGE_DOMAIN, png),
                )
            }
        };
        self.suppression = Some(Suppression {
            hash: signature,
            seq: sequence,
        });
        Ok(sequence)
    }

    /// 把任意文本（例如文件路径）写回剪贴板，并登记同样的抑制信息。
    pub fn write_text_back(&mut self, text: &str) -> Result<u32, String> {
        let sequence = crate::infrastructure::windows::clipboard::write_text(text)?;
        self.suppression = Some(Suppression {
            hash: content_hash(text),
            seq: sequence,
        });
        Ok(sequence)
    }

    /// 判定这次系统通知是否由本应用写回触发；匹配后清空预期，避免误吞后续外部复制。
    pub fn is_internal_write(&mut self, seq: u32, capture: &ClipboardCapture) -> bool {
        let Some(expected) = self.suppression.take() else {
            return false;
        };
        expected.seq == seq || expected.hash == capture.signature()
    }

    pub fn shutdown(&self) {
        let _ = self.commands.send(Command::Shutdown);
    }

    /// 返回 `true` 表示退出。
    pub fn handle_input(&mut self, line: &str) -> Result<bool, Box<dyn Error>> {
        let mut parts = line.split_whitespace();
        let Some(command) = parts.next() else {
            return Ok(false);
        };
        let rest: Vec<&str> = parts.collect();

        match command {
            "help" | "?" | "帮助" => print_help(),
            "quit" | "exit" | "q" | "退出" => return Ok(true),
            "list" | "ls" => {
                let limit = parse_limit(rest.first().copied()).unwrap_or(50);
                match self.list(0, limit, Scope::All) {
                    Ok((items, total)) => {
                        print_items(&items);
                        println!("（共 {total} 条）");
                    }
                    Err(err) => println!("✗ {err}"),
                }
            }
            "search" | "find" => {
                let query = rest.join(" ");
                if query.is_empty() {
                    println!("用法：search <关键词>");
                } else {
                    match self.search(&query, 0, 50, Scope::All) {
                        Ok((items, total)) => {
                            print_items(&items);
                            println!("（匹配 {total} 条）");
                        }
                        Err(err) => println!("✗ {err}"),
                    }
                }
            }
            "copy" | "cp" => match parse_id(rest.first().copied()) {
                Some(id) => match self.call(|reply| Command::Get { id, reply })? {
                    Reply::Item(Some(item)) => {
                        self.write_back(&item)?;
                        println!("#{} 已写回剪贴板，内容不变，不新增记录。", item.id);
                    }
                    Reply::Item(None) => println!("✗ 没有 #{id}"),
                    Reply::Error(err) => println!("✗ {err}"),
                    _ => {}
                },
                None => println!("用法：copy <id>"),
            },
            "pin" | "unpin" => {
                let pinned = command == "pin";
                match parse_id(rest.first().copied()) {
                    Some(id) => match self.call(|reply| Command::SetPinned { id, pinned, reply })? {
                        Reply::Done { affected: 0 } => println!("✗ 没有 #{id}"),
                        Reply::Done { .. } => {
                            println!("#{id} 已{}", if pinned { "置顶" } else { "取消置顶" })
                        }
                        Reply::Error(err) => println!("✗ {err}"),
                        _ => {}
                    },
                    None => println!("用法：{command} <id>"),
                }
            }
            "del" | "delete" => match parse_id(rest.first().copied()) {
                Some(id) => match self.call(|reply| Command::Delete { id, reply })? {
                    Reply::Done { affected: 0 } => println!("✗ 没有 #{id}"),
                    Reply::Done { .. } => println!("#{id} 已删除"),
                    Reply::Error(err) => println!("✗ {err}"),
                    _ => {}
                },
                None => println!("用法：del <id>"),
            },
            "clear" => {
                let include_pinned = rest.contains(&"--include-pinned");
                let answer = {
                    print!(
                        "确认清空{}？输入 yes 继续：",
                        if include_pinned {
                            "全部记录（含置顶）"
                        } else {
                            "非置顶记录"
                        }
                    );
                    let _ = io::stdout().flush();
                    read_stdin_line().unwrap_or_default()
                };
                if answer.trim() != "yes" {
                    println!("已取消。");
                } else {
                    match self.call(|reply| Command::Clear {
                        include_pinned,
                        reply,
                    })? {
                        Reply::Done { affected } => println!("已清空 {affected} 条记录"),
                        Reply::Error(err) => println!("✗ {err}"),
                        _ => {}
                    }
                }
            }
            "count" => match self.call(|reply| Command::Count { reply })? {
                Reply::Count(n) => println!("当前共 {n} 条记录"),
                Reply::Error(err) => println!("✗ {err}"),
                _ => {}
            },
            other => println!("未知命令：{other}（输入 help 查看可用命令）"),
        }
        Ok(false)
    }
}

fn read_stdin_line() -> Option<String> {
    let mut line = String::new();
    io::stdin().read_line(&mut line).ok()?;
    Some(line.trim_end().to_string())
}

fn parse_id(raw: Option<&str>) -> Option<i64> {
    raw?.trim_start_matches('#').parse().ok()
}

/// 文件记录的总字节数；目录本身按 0 计，不递归统计内容。
fn total_file_size(paths: &[String]) -> u64 {
    paths
        .iter()
        .filter_map(|path| std::fs::metadata(path).ok())
        .filter(|metadata| metadata.is_file())
        .map(|metadata| metadata.len())
        .sum()
}

fn parse_limit(raw: Option<&str>) -> Option<u32> {
    raw?.parse().ok()
}

pub fn print_items(items: &[HistoryItem]) {
    if items.is_empty() {
        println!("（没有记录）");
        return;
    }
    println!(
        "{:<6}{:<4}{:<6}{:<14} {}",
        "ID", "置顶", "次数", "最后复制", "预览"
    );
    for item in items {
        println!(
            "#{:<5}{:<4}{:<6}{:<14} {}",
            item.id,
            if item.is_pinned { "📌" } else { "" },
            format!("{}×", item.copy_count),
            fmt_time(item.last_copied_at),
            item.preview(60)
        );
    }
}

pub fn print_item(is_new: bool, item: &HistoryItem) {
    println!(
        "[{} #{}] {}× {}  {}",
        if is_new { "新增" } else { "更新" },
        item.id,
        item.copy_count,
        fmt_time(item.last_copied_at),
        item.preview(60)
    );
}

pub fn fmt_time(timestamp: i64) -> String {
    chrono::DateTime::from_timestamp(timestamp, 0)
        .map(|utc| {
            utc.with_timezone(&chrono::Local)
                .format("%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| "-".to_string())
}

/// 列表里的相对时间：刚刚、N 分钟前、今天 14:32、昨天 18:04、12月10日。
pub fn fmt_relative_time(timestamp: i64) -> String {
    let Some(utc) = chrono::DateTime::from_timestamp(timestamp, 0) else {
        return "-".to_string();
    };
    let local = utc.with_timezone(&chrono::Local);
    let now = chrono::Local::now();
    let seconds = (now.timestamp() - local.timestamp()).max(0);
    if seconds < 60 {
        return "刚刚".to_string();
    }
    if seconds < 3_600 {
        return format!("{} 分钟前", seconds / 60);
    }
    if seconds < 6 * 3_600 {
        return format!("{} 小时前", seconds / 3_600);
    }
    let today = now.date_naive();
    let day = local.date_naive();
    if day == today {
        format!("今天 {}", local.format("%H:%M"))
    } else if day == today - chrono::Duration::days(1) {
        format!("昨天 {}", local.format("%H:%M"))
    } else if day.year() == today.year() {
        format!("{}月{}日", day.month(), day.day())
    } else {
        format!("{}年{}月{}日", day.year(), day.month(), day.day())
    }
}

/// 列表右上角的绝对时间：今天 14:32、昨天 18:04、12-10 09:20、2025-12-10。
pub fn fmt_absolute_time(timestamp: i64) -> String {
    let Some(utc) = chrono::DateTime::from_timestamp(timestamp, 0) else {
        return "-".to_string();
    };
    let local = utc.with_timezone(&chrono::Local);
    let today = chrono::Local::now().date_naive();
    let day = local.date_naive();
    if day == today {
        local.format("%H:%M").to_string()
    } else if day == today - chrono::Duration::days(1) {
        format!("昨天 {}", local.format("%H:%M"))
    } else if day.year() == today.year() {
        local.format("%m-%d %H:%M").to_string()
    } else {
        local.format("%Y-%m-%d").to_string()
    }
}

fn print_help() {
    println!(
        "命令：
  list [n]                最近 n 条（默认 50）
  search <关键词>          按字面匹配搜索
  copy <id>               把完整原文写回剪贴板
  pin <id> / unpin <id>   置顶 / 取消置顶
  del <id>                删除单条
  clear [--include-pinned] 清空历史（需输入 yes 确认）
  count                   记录总数
  quit                    退出"
    );
}
