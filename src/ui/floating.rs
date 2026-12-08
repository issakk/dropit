//! 悬浮图标窗口：一个透明、置顶、不抢焦点的小窗，里面画着品牌圆盘。
//!
//! 交互与旧版一致：拖着文件悬停会亮起光环并在旁边弹出规则预览，松手开始处理；
//! 处理期间圆盘变成旋转的进度环；按住图标可以拖动，双击打开设置，右键菜单与托盘一致。

use std::time::Duration;

use cpui::{
    Color, ColorStop, Frame, GradientShape, LineCap, Options, Path, Rect, Response, Sizing,
    StrokeStyle, Style, Ui,
};

use crate::app::{Drag, DropLite, TAG_ICON};
use crate::platform::{self, MenuEntry};
use crate::tray::TrayEvent;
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

/// 拖动时每帧的间隔：拖动靠轮询屏幕鼠标，帧不能停。
const DRAG_FRAME: Duration = Duration::from_millis(16);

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
    /// 本批的处理进度 0.0–1.0；`None` 表示进度未知，仍然画旋转动画。
    pub progress: Option<f32>,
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
        progress: if busy {
            app.job_progress(profile_id)
        } else {
            None
        },
        spin,
    });

    let (_, response) = ui
        .container(Style::stack().fill())
        .children_with_response(|ui| {
            // 圆盘只是画上去的，不让它吃掉指针事件：这样点击、双击、右键都落在
            // 外层容器的 response 上（custom_area 自己会截获命中，容器的
            // clicked/double_clicked 就永远是 false）。
            ui.custom_area(TAG_ICON, Sizing::FILL, Sizing::FILL)
                .pointer_events_none();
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
    // 拖动过程中每帧都在改位置，先不管，松手后一次写回。
    if app.dragging.is_some() {
        return;
    }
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

/// 按住图标拖动窗口，松手后新位置由 [`sync_position`] 写回配置。
///
/// 不用系统的模态拖动（`ui.drag_window`）：那会开一个 Windows 自己的移动循环，
/// 关掉「拖动时显示窗口内容」的机器上它只画一个反色线框、窗口本身不动；
/// 这里自己轮询屏幕鼠标位置来跟，帧一帧地跟，快拖也不会丢事件。
fn drag_icon(app: &mut DropLite, ui: &mut Ui<'_>, response: &Response) {
    if let Some(mut drag) = app.dragging {
        // 拖动期间续帧：靠鼠标事件驱动会断，得自己每帧看一眼。
        ui.request_repaint_after(DRAG_FRAME);

        let Some(cursor) = platform::cursor_position() else {
            app.dragging = None;
            return;
        };
        if !platform::primary_button_down() {
            // 松手：位置已经写进窗口，下一帧由 `sync_position` 落盘。
            app.dragging = None;
            return;
        }

        // 跨屏换了缩放就从当前位置重新起算，免得跳一下。
        let scale = ui.scale_factor().max(0.01);
        if (drag.scale - scale).abs() > 0.001 {
            drag = Drag {
                cursor,
                window: ui.window_position().unwrap_or(drag.window),
                scale,
                ..drag
            };
        }

        let dx = (cursor.0 - drag.cursor.0) / scale;
        let dy = (cursor.1 - drag.cursor.1) / scale;
        if !drag.active && dx * dx + dy * dy >= DRAG_SLOP * DRAG_SLOP {
            drag.active = true;
        }
        if drag.active {
            ui.set_window_position(drag.window.0 + dx, drag.window.1 + dy);
        }
        app.dragging = Some(drag);
        return;
    }

    if response.pressed() {
        let (Some(cursor), Some(window)) = (platform::cursor_position(), ui.window_position()) else {
            return;
        };
        app.dragging = Some(Drag {
            cursor,
            window,
            scale: ui.scale_factor().max(0.01),
            active: false,
        });
        ui.request_repaint_after(DRAG_FRAME);
    }
}

/// 悬浮图标菜单里的条目编号；动作与菜单项顺序跟托盘保持一致。
mod menu_id {
    pub const SETTINGS: usize = 1;
    pub const RESET: usize = 2;
    pub const PAUSE: usize = 3;
    pub const AUTOSTART: usize = 4;
    pub const LOGS: usize = 5;
    pub const QUIT: usize = 6;
    /// 取消正在处理的批次。
    pub const CANCEL: usize = 7;
    /// 档案勾选项从这个编号开始，按配置顺序往下排。
    pub const PROFILE_BASE: usize = 100;
}

/// 右键菜单：条目与托盘菜单一致，选中后走同一套 [`TrayEvent`] 处理。
///
/// CPUI 的 `context_menu` 画在窗口内部，56×56 的悬浮窗会把整个菜单裁掉；系统菜单还能
/// 点到外面自动关掉，也能挂「档案」子菜单。
fn icon_menu(app: &mut DropLite, ui: &Ui<'_>, profile_id: &str) {
    if app.config.profile(profile_id).is_none() {
        return;
    }
    let Some(owner) = platform::menu_owner(ui) else {
        return;
    };

    let paused = app.paused;
    let busy = app.busy.contains(profile_id);
    let autostart = platform::autostart_enabled();
    let profiles: Vec<(String, bool)> = (app.config.profiles.iter())
        .map(|profile| (profile.name.clone(), profile.show_icon))
        .collect();

    let mut entries = vec![MenuEntry::Item {
        id: menu_id::SETTINGS,
        label: "打开设置…".into(),
        checked: false,
    }];
    if !profiles.is_empty() {
        let items = (profiles.iter().enumerate())
            .map(|(index, (name, shown))| MenuEntry::Item {
                id: menu_id::PROFILE_BASE + index,
                label: name.clone(),
                checked: *shown,
            })
            .collect();
        entries.push(MenuEntry::Submenu {
            label: "档案".into(),
            entries: items,
        });
    }
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::Item {
        id: menu_id::RESET,
        label: "重置图标位置".into(),
        checked: false,
    });
    entries.push(MenuEntry::Item {
        id: menu_id::PAUSE,
        label: if paused { "继续处理" } else { "暂停处理" }.into(),
        checked: paused,
    });
    if busy {
        entries.push(MenuEntry::Item {
            id: menu_id::CANCEL,
            label: "取消这批处理".into(),
            checked: false,
        });
    }
    entries.push(MenuEntry::Item {
        id: menu_id::AUTOSTART,
        label: "开机自启".into(),
        checked: autostart,
    });
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::Item {
        id: menu_id::LOGS,
        label: "打开日志文件夹".into(),
        checked: false,
    });
    entries.push(MenuEntry::Item {
        id: menu_id::QUIT,
        label: "退出 DropLite".into(),
        checked: false,
    });

    let Some(id) = platform::popup_menu(owner, &entries) else {
        return;
    };

    match id {
        menu_id::SETTINGS => {
            // 从哪个图标点的，设置窗口就停在哪个档案。
            app.settings.focus_profile = Some(profile_id.to_owned());
            app.handle_tray(TrayEvent::ShowSettings);
        }
        menu_id::RESET => app.handle_tray(TrayEvent::ResetPositions),
        menu_id::PAUSE => app.handle_tray(TrayEvent::TogglePause),
        menu_id::CANCEL => app.cancel_job(profile_id),
        menu_id::AUTOSTART => app.handle_tray(TrayEvent::ToggleAutostart),
        menu_id::LOGS => app.handle_tray(TrayEvent::OpenLogs),
        menu_id::QUIT => app.handle_tray(TrayEvent::Quit),
        other if (menu_id::PROFILE_BASE..menu_id::PROFILE_BASE + profiles.len()).contains(&other) => {
            app.handle_tray(TrayEvent::ToggleProfile(other - menu_id::PROFILE_BASE));
        }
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
        spinner(frame, disc, light, dark, paint.spin, paint.progress, clip);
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
    progress: Option<f32>,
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
    if let Some(fraction) = progress {
        // 知道进度就画一段固定的弧：起点在正上方，顺时针长到 fraction。
        let start = -std::f32::consts::FRAC_PI_2;
        if fraction >= 0.999 {
            arc.arc(center, orbit, 0.0, std::f32::consts::TAU);
        } else {
            arc.arc(
                center,
                orbit,
                start,
                start + std::f32::consts::TAU * fraction,
            );
        }
    } else {
        // 进度未知（比如单个大文件）：接着转。
        arc.arc(center, orbit, spin, spin + std::f32::consts::TAU / 3.0);
    }
    frame.stroke_path(
        &arc,
        StrokeStyle::new(thickness).cap(LineCap::Round),
        WHITE,
        clip,
    );
}
