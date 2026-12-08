//! 配置读写：`%APPDATA%\DropLite\config.json`，写临时文件再原子替换。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::model::Config;

/// 配置目录，不存在时创建。
pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("DropLite");
    let _ = fs::create_dir_all(&dir);
    dir
}

/// `config.json` 的完整路径。
pub fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

/// 配置文件是否已经存在（用来判断首次运行）。
pub fn exists() -> bool {
    config_path().is_file()
}

/// 读取配置；文件不存在或内容损坏时返回默认配置，绝不因此启动失败。
pub fn load() -> Config {
    load_from(&config_path())
}

/// 原子写入配置。
pub fn save(config: &Config) -> io::Result<()> {
    save_to(&config_path(), config)
}

/// 从指定路径读取配置。
pub fn load_from(path: &Path) -> Config {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => Config::default(),
    }
}

/// 写入指定路径：先写 `config.json.tmp`，再改名覆盖，避免半截文件。
pub fn save_to(path: &Path, config: &Config) -> io::Result<()> {
    let text = serde_json::to_string_pretty(config).map_err(io::Error::other)?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let temp = path.with_extension("json.tmp");
    fs::write(&temp, text.as_bytes())?;
    fs::rename(&temp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Action, Rule};

    fn scratch_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("droplite-test-{label}-{}", crate::model::new_id()));
        fs::create_dir_all(&dir).expect("应当能建临时目录");
        dir
    }

    #[test]
    fn saves_and_loads_a_config() {
        let dir = scratch_dir("round-trip");
        let path = dir.join("config.json");

        let mut config = Config::default();
        config.icon_size = 96;
        config.profiles.push(crate::model::Profile {
            name: "工作".into(),
            destinations: vec![Rule {
                name: "截图".into(),
                action: Action::Copy,
                pattern: "*.png".into(),
                target_path: r"%USERPROFILE%\Pictures\截图".into(),
                ..Rule::default()
            }],
            ..crate::model::Profile::default()
        });

        save_to(&path, &config).expect("应当能写入");
        assert!(path.is_file());
        assert!(!path.with_extension("json.tmp").exists(), "临时文件应当已被改名");

        let loaded = load_from(&path);
        assert_eq!(loaded, config);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_or_broken_config_falls_back_to_defaults() {
        let dir = scratch_dir("broken");
        let path = dir.join("config.json");

        assert_eq!(load_from(&path), Config::default());

        fs::write(&path, b"{ this is not json").expect("应当能写入");
        assert_eq!(load_from(&path), Config::default());

        let _ = fs::remove_dir_all(&dir);
    }
}
