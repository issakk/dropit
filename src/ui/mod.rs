//! 用户的窗口：悬浮图标、拖入预览、设置。

use cpui::{Color, Theme};

pub mod floating;
pub mod preview;
pub mod settings;

/// 品牌蓝，托盘图标、新档案和强调色都用它。
pub const ACCENT: u32 = 0x4A_90D9;

/// 全局主题：固定深色，不跟随系统（悬浮图标在浅色桌面上也更好认）。
pub fn theme() -> Theme {
    Theme::dark().with_accent(Color::hex(ACCENT))
}
