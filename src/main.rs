//! DropLite：把文件拖到桌面悬浮图标上，按规则自动处理。
//!
//! 界面用 CPUI（CPU 渲染的即时模式 UI 框架）重写；老的 .NET 版本在 git 历史里。

#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod brand;
mod clock;
mod logging;
mod model;
mod platform;
mod process;
mod rules;
mod store;
mod tray;
mod ui;

use cpui::{Appearance, Locale, Options};

fn main() -> Result<(), cpui::Error> {
    // 全局兜底：任何线程的 panic 都写进日志，别静默消失。
    std::panic::set_hook(Box::new(|info| {
        logging::error(format!("panic: {info}"));
    }));

    let Some(single) = platform::acquire_single_instance() else {
        platform::message_box(
            "DropLite 已经在运行中，请查看桌面上的悬浮图标。",
            "DropLite",
        );
        return Ok(());
    };

    logging::info(format!(
        "DropLite 启动，配置 {}",
        store::config_path().display()
    ));

    // 固定深色：浅色系统上也用同一套配色，标题栏一并变深。
    let options = Options::new("DropLite")
        .theme(ui::theme())
        .locale(Locale::system())
        .appearance(Appearance::Dark);

    cpui::run_in_background(options, app::DropLite::start(Some(single)))
}
