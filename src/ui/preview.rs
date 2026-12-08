//! 拖入预览：文件悬停在图标上时，在图标旁边列出这个档案会怎么处理。
//!
//! 旧版气泡显示「第一条命中的规则」；CPUI 只告诉我「有文件悬停」、不告诉我文件名，
//! 所以这里改成完整列出规则（自上而下，第一条命中生效）——信息更多，也不会误报。

use cpui::{Options, Style, Ui};

use crate::app::DropLite;

/// 预览窗口的宽度。
pub const WIDTH: f32 = 300.0;

/// 最多列出几条规则，剩下的折算成一行「还有 N 条」。
const MAX_ROWS: usize = 8;

/// 窗口高度的上限（规则很多时也不至于顶出屏幕）。
const MAX_HEIGHT: f32 = 460.0;

/// 卡片外面留的透明边：给投影用的，不够就会被窗口边界切出硬边。
const MARGIN: f32 = 8.0;

/// 预览窗口的参数：透明、置顶、不抢焦点、点击穿透。
pub fn options(x: f32, y: f32) -> Options {
    Options::new("DropLite 预览")
        .size(WIDTH, 160)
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
    let Some(profile) = app.profile(profile_id).cloned() else {
        ui.close_window();
        return;
    };

    let theme = ui.theme();
    let paused = app.paused;

    let (_, outer) = ui
        .container(Style::column().w_fill().p(MARGIN))
        .children_with_response(|ui| {
            ui.container(
                Style::column()
                    .w_fill()
                    .p(12)
                    .gap(6)
                    .bg(theme.surface)
                    .border(1, theme.border)
                    .rounded(theme.radius_lg)
                    .shadow(14, 4, theme.shadow),
            )
            .children(|ui| {
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.text(format_args!("拖到这里：{}", profile.name))
                        .text_sm()
                        .text_color(theme.muted_foreground);
                    ui.spacer();
                    if paused {
                        ui.text("已暂停").text_sm().text_color(theme.warning);
                    }
                });
                ui.text(if paused {
                    "已暂停，松手不会处理（右键菜单可继续）"
                } else {
                    "松手后按第一条命中的规则处理"
                })
                .text_sm()
                .text_color(theme.muted_foreground);
                ui.separator();

                if profile.destinations.is_empty() {
                    ui.text("这个档案还没有规则")
                        .text_sm()
                        .text_color(theme.warning);
                    return;
                }
                for rule in profile.destinations.iter().take(MAX_ROWS) {
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        ui.text(rule.action.label())
                            .text_sm()
                            .text_color(theme.accent);
                        ui.text(&rule.name)
                            .text_sm()
                            .text_color(theme.foreground)
                            .truncate();
                        ui.spacer();
                        ui.text(rule.target_label())
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .truncate();
                    });
                }
                if profile.destinations.len() > MAX_ROWS {
                    ui.text(format_args!(
                        "还有 {} 条…",
                        profile.destinations.len() - MAX_ROWS
                    ))
                    .text_sm()
                    .text_color(theme.muted_foreground);
                }
            });
        });

    // 内容多高窗口就多高：规则条数变了也不会把最后几条裁掉。
    fit(ui, outer.rect().h);
}

/// 让窗口贴合内容高度，并把它拉回屏幕里。
fn fit(ui: &mut Ui<'_>, content: f32) {
    let height = content.clamp(80.0, MAX_HEIGHT);
    let (width, current) = ui.window_size();
    if (height - current).abs() > 0.5 {
        ui.set_window_size(width, height);
    }

    let (Some(monitor), Some((x, y))) = (ui.window_monitor(), ui.window_position()) else {
        return;
    };
    let work = monitor.work_area;
    let mut top = y.max(work.y);
    if top + height > work.bottom() {
        top = (work.bottom() - height).max(work.y);
    }
    if (top - y).abs() > 0.5 {
        ui.set_window_position(x, top);
    }
}
