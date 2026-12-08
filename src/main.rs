//! DropLite：把文件拖到桌面悬浮图标上，按规则自动处理。
//!
//! 正在用 CPUI 重写：老的 .NET 版本在 `src/DropLite`，Rust 版本逐步接管全部功能。

// 中间提交：模块还在逐个接入，先关掉未使用告警；全部接好后删除。
#![allow(dead_code)]
#![cfg_attr(windows, windows_subsystem = "windows")]

mod brand;
mod clock;
mod logging;
mod model;
mod platform;
mod process;
mod rules;
mod store;
mod tray;

fn main() {
    let config = store::load();
    logging::info(format!(
        "DropLite 启动：{}/{} 个档案，配置 {}",
        config.profiles.iter().filter(|profile| profile.show_icon).count(),
        config.profiles.len(),
        store::config_path().display()
    ));
}
