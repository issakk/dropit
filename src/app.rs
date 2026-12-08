//! 应用状态、窗口编排，以及托盘 / 后台处理 / 设置窗口之间的接线。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use cpui::{App, AppControl, Frame, Rect, Ui, Waker, Window};

use crate::platform::SingleInstance;
use crate::process::{self, ProcessResult, Progress};
use crate::tray::{Balloon, Tray, TrayEvent, TrayMenu};
use crate::ui::{floating, preview, settings};
use crate::{logging, model, platform, store};

/// 悬浮图标窗口里，圆盘所用的绘制标识。
pub const TAG_ICON: u32 = 1;

/// 设置窗口。
pub fn settings_window() -> Window {
    Window::named("droplite-settings")
}

/// 某个档案的悬浮图标。
pub fn floating_window(id: &str) -> Window {
    Window::named(("droplite-icon", id))
}

/// 某个档案的拖入预览。
pub fn preview_window(id: &str) -> Window {
    Window::named(("droplite-preview", id))
}

/// 后台上完成的一批处理。
struct JobDone {
    profile: String,
    result: ProcessResult,
}

/// 一次正在进行的图标拖动。
#[derive(Debug, Clone, Copy)]
pub struct Drag {
    /// 按下时的鼠标位置（屏幕物理像素）。
    pub cursor: (f32, f32),
    /// 按下时窗口左上角（逻辑像素）。
    pub window: (f32, f32),
    /// 按下时的缩放比例（物理 / 逻辑）。
    pub scale: f32,
    /// 指针已经开出阈值，可以真的跟着动了。
    pub active: bool,
}

/// 应用本身。
pub struct DropLite {
    /// 当前配置。
    pub config: model::Config,
    /// 是否暂停处理。
    pub paused: bool,
    /// 配置有改动，等这帧结束落盘。
    pub dirty: bool,
    /// 需要重建悬浮窗口（图标大小或位置变了）。
    pub respawn: bool,
    /// 正在处理的档案 id。
    pub busy: HashSet<String>,
    /// 正在处理的批次的进度与取消开关，按档案 id。
    pub progress: HashMap<String, Arc<Progress>>,
    /// 拖着文件悬停在图标上的档案 id。
    pub hover: HashSet<String>,
    /// 已经做过首帧越界校正的窗口。
    pub placed: HashSet<String>,
    /// 按住图标、可能开始拖动的起点。
    pub dragging: Option<Drag>,
    /// 这一帧要画的圆盘状态。
    pub paint: Option<floating::Paint>,
    /// 设置窗口的状态。
    pub settings: settings::Settings,
    /// 请求打开设置窗口（托盘、双击、首次运行）。
    pub want_settings: bool,
    /// 请求退出。
    pub want_quit: bool,
    /// 最近一次已知的显示器工作区（用来放置和重置图标）。
    pub work_area: Option<Rect>,
    /// 事件循环的唤醒器，后台线程用它请求重绘。
    pub waker: Option<Waker>,
    /// 托盘菜单需要刷新。
    pub tray_dirty: bool,
    tray: Option<Tray>,
    _single: Option<SingleInstance>,
    jobs: Receiver<JobDone>,
    job_sender: Sender<JobDone>,
}

impl DropLite {
    /// 读取配置，准备首个档案；`single` 用来保证只有一个实例在跑。
    pub fn start(single: Option<SingleInstance>) -> DropLite {
        let first_run = !store::exists();
        let mut config = store::load();
        if first_run || config.profiles.is_empty() {
            config = model::first_run_config(model::WorkArea::default());
        }
        let (job_sender, jobs) = channel();

        DropLite {
            config,
            paused: false,
            dirty: first_run,
            respawn: false,
            busy: HashSet::new(),
            progress: HashMap::new(),
            hover: HashSet::new(),
            placed: HashSet::new(),
            dragging: None,
            paint: None,
            settings: settings::Settings::default(),
            want_settings: first_run,
            want_quit: false,
            work_area: None,
            waker: None,
            tray: None,
            tray_dirty: true,
            _single: single,
            jobs,
            job_sender,
        }
    }

    /// 某个档案的配置。
    pub fn profile(&self, id: &str) -> Option<&model::Profile> {
        self.config.profile(id)
    }

    /// 落盘并刷新托盘菜单。
    fn save(&mut self) {
        if let Err(error) = store::save(&self.config) {
            logging::error_with("保存配置失败", &error);
        }
        self.dirty = false;
        self.tray_dirty = true;
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
        self.tray_dirty = true;
    }

    /// 托盘菜单要显示的内容。
    fn tray_menu(&self) -> TrayMenu {
        TrayMenu {
            profiles: (self.config.profiles.iter())
                .map(|profile| (profile.name.clone(), profile.show_icon))
                .collect(),
            paused: self.paused,
            autostart: platform::autostart_enabled(),
            tooltip: if self.paused {
                "DropLite — 已暂停处理（托盘菜单可继续）".into()
            } else {
                "DropLite — 把文件拖到悬浮图标上".into()
            },
        }
    }

    /// 一次拖放的结果：写日志 + 气泡。
    fn finish_job(&mut self, job: JobDone) {
        self.busy.remove(&job.profile);
        self.progress.remove(&job.profile);
        let name = (self.config.profile(&job.profile))
            .map(|profile| profile.name.clone())
            .unwrap_or_else(|| job.profile.clone());
        logging::info(format!("『{name}』处理完成：{}", job.result.summary()));

        if !self.config.show_notifications {
            return;
        }
        let mut body = job.result.summary();
        let targets = job.result.target_summary();
        if !targets.is_empty() {
            body.push_str("\n→ ");
            body.push_str(&targets);
        }
        for error in job.result.errors.iter().take(3) {
            body.push('\n');
            body.push_str(error);
        }
        let title = if job.result.has_errors() {
            format!("DropLite — {name}（有错误）")
        } else {
            format!("DropLite — {name}")
        };
        let kind = if job.result.has_errors() {
            Balloon::Warning
        } else {
            Balloon::Info
        };
        if let Some(tray) = &self.tray {
            tray.balloon(&title, &body, kind);
        }
    }

    /// 上一批还没处理完时又拖进来：给一个明确的气泡提示。
    pub fn notify_busy(&mut self) {
        if let Some(tray) = &self.tray {
            tray.balloon(
                "DropLite",
                "上一批文件还在处理中，请等旋转动画结束后再拖",
                Balloon::Info,
            );
        }
    }

    /// 后台上处理一批拖入的文件。
    pub fn start_job(&mut self, profile_id: &str, paths: Vec<PathBuf>) {
        let Some(profile) = self.config.profile(profile_id).cloned() else {
            return;
        };

        logging::info(format!("drop on '{}': {} item(s)", profile.name, paths.len()));
        self.busy.insert(profile_id.to_owned());
        let progress = Arc::new(Progress::new(paths.len()));
        self.progress
            .insert(profile_id.to_owned(), Arc::clone(&progress));

        let id = profile_id.to_owned();
        let sender = self.job_sender.clone();
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            let result = process::process_with_progress(
                &profile,
                &paths,
                &|message| logging::info(message),
                &progress,
            );
            let _ = sender.send(JobDone {
                profile: id,
                result,
            });
            if let Some(waker) = waker {
                waker.wake();
            }
        });
    }

    /// 取消某个档案正在处理的批次：当前条目处理完就停。
    pub fn cancel_job(&mut self, profile_id: &str) {
        if let Some(progress) = self.progress.get(profile_id) {
            progress.cancel();
            logging::info(format!("cancel requested: {profile_id}"));
        }
    }

    /// 某个档案当前批次的完成比例；没在跑时为 `None`。
    pub fn job_progress(&self, profile_id: &str) -> Option<f32> {
        self.progress
            .get(profile_id)
            .map(|progress| progress.fraction())
    }

    /// 显示 / 隐藏某个档案的悬浮图标。
    pub fn set_icon_visible(&mut self, profile_id: &str, visible: bool) {
        if let Some(profile) = self.config.profile_mut(profile_id) {
            profile.show_icon = visible;
        }
        self.mark_dirty();
    }

    /// 把所有图标拉回主屏右上角。
    fn reset_positions(&mut self) {
        let area = self
            .work_area
            .unwrap_or_else(|| Rect::new(0.0, 0.0, 1920.0, 1080.0));
        let size = self.config.icon_size() as f32;
        for (index, profile) in self.config.profiles.iter_mut().enumerate() {
            profile.x = (area.right() - size - 40.0 - index as f32 * (size + 12.0)) as i32;
            profile.y = (area.y + 80.0) as i32;
        }
        self.placed.clear();
        self.respawn = true;
        self.mark_dirty();
        logging::info("icon positions reset");
    }

    fn toggle_profile(&mut self, index: usize) {
        let Some(profile) = self.config.profiles.get_mut(index) else {
            return;
        };
        profile.show_icon = !profile.show_icon;
        self.mark_dirty();
    }

    fn toggle_autostart(&mut self) {
        let enable = !platform::autostart_enabled();
        platform::set_autostart(enable);
        self.config.start_with_windows = enable;
        self.mark_dirty();
        logging::info(format!("autostart: {enable}"));
    }

    fn open_logs(&mut self) {
        platform::open_path(&logging::log_dir());
    }

    /// 应用设置窗口里的改动。
    pub fn apply_settings(&mut self, config: model::Config) {
        self.config = config;
        platform::set_autostart(self.config.start_with_windows);
        self.placed.clear();
        self.respawn = true;
        self.mark_dirty();
        self.save();
    }

    // ------------------------------------------------------------ 窗口编排

    pub(crate) fn handle_tray(&mut self, event: TrayEvent) {
        match event {
            TrayEvent::ShowSettings | TrayEvent::DoubleClick => self.want_settings = true,
            TrayEvent::ToggleProfile(index) => self.toggle_profile(index),
            TrayEvent::ResetPositions => self.reset_positions(),
            TrayEvent::TogglePause => {
                self.paused = !self.paused;
                self.tray_dirty = true;
            }
            TrayEvent::ToggleAutostart => self.toggle_autostart(),
            TrayEvent::OpenLogs => self.open_logs(),
            TrayEvent::Quit => self.want_quit = true,
        }
    }

    fn sync_windows(&mut self, app: &mut AppControl<'_>) {
        let size = self.config.icon_size();
        let profiles: Vec<(String, bool, i32, i32)> = (self.config.profiles.iter())
            .map(|profile| {
                (
                    profile.id.clone(),
                    profile.show_icon,
                    profile.x,
                    profile.y,
                )
            })
            .collect();

        for (id, shown, x, y) in profiles {
            let window = floating_window(&id);
            let open = app.windows().contains(&window);
            if !shown {
                if open {
                    app.close_window(window);
                }
                self.hover.remove(&id);
                continue;
            }
            if open && !self.respawn {
                continue;
            }
            if open {
                app.close_window(window);
            }
            self.placed.remove(&id);
            app.open_window(window, floating::options(size, x, y));
        }
        self.respawn = false;

        // 设置窗口
        if self.want_settings {
            if !app.windows().contains(&settings_window()) {
                let focus = self.settings.focus_profile.clone();
                let config = self.config.clone();
                self.settings.begin(&config, focus.as_deref());
                app.open_window(settings_window(), settings::options());
            }
            self.want_settings = false;
        }
        if app.windows().contains(&settings_window()) {
            self.settings.open = true;
        } else {
            self.settings.open = false;
        }

        // 拖入预览
        let hovering: Vec<String> = self.hover.iter().cloned().collect();
        for id in hovering {
            let window = preview_window(&id);
            if app.windows().contains(&window) {
                continue;
            }
            let Some(profile) = self.config.profile(&id) else {
                continue;
            };
            let (x, y) = preview_position(&self.config, profile);
            app.open_window(window, preview::options(x, y));
        }
        let open_previews: Vec<String> = (self.config.profiles.iter())
            .map(|profile| profile.id.clone())
            .filter(|id| app.windows().contains(&preview_window(id)))
            .collect();
        for id in open_previews {
            if !self.hover.contains(&id) {
                app.close_window(preview_window(&id));
                self.placed.remove(&format!("preview:{id}"));
            }
        }
    }
}

/// 预览窗口放在图标左侧；左边放不下就放右边。
fn preview_position(config: &model::Config, profile: &model::Profile) -> (f32, f32) {
    let size = config.icon_size() as f32;
    let width = preview::WIDTH;
    let x = profile.x as f32 - width - 12.0;
    let x = if x < 8.0 {
        profile.x as f32 + size + 12.0
    } else {
        x
    };
    (x, profile.y as f32)
}

impl App for DropLite {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let window = ui.window();

        if window == settings_window() {
            ui.set_title("DropLite — 设置");
            settings::show(self, ui);
            return;
        }

        let ids: Vec<String> = (self.config.profiles.iter())
            .map(|profile| profile.id.clone())
            .collect();
        for id in ids {
            if window == floating_window(&id) {
                floating::show(self, ui, &id);
                return;
            }
            if window == preview_window(&id) {
                preview::show(self, ui, &id);
                return;
            }
        }
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        if self.waker.is_none() {
            self.waker = Some(app.waker());
        }

        if self.tray.is_none() {
            let rgb = (self.config.profiles.first())
                .map(model::Profile::icon_rgb)
                .unwrap_or((0x4A, 0x90, 0xD9));
            let waker = app.waker();
            self.tray = Tray::spawn(rgb, self.tray_menu(), move || waker.wake());
            if self.tray.is_none() {
                logging::error("托盘图标不可用，程序继续运行");
            }
        }

        let events = (self.tray.as_ref())
            .map(Tray::events)
            .unwrap_or_default();
        for event in events {
            self.handle_tray(event);
        }

        let finished: Vec<JobDone> = self.jobs.try_iter().collect();
        for job in finished {
            self.finish_job(job);
        }

        if self.tray_dirty {
            if let Some(tray) = &self.tray {
                tray.update_menu(self.tray_menu());
            }
            self.tray_dirty = false;
        }

        if self.dirty {
            self.save();
        }

        self.sync_windows(app);

        if self.want_quit {
            self.want_quit = false;
            self.save();
            app.quit();
        }
    }

    fn paint(&mut self, tag: u32, frame: &mut Frame<'_>, rect: Rect) {
        if tag == TAG_ICON {
            if let Some(paint) = self.paint.take() {
                floating::paint(frame, rect, &paint);
            }
        }
    }
}
