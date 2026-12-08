//! 轻量文件日志：`%APPDATA%\DropLite\logs\dropit-yyyy-MM-dd.log`，保留最近 14 天。
//!
//! 写日志失败绝不向上抛：日志只是辅助，不能影响拖放处理。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use crate::{clock, store};

/// 日志保留天数。
const RETENTION_DAYS: u64 = 14;

/// 日志目录，不存在时创建。
pub fn log_dir() -> PathBuf {
    let dir = store::data_dir().join("logs");
    let _ = fs::create_dir_all(&dir);
    dir
}

/// 今天的日志文件。
pub fn current_file() -> PathBuf {
    log_dir().join(format!("dropit-{}.log", clock::now().date()))
}

/// 记一条普通信息。
pub fn info(message: impl AsRef<str>) {
    write("INFO", message.as_ref());
}

/// 记一条错误。
pub fn error(message: impl AsRef<str>) {
    write("ERROR", message.as_ref());
}

/// 记一条带错误详情的错误。
pub fn error_with(message: &str, error: &dyn std::fmt::Display) {
    write("ERROR", &format!("{message}: {error}"));
}

/// 按 `yyyy-MM-dd HH:mm:ss [LEVEL] 内容` 追加一行。
pub fn write(level: &str, message: &str) {
    static LOCK: Mutex<()> = Mutex::new(());
    static CLEANED: AtomicBool = AtomicBool::new(false);

    let guard = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if !CLEANED.swap(true, Ordering::Relaxed) {
        cleanup_old_logs();
    }

    let line = format!("{} [{}] {}\n", clock::now().stamp(), level, message);
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(current_file())
    {
        let _ = file.write_all(line.as_bytes());
    }

    drop(guard);
}

/// 删掉超过 14 天没写过的日志文件，每次启动只做一次。
fn cleanup_old_logs() {
    let Ok(entries) = fs::read_dir(log_dir()) else {
        return;
    };
    let now = SystemTime::now();
    let retention = Duration::from_secs(RETENTION_DAYS * 24 * 60 * 60);

    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !(name.starts_with("dropit-") && name.ends_with(".log")) {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) else {
            continue;
        };
        let expired = now
            .duration_since(modified)
            .map(|age| age > retention)
            .unwrap_or(false);
        if expired {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_file_name_follows_the_day() {
        let file = current_file();
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("dropit-"), "{name}");
        assert!(name.ends_with(".log"), "{name}");
        assert_eq!(name.len(), "dropit-2026-09-27.log".len());
    }

    #[test]
    fn writing_never_panics() {
        info("测试：普通信息");
        error("测试：错误信息");
        error_with("测试：带详情", &"详情");
    }
}
