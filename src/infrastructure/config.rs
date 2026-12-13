//! 数据库之外的启动配置：目前只保存自定义数据库路径。
//!
//! 数据库位置必须在打开数据库之前确定，所以不能存在数据库自己的设置表里。

use std::path::{Path, PathBuf};

const DATABASE_KEY: &str = "database";

/// 应用默认所在目录：`%LOCALAPPDATA%\clipboard-history`，缺失时退回当前目录。
pub fn base_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(base).join("clipboard-history")
}

fn config_path() -> PathBuf {
    base_dir().join("config.txt")
}

/// 读取用户选择的数据库路径；文件不存在或没有该键时为 `None`。
pub fn database_path() -> Option<PathBuf> {
    let text = std::fs::read_to_string(config_path()).ok()?;
    parse_database(&text)
}

/// 写入数据库路径；其余内容暂不保留，配置目前只有这一项。
pub fn set_database_path(path: &Path) -> Result<(), String> {
    let dir = base_dir();
    std::fs::create_dir_all(&dir).map_err(|err| format!("无法创建配置目录：{err}"))?;
    let text = format!("{DATABASE_KEY}={}\n", path.display());
    std::fs::write(config_path(), text).map_err(|err| format!("无法写入配置：{err}"))
}

fn parse_database(text: &str) -> Option<PathBuf> {
    text.lines().find_map(|line| {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let value = line.strip_prefix(DATABASE_KEY)?.strip_prefix('=')?;
        (!value.is_empty()).then(|| PathBuf::from(value))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_database_key() {
        assert_eq!(
            parse_database("database=C:\\data\\history.db\r\n"),
            Some(PathBuf::from("C:\\data\\history.db"))
        );
        assert_eq!(parse_database("database=\n"), None);
        assert_eq!(parse_database("other=1\n"), None);
    }
}
