//! 悬浮图标窗口：一个透明、置顶、不抢焦点的小窗，里面画着品牌圆盘。
//!
//! 交互与旧版一致：拖着文件悬停会亮起光环并在旁边弹出规则预览，松手开始处理；
//! 处理期间圆盘变成旋转的进度环；按住图标可以拖动，双击打开设置，右键有快捷菜单。

use std::time::Duration;

use cpui::{
    Color, ColorStop, Frame, GradientShape, LineCap, Options, Path, Rect, Response, Sizing,
    StrokeStyle, Style, Ui,
};

use crate::app::{Drag, DropLite, TAG_ICON};
use crate::{logging, model};

/// 圆盘上箭头的多边形（相对圆盘包围盒的 0–1 坐标）。
const ARROW: [(f32, f32); 7] = [
    (0.42, 0.20),
    (0.58, 0.20),
    (0.58, 0.48),
    (0.73, 0.48),
    (0.50, 0.79),
    (0.27, 0.48),
    (0.42, 0.48),
];

const WHITE: Color = Color::hex(0xffffff);
const BLACK: Color = Color::hex(0x000000);

/// 这一帧要画的圆盘。
pub struct Paint {
    /// 档案颜色。
    pub rgb: (u8, u8, u8),
    /// 正拖着文件悬停。
    pub hover: bool,
    /// 正在处理。
    pub busy: bool,
    /// 进度环的旋转角度（弧度）。
    pub spin: f32,
}

/// 悬浮图标的窗口参数。
pub fn options(size: i32, x: i32, y: i32) -> Options {
    Options::new("DropLite")
        .size(size, size)
        .position(x, y)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .focused(false)
        .skip_taskbar(true)
}

/// 画出悬浮图标。
pub fn show(app: &mut DropLite, ui: &mut Ui<'_>, profile_id: &str) {
    let Some(profile) = app.config.profile(profile_id).cloned() else {
        ui.close_window();
        return;
    };

    place_first_frame(app, ui, &profile);

    let busy = app.busy.contains(profile_id);
    let hovering = ui.files_hovering();

    let dropped: Vec<std::path::PathBuf> = ui.dropped_files().to_vec();
    if !dropped.is_empty() {
        app.hover.remove(profile_id);
        if app.paused {
            logging::info("drop ignored: paused");
        } else if busy {
            logging::info("drop ignored: still busy");
            app.notify_busy();
        } else {
            app.start_job(profile_id, dropped);
        }
    } else if hovering && !app.paused {
        app.hover.insert(profile_id.to_owned());
    } else {
        app.hover.remove(profile_id);
    }

    let spin = if busy {
        ui.request_repaint_after(Duration::from_millis(40));
        ui.elapsed().as_secs_f32() * 4.0
    } else {
        0.0
    };
    app.paint = Some(Paint {
        rgb: profile.icon_rgb(),
        hover: hovering && !app.paused,
        busy,
        spin,
    });

    let (_, response) = ui
        .container(Style::stack().fill())
        .children_with_response(|ui| {
            ui.custom_area(TAG_ICON, Sizing::FILL, Sizing::FILL);
        });

    drag_icon(app, ui, profile_id, &response);

    if response.double_clicked() {
        app.settings.focus_profile = Some(profile_id.to_owned());
        app.want_settings = true;
    }

    ui.context_menu(&response).children(|ui| {
        if ui.menu_item("设置…").clicked() {
            app.settings.focus_profile = Some(profile_id.to_owned());
            app.want_settings = true;
        }
        if ui.menu_item("隐藏此图标").clicked() {
            app.set_icon_visible(profile_id, false);
        }
        if app.paused {
            if ui.menu_item("继续处理").clicked() {
                app.paused = false;
                app.tray_dirty = true;
            }
        } else if ui.menu_item("暂停处理").clicked() {
            app.paused = true;
            app.tray_dirty = true;
        }
        ui.menu_separator();
        if ui.menu_item("退出 DropLite").danger().clicked() {
            app.want_quit = true;
        }
    });
}

/// 首次出现时把窗口拉回可见区域（显示器变化后也靠它兜底）。
fn place_first_frame(app: &mut DropLite, ui: &mut Ui<'_>, profile: &model::Profile) {
    if app.placed.contains(&profile.id) {
        return;
    }
    app.placed.insert(profile.id.clone());

    let size = app.config.icon_size() as f32;
    let work = match ui.window_monitor() {
        Some(monitor) => monitor.work_area,
        None => {
            let monitors = ui.monitors();
            match (monitors.iter().find(|monitor| monitor.primary)).or_else(|| monitors.first()) {
                Some(monitor) => monitor.work_area,
                None => return,
            }
        }
    };

    // 记下来，供托盘「重置图标位置」使用。
    app.work_area = Some(work);

    let x = (profile.x as f32).clamp(work.x, (work.right() - size).max(work.x));
    let y = (profile.y as f32).clamp(work.y, (work.bottom() - size).max(work.y));
    if (x - profile.x as f32).abs() < 1.0 && (y - profile.y as f32).abs() < 1.0 {
        return;
    }

    ui.set_window_position(x, y);
    let id = profile.id.clone();
    if let Some(target) = app.config.profile_mut(&id) {
        target.x = x.round() as i32;
        target.y = y.round() as i32;
    }
    app.dirty = true;
    logging::info(format!("icon '{}' clamped to {x},{y}", profile.name));
}

/// 按住图标拖动窗口，松手后记住位置。
fn drag_icon(app: &mut DropLite, ui: &mut Ui<'_>, profile_id: &str, response: &Response) {
    let pointer = ui.input().pointer;
    let down = ui.input().down;

    if !down {
        if let Some(drag) = app.dragging.take() {
            if let Some(position) = ui.window_position() {
                let (x, y) = (position.0.round() as i32, position.1.round() as i32);
                let mut moved = false;
                if let Some(profile) = app.config.profile_mut(&drag.profile) {
                    if profile.x != x || profile.y != y {
                        profile.x = x;
                        profile.y = y;
                        moved = true;
                    }
                }
                if moved {
                    app.dirty = true;
                }
            }
        }
        return;
    }

    let (Some(pointer), Some(position)) = (pointer, ui.window_position()) else {
        return;
    };
    let screen = (position.0 + pointer.0, position.1 + pointer.1);

    if let Some(drag) = app.dragging.as_ref() {
        let dx = screen.0 - drag.screen.0;
        let dy = screen.1 - drag.screen.1;
        if dx.abs() > 0.5 || dy.abs() > 0.5 {
            ui.set_window_position(drag.window.0 + dx, drag.window.1 + dy);
        }
    } else if response.pressed() {
        app.dragging = Some(Drag {
            profile: profile_id.to_owned(),
            screen,
            window: position,
        });
    }
}

/// 画圆盘：投影、竖向渐变、内外描边、下落箭头、悬停光环；忙碌时改画进度环。
pub fn paint(frame: &mut Frame<'_>, rect: Rect, paint: &Paint) {
    let clip = frame.bounds();
    let size = rect.w.min(rect.h);
    let disc = Rect::new(
        rect.x + size * 0.04,
        rect.y + size * 0.04,
        size * 0.92,
        size * 0.92,
    );
    let radius = disc.w / 2.0;
    let (red, green, blue) = paint.rgb;
    let base = Color::hex((u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue));
    let light = base.mix(WHITE, 0.32);
    let dark = base.mix(BLACK, 0.30);

    if paint.busy {
        spinner(frame, disc, light, dark, paint.spin, clip);
        return;
    }

    frame.shadow(disc, radius, 3.0, 2.0, BLACK.alpha(0.35), None);

    let body = [
        ColorStop::new(light, 0.0),
        ColorStop::new(base, 0.55),
        ColorStop::new(dark, 1.0),
    ];
    frame.fill_gradient(
        disc,
        radius,
        GradientShape::Linear(180.0),
        &body,
        clip,
    );

    frame.stroke_rounded(disc, radius, StrokeStyle::new(1.3), BLACK.alpha(0.30), clip);
    let inner = Rect::new(disc.x + 1.4, disc.y + 1.4, disc.w - 2.8, disc.h - 2.8);
    frame.stroke_rounded(
        inner,
        inner.w / 2.0,
        StrokeStyle::new(1.2),
        WHITE.alpha(0.42),
        clip,
    );

    let points: Vec<(f32, f32)> = (ARROW.iter())
        .map(|(x, y)| (disc.x + x * disc.w, disc.y + y * disc.h))
        .collect();
    let lifted: Vec<(f32, f32)> = points.iter().map(|&(x, y)| (x, y + 1.6)).collect();
    frame.polygon(&lifted, BLACK.alpha(0.20), clip);
    frame.polygon(&points, WHITE, clip);

    if paint.hover {
        let halo = Rect::new(disc.x - 1.0, disc.y - 1.0, disc.w + 2.0, disc.h + 2.0);
        frame.stroke_rounded(
            halo,
            halo.w / 2.0,
            StrokeStyle::new((size / 16.0).max(2.0)),
            WHITE.alpha(0.92),
            clip,
        );
    }
}

fn spinner(
    frame: &mut Frame<'_>,
    disc: Rect,
    light: Color,
    dark: Color,
    spin: f32,
    clip: Rect,
) {
    let radius = disc.w / 2.0;
    let body = [ColorStop::new(light, 0.0), ColorStop::new(dark, 1.0)];
    frame.fill_gradient(disc, radius, GradientShape::Linear(180.0), &body, clip);

    let center = (disc.x + radius, disc.y + radius);
    let orbit = disc.w * 0.32;
    let thickness = (disc.w / 12.0).max(2.5);

    let mut track = Path::new();
    track.arc(center, orbit, 0.0, std::f32::consts::TAU);
    frame.stroke_path(&track, StrokeStyle::new(thickness), WHITE.alpha(0.24), clip);

    let mut arc = Path::new();
    arc.arc(
        center,
        orbit,
        spin,
        spin + std::f32::consts::TAU / 3.0,
    );
    frame.stroke_path(
        &arc,
        StrokeStyle::new(thickness).cap(LineCap::Round),
        WHITE,
        clip,
    );
}
