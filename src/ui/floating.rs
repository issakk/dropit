//! 悬浮图标窗口：一个透明、置顶、不抢焦点的小窗，里面画着品牌圆盘。
//!
//! 交互与旧版一致：拖着文件悬停会亮起光环并在旁边弹出规则预览，松手开始处理；
//! 处理期间圆盘变成旋转的进度环；按住图标可以拖动，双击打开设置，右键有快捷菜单。

use std::time::Duration;

use cpui::{
    Color, ColorStop, Frame, GradientShape, LineCap, Options, Path, Rect, Response, Sizing,
    StrokeStyle, Style, Ui,
};

use crate::app::{DropLite, TAG_ICON};
use crate::platform::{self, MenuEntry};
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

/// 圆盘到窗口边缘的留白比例：投影和光环都画在这圈留白里，不会被窗口边界裁掉。
const INSET: f32 = 0.06;

/// 指针移动超过这么多逻辑像素才算拖动，避免单击 / 双击时窗口跑掉。
const DRAG_SLOP: f32 = 4.0;

/// 这一帧要画的圆盘。
pub struct Paint {
    /// 档案颜色。
    pub rgb: (u8, u8, u8),
    /// 正拖着文件悬停。
    pub hover: bool,
    /// 正在处理。
    pub busy: bool,
    /// 全局暂停处理。
    pub paused: bool,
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
    let Some(profile) = app.profile(profile_id).cloned() else {
        ui.close_window();
        return;
    };

    // 先摆位再写回：首帧窗口还没到目标位置，不能把旧坐标当成用户拖的位置。
    if !place_first_frame(app, ui, &profile) {
        sync_position(app, ui, profile_id);
    }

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
        paused: app.paused,
        spin,
    });

    let (_, response) = ui
        .container(Style::stack().fill())
        .children_with_response(|ui| {
            ui.custom_area(TAG_ICON, Sizing::FILL, Sizing::FILL);
        });

    drag_icon(app, ui, &response);

    if response.double_clicked() {
        app.settings.focus_profile = Some(profile_id.to_owned());
        app.want_settings = true;
    }

    if response.secondary_clicked() {
        icon_menu(app, ui, profile_id);
    }
}

/// 把窗口的实际位置写回配置：拖动结束后靠它落盘。
fn sync_position(app: &mut DropLite, ui: &mut Ui<'_>, profile_id: &str) {
    let Some((x, y)) = ui.window_position() else {
        return;
    };
    let (x, y) = (x.round() as i32, y.round() as i32);
    if let Some(profile) = app.config.profile_mut(profile_id) {
        if profile.x != x || profile.y != y {
            profile.x = x;
            profile.y = y;
            app.dirty = true;
        }
    }
}

/// 首次出现时把窗口拉回可见区域（显示器变化后也靠它兜底）。
///
/// 返回 `true` 表示这一帧刚摆好位置，调用方这一帧不应该再去读窗口坐标。
fn place_first_frame(app: &mut DropLite, ui: &mut Ui<'_>, profile: &model::Profile) -> bool {
    if app.placed.contains(&profile.id) {
        return false;
    }
    app.placed.insert(profile.id.clone());

    let size = app.config.icon_size() as f32;
    let work = match ui.window_monitor() {
        Some(monitor) => monitor.work_area,
        None => {
            let monitors = ui.monitors();
            match (monitors.iter().find(|monitor| monitor.primary)).or_else(|| monitors.first()) {
                Some(monitor) => monitor.work_area,
                None => return true,
            }
        }
    };

    // 记下来，供托盘「重置图标位置」使用。
    app.work_area = Some(work);

    let x = (profile.x as f32).clamp(work.x, (work.right() - size).max(work.x));
    let y = (profile.y as f32).clamp(work.y, (work.bottom() - size).max(work.y));
    if (x - profile.x as f32).abs() < 1.0 && (y - profile.y as f32).abs() < 1.0 {
        return true;
    }

    ui.set_window_position(x, y);
    let id = profile.id.clone();
    if let Some(target) = app.config.profile_mut(&id) {
        target.x = x.round() as i32;
        target.y = y.round() as i32;
    }
    app.dirty = true;
    logging::info(format!("icon '{}' clamped to {x},{y}", profile.name));
    true
}

/// 按住图标拖动：先看指针真的移动了，再把拖动交给系统。
///
/// 自己用 `set_window_position` 跟鼠标在 56 像素的小窗上很容易丢事件（鼠标滑出窗口就没动静），
/// 看起来就是「拖一下卡一下」；交给系统拖动后由它捕获鼠标，位置也由它管，松手后
/// [`sync_position`] 把新位置写回配置。
fn drag_icon(app: &mut DropLite, ui: &mut Ui<'_>, response: &Response) {
    let pointer = ui.input().pointer;
    let down = ui.input().down;

    if !down {
        app.dragging = None;
        return;
    }
    let (Some(pointer), Some(position)) = (pointer, ui.window_position()) else {
        return;
    };
    let screen = (position.0 + pointer.0, position.1 + pointer.1);

    if let Some(start) = app.dragging {
        let (dx, dy) = (screen.0 - start.0, screen.1 - start.1);
        if dx * dx + dy * dy >= DRAG_SLOP * DRAG_SLOP {
            app.dragging = None;
            ui.drag_window();
            // 系统拖完回来补一帧，好把新位置记住。
            ui.request_repaint();
        }
    } else if response.pressed() {
        app.dragging = Some(screen);
    }
}

/// 右键菜单：用系统菜单弹在悬浮窗外面。
///
/// CPUI 的 `context_menu` 画在窗口内部，56×56 的悬浮窗会把整个菜单裁掉；系统菜单还能
/// 点到外面自动关掉。
fn icon_menu(app: &mut DropLite, ui: &Ui<'_>, profile_id: &str) {
    if app.config.profile(profile_id).is_none() {
        return;
    }
    let Some(owner) = platform::menu_owner(ui) else {
        return;
    };
    let paused = app.paused;
    let entries = [
        MenuEntry::Item {
            label: "设置…".into(),
            checked: false,
        },
        MenuEntry::Separator,
        MenuEntry::Item {
            label: "隐藏此图标".into(),
            checked: false,
        },
        MenuEntry::Item {
            label: if paused { "继续处理" } else { "暂停处理" }.into(),
            checked: paused,
        },
        MenuEntry::Separator,
        MenuEntry::Item {
            label: "退出 DropLite".into(),
            checked: false,
        },
    ];

    match platform::popup_menu(owner, &entries) {
        Some(0) => {
            app.settings.focus_profile = Some(profile_id.to_owned());
            app.want_settings = true;
        }
        Some(2) => app.set_icon_visible(profile_id, false),
        Some(3) => {
            app.paused = !paused;
            app.tray_dirty = true;
        }
        Some(5) => app.want_quit = true,
        _ => {}
    }
}

/// 画圆盘：投影、竖向渐变、内外描边、下落箭头、悬停光环；忙碌时改画进度环。
pub fn paint(frame: &mut Frame<'_>, rect: Rect, paint: &Paint) {
    let clip = frame.bounds();
    let size = rect.w.min(rect.h);
    let inset = (size * INSET).max(1.0);
    let disc = Rect::new(
        rect.x + inset,
        rect.y + inset,
        size - inset * 2.0,
        size - inset * 2.0,
    );
    let radius = disc.w / 2.0;
    let (red, green, blue) = paint.rgb;
    let base = Color::hex((u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue));
    // 暂停时把圆盘压成灰色：拖上去也不会处理，一眼就看得出来。
    let base = if paint.paused {
        base.mix(Color::hex(0x8b8b93), 0.75)
    } else {
        base
    };
    let light = base.mix(WHITE, 0.34);
    let dark = base.mix(BLACK, 0.32);

    frame.shadow(disc, radius, 3.0, 2.0, BLACK.alpha(0.45), None);

    if paint.busy {
        spinner(frame, disc, light, dark, paint.spin, clip);
        return;
    }

    let body = [
        ColorStop::new(light, 0.0),
        ColorStop::new(base, 0.55),
        ColorStop::new(dark, 1.0),
    ];
    frame.fill_gradient(disc, radius, GradientShape::Linear(180.0), &body, clip);

    frame.stroke_rounded(disc, radius, StrokeStyle::new(1.3), BLACK.alpha(0.30), clip);
    let inner = Rect::new(disc.x + 1.4, disc.y + 1.4, disc.w - 2.8, disc.h - 2.8);
    frame.stroke_rounded(
        inner,
        inner.w / 2.0,
        StrokeStyle::new(1.2),
        WHITE.alpha(0.42),
        clip,
    );

    // 悬停：外面一圈很淡的光量 + 贴着边缘的亮环。两者都画在窗口内，不会被裁。
    if paint.hover {
        let glow = Rect::new(disc.x - 1.0, disc.y - 1.0, disc.w + 2.0, disc.h + 2.0);
        frame.stroke_rounded(
            glow,
            glow.w / 2.0,
            StrokeStyle::new(2.0),
            WHITE.alpha(0.30),
            clip,
        );
        let ring = Rect::new(disc.x + 1.2, disc.y + 1.2, disc.w - 2.4, disc.h - 2.4);
        frame.stroke_rounded(
            ring,
            ring.w / 2.0,
            StrokeStyle::new((size / 20.0).max(2.0)),
            WHITE.alpha(0.92),
            clip,
        );
    }

    let points: Vec<(f32, f32)> = (ARROW.iter())
        .map(|(x, y)| (disc.x + x * disc.w, disc.y + y * disc.h))
        .collect();
    let lifted: Vec<(f32, f32)> = points.iter().map(|&(x, y)| (x, y + 1.6)).collect();
    frame.polygon(&lifted, BLACK.alpha(0.20), clip);
    frame.polygon(&points, WHITE, clip);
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
