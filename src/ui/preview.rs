//! 拖入预览：文件悬停在图标上时，在图标旁边列出这个档案会怎么处理。
//!
//! 旧版气泡显示「第一条命中的规则」；CPUI 只告诉我「有文件悬停」、不告诉我文件名，
//! 所以这里改成完整列出规则（自上而下，第一条命中生效）——信息更多，也不会误报。

use cpui::{Options, Style, Ui};

use crate::app::DropLite;

/// 预览窗口的宽度。
pub const WIDTH: f32 = 300.0;

/// 预览窗口的参数：透明、置顶、不抢焦点、点击穿透。
pub fn options(x: f32, y: f32) -> Options {
    Options::new("DropLite 预览")
        .size(WIDTH, 200)
        .position(x, y)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .focused(false)
        .skip_taskbar(true)
        .click_through(true)
}

/// 画出预览。
pub fn show(app: &mut DropLite, ui: &mut Ui<'_>, profile_id: &str) {
    let Some(profile) = app.config.profile(profile_id).cloned() else {
        ui.close_window();
        return;
    };

    let theme = ui.theme();
    let paused = app.paused;

    ui.container(Style::stack().fill()).children(|ui| {
        ui.container(
            Style::column()
                .fill()
                .p(12)
                .gap(6)
                .bg(theme.surface)
                .border(1, theme.border)
                .rounded(theme.radius_lg)
                .shadow(16.0, 4.0, theme.shadow),
        )
        .children(|ui| {
            ui.row().w_fill().gap(8).children(|ui| {
                ui.text(&profile.name).font_semibold();
                ui.spacer();
                ui.text(format_args!("{} 条规则", profile.destinations.len()))
                    .text_sm()
                    .muted();
            });
            ui.text(if paused {
                "已暂停处理，松手不会执行"
            } else {
                "松手后按第一条命中的规则处理"
            })
            .text_sm()
            .muted();
            ui.separator();

            if profile.destinations.is_empty() {
                ui.text("这个档案还没有规则").text_sm().muted();
            }
            for rule in profile.destinations.iter().take(7) {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text(rule.action.label())
                        .text_sm()
                        .text_color(theme.accent);
                    ui.text(&rule.name).text_sm().truncate();
                    ui.spacer();
                    ui.text(rule.target_label())
                        .text_sm()
                        .muted()
                        .truncate();
                });
            }
            if profile.destinations.len() > 7 {
                ui.text(format_args!("还有 {} 条…", profile.destinations.len() - 7))
                    .text_sm()
                    .muted();
            }
        });
    });
}
