//! Windows 托盘图标：隐藏消息窗 + `Shell_NotifyIcon`，右键菜单与气泡通知。
//!
//! 托盘跑在自己的线程里（自建消息循环），点击通过频道 + `Waker` 唤醒 CPUI 事件循环；
//! 菜单内容与气泡则由主线程用 `PostMessage` 送过去，避免跨线程共享可变状态。

/// 托盘菜单里点出来的事件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    /// 打开设置窗口。
    ShowSettings,
    /// 显示 / 隐藏某个档案的悬浮图标（按档案序号）。
    ToggleProfile(usize),
    /// 把所有悬浮图标拉回屏幕右上角。
    ResetPositions,
    /// 暂停 / 继续处理。
    TogglePause,
    /// 开关开机自启。
    ToggleAutostart,
    /// 打开日志文件夹。
    OpenLogs,
    /// 退出。
    Quit,
    /// 左键双击托盘图标。
    DoubleClick,
}

/// 气泡的样式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Balloon {
    /// 普通结果。
    Info,
    /// 有失败的批次。
    Warning,
    /// 内部错误。
    Error,
}

/// 托盘菜单的内容，随配置变化整体推给托盘线程。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrayMenu {
    /// 每个档案的名称与「是否显示」，顺序与配置一致。
    pub profiles: Vec<(String, bool)>,
    /// 是否处于暂停状态。
    pub paused: bool,
    /// 是否已开启开机自启。
    pub autostart: bool,
    /// 鼠标悬停时显示的文字。
    pub tooltip: String,
}

/// 一个托盘图标。
pub struct Tray {
    #[cfg(windows)]
    handle: imp::TrayHandle,
}

impl Tray {
    /// 起一个托盘线程并加上图标；`rgb` 是图标颜色，`wake` 用来唤醒事件循环。
    ///
    /// 托盘不可用时返回 `None`，应用照常运行。
    pub fn spawn(
        rgb: (u8, u8, u8),
        menu: TrayMenu,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Option<Tray> {
        #[cfg(windows)]
        {
            imp::spawn(rgb, menu, wake).map(|handle| Tray { handle })
        }
        #[cfg(not(windows))]
        {
            let _ = (rgb, menu, wake);
            None
        }
    }

    /// 取走这一轮攒下的点击事件。
    pub fn events(&self) -> Vec<TrayEvent> {
        #[cfg(windows)]
        {
            self.handle.events()
        }
        #[cfg(not(windows))]
        {
            Vec::new()
        }
    }

    /// 用新的菜单内容（勾选状态、提示文字）刷新托盘。
    pub fn update_menu(&self, menu: TrayMenu) {
        #[cfg(windows)]
        self.handle.update_menu(menu);
        #[cfg(not(windows))]
        let _ = menu;
    }

    /// 弹一个气泡。
    pub fn balloon(&self, title: &str, body: &str, kind: Balloon) {
        #[cfg(windows)]
        self.handle.balloon(title, body, kind);
        #[cfg(not(windows))]
        let _ = (title, body, kind);
    }
}

#[cfg(windows)]
mod imp {
    use std::mem::size_of;
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_ERROR, NIIF_INFO,
        NIIF_WARNING, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, NOTIFYICONDATAW_0,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
        GetSystemMetrics, HICON, HMENU, ICONINFO, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR,
        MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassExW, SM_CXSMICON,
        SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage,
        WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_NULL, WM_RBUTTONUP,
        WNDCLASSEXW, WS_EX_TOOLWINDOW,
    };

    use super::{Balloon, TrayEvent, TrayMenu};

    /// 通知图标在本窗口里的编号。
    const ICON_ID: u32 = 1;
    /// 托盘把鼠标消息发到这个自定义消息上。
    const CALLBACK_MESSAGE: u32 = WM_APP + 10;
    /// 主线程用它送菜单与气泡。
    const COMMAND_MESSAGE: u32 = WM_APP + 11;

    const ID_SETTINGS: usize = 1;
    const ID_RESET: usize = 2;
    const ID_PAUSE: usize = 3;
    const ID_AUTOSTART: usize = 4;
    const ID_LOGS: usize = 5;
    const ID_QUIT: usize = 6;
    const ID_PROFILE_BASE: usize = 100;

    /// 跨线程送进托盘线程的指令。
    enum Command {
        Menu(TrayMenu),
        Balloon {
            title: String,
            body: String,
            kind: Balloon,
        },
    }

    /// 托盘线程的状态，窗口过程通过它取菜单与发事件。
    struct State {
        menu: TrayMenu,
        events: Sender<TrayEvent>,
        wake: Arc<dyn Fn() + Send + Sync>,
    }

    static STATE: Mutex<Option<State>> = Mutex::new(None);

    /// 托盘线程的句柄。
    pub struct TrayHandle {
        window: usize,
        events: Receiver<TrayEvent>,
    }

    impl TrayHandle {
        pub fn events(&self) -> Vec<TrayEvent> {
            self.events.try_iter().collect()
        }

        pub fn update_menu(&self, menu: TrayMenu) {
            self.send(Command::Menu(menu));
        }

        pub fn balloon(&self, title: &str, body: &str, kind: Balloon) {
            self.send(Command::Balloon {
                title: title.to_owned(),
                body: body.to_owned(),
                kind,
            });
        }

        fn send(&self, command: Command) {
            let raw = Box::into_raw(Box::new(command));
            // SAFETY: 指针的内存由接收端 `Box::from_raw` 接走；发送失败时自己收回。
            let posted = unsafe {
                PostMessageW(
                    self.window as HWND,
                    COMMAND_MESSAGE,
                    0,
                    raw as isize,
                )
            };
            if posted == 0 {
                // 窗口已经销毁：把 Box 收回来，避免泄漏。
                unsafe { drop(Box::from_raw(raw)) };
            }
        }
    }

    impl Drop for TrayHandle {
        fn drop(&mut self) {
            // 让托盘线程把图标摘掉再退出。
            unsafe { PostMessageW(self.window as HWND, WM_CLOSE, 0, 0) };
        }
    }

    /// 起托盘线程，等它把图标挂上再返回。
    pub fn spawn(
        rgb: (u8, u8, u8),
        menu: TrayMenu,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Option<TrayHandle> {
        let (events, receiver) = channel();
        let (ready_sender, ready) = channel();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);

        std::thread::Builder::new()
            .name("droplite-tray".into())
            .spawn(move || run(rgb, menu, events, wake, ready_sender))
            .ok()?;

        match ready.recv_timeout(Duration::from_secs(5)) {
            Ok(Some(window)) => Some(TrayHandle {
                window,
                events: receiver,
            }),
            _ => None,
        }
    }

    fn run(
        rgb: (u8, u8, u8),
        menu: TrayMenu,
        events: Sender<TrayEvent>,
        wake: Arc<dyn Fn() + Send + Sync>,
        ready: Sender<Option<usize>>,
    ) {
        // SAFETY: 这里只调用 Win32；所有指针都在调用期间有效。
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let class_name = wide("DropLiteTrayWindow");
            let window_title = wide("DropLite");
            let window_class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(window_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance,
                hIcon: std::ptr::null_mut(),
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name.as_ptr(),
                hIconSm: std::ptr::null_mut(),
            };
            if RegisterClassExW(&window_class) == 0 {
                let _ = ready.send(None);
                return;
            }

            // 隐藏窗口：没有 WS_VISIBLE，只用来收托盘消息。
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class_name.as_ptr(),
                window_title.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            );
            if window.is_null() {
                let _ = ready.send(None);
                return;
            }

            {
                let mut guard = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                *guard = Some(State {
                    menu,
                    events,
                    wake,
                });
            }

            let tooltip = STATE
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .as_ref()
                .map(|state| state.menu.tooltip.clone())
                .unwrap_or_default();

            let size = GetSystemMetrics(SM_CXSMICON).max(8) as u32;
            let pixels = crate::brand::render(rgb.0, rgb.1, rgb.2, size);
            let icon = create_icon(&pixels, size as usize, size as usize);

            let mut data = notify_data(window, icon, &tooltip);
            if Shell_NotifyIconW(NIM_ADD, &data) == 0 {
                // 托盘不可用（例如资源管理器没起来）：别拖着应用。
                if !icon.is_null() {
                    DestroyIcon(icon);
                }
                *STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                DestroyWindow(window);
                let _ = ready.send(None);
                return;
            }

            let _ = ready.send(Some(window as usize));

            let mut message: MSG = std::mem::zeroed();
            while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }

            Shell_NotifyIconW(NIM_DELETE, &data);
            if !icon.is_null() {
                DestroyIcon(icon);
            }
            *STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        }
    }

    unsafe extern "system" fn window_proc(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let _ = wparam;
        match message {
            COMMAND_MESSAGE => {
                // SAFETY: 指针由 `TrayHandle::send` 用 `Box::into_raw` 传出，归这里所有。
                let command = unsafe { Box::from_raw(lparam as *mut Command) };
                match *command {
                    Command::Menu(menu) => update_menu(window, menu),
                    Command::Balloon {
                        ref title,
                        ref body,
                        kind,
                    } => show_balloon(window, title, body, kind),
                }
                0
            }
            CALLBACK_MESSAGE => {
                match (lparam as u32) & 0xFFFF {
                    WM_LBUTTONDBLCLK => dispatch(TrayEvent::DoubleClick),
                    WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(window),
                    _ => {}
                }
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }

    /// 把事件交给主线程并唤醒它。
    fn dispatch(event: TrayEvent) {
        let guard = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(state) = guard.as_ref() {
            let _ = state.events.send(event);
            (state.wake)();
        }
    }

    fn handle_command(id: usize) {
        let event = match id {
            ID_SETTINGS => Some(TrayEvent::ShowSettings),
            ID_RESET => Some(TrayEvent::ResetPositions),
            ID_PAUSE => Some(TrayEvent::TogglePause),
            ID_AUTOSTART => Some(TrayEvent::ToggleAutostart),
            ID_LOGS => Some(TrayEvent::OpenLogs),
            ID_QUIT => Some(TrayEvent::Quit),
            other if other >= ID_PROFILE_BASE => Some(TrayEvent::ToggleProfile(other - ID_PROFILE_BASE)),
            _ => None,
        };
        if let Some(event) = event {
            dispatch(event);
        }
    }

    /// 在光标处弹出右键菜单。
    fn show_menu(window: HWND) {
        let menu = {
            let guard = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            match guard.as_ref() {
                Some(state) => state.menu.clone(),
                None => return,
            }
        };

        // SAFETY: 菜单句柄在弹出期间有效，弹完立刻销毁。
        unsafe {
            let handle = build_menu(&menu);
            if handle.is_null() {
                return;
            }
            let mut point = POINT { x: 0, y: 0 };
            GetCursorPos(&mut point);
            // 不先抢一下前台，菜单点外面不会消失。
            SetForegroundWindow(window);
            let id = TrackPopupMenu(
                handle,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                0,
                window,
                std::ptr::null(),
            );
            PostMessageW(window, WM_NULL, 0, 0);
            DestroyMenu(handle);
            if id > 0 {
                handle_command(id as usize);
            }
        }
    }

    unsafe fn build_menu(menu: &TrayMenu) -> HMENU {
        let handle = unsafe { CreatePopupMenu() };
        if handle.is_null() {
            return handle;
        }

        unsafe { append(handle, MF_STRING, ID_SETTINGS, "打开设置…") };

        let profiles = unsafe { CreatePopupMenu() };
        if !profiles.is_null() {
            if menu.profiles.is_empty() {
                unsafe { append(profiles, MF_STRING | MF_GRAYED, 0, "（无）") };
            } else {
                for (index, (name, shown)) in menu.profiles.iter().enumerate() {
                    let flags = MF_STRING
                        | if *shown { MF_CHECKED } else { 0 };
                    unsafe { append(profiles, flags, ID_PROFILE_BASE + index, name) };
                }
            }
            unsafe { append_submenu(handle, profiles, "档案") };
        }

        unsafe {
            append(handle, MF_SEPARATOR, 0, "");
            append(handle, MF_STRING, ID_RESET, "重置图标位置");
            let pause = MF_STRING | if menu.paused { MF_CHECKED } else { 0 };
            append(handle, pause, ID_PAUSE, "暂停处理");
            let autostart = MF_STRING | if menu.autostart { MF_CHECKED } else { 0 };
            append(handle, autostart, ID_AUTOSTART, "开机自启");
            append(handle, MF_SEPARATOR, 0, "");
            append(handle, MF_STRING, ID_LOGS, "打开日志文件夹");
            append(handle, MF_STRING, ID_QUIT, "退出");
        }

        handle
    }

    unsafe fn append(handle: HMENU, flags: u32, id: usize, text: &str) {
        let text = wide(text);
        unsafe { AppendMenuW(handle, flags, id, text.as_ptr()) };
    }

    unsafe fn append_submenu(handle: HMENU, submenu: HMENU, text: &str) {
        let text = wide(text);
        unsafe { AppendMenuW(handle, MF_POPUP | MF_STRING, submenu as usize, text.as_ptr()) };
    }

    /// 换菜单内容（勾选状态）并更新悬停提示。
    fn update_menu(window: HWND, menu: TrayMenu) {
        let tooltip = menu.tooltip.clone();
        {
            let mut guard = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(state) = guard.as_mut() {
                state.menu = menu;
            }
        }
        let data = tip_data(window, &tooltip);
        // SAFETY: data 在调用期间有效。
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    fn show_balloon(window: HWND, title: &str, body: &str, kind: Balloon) {
        // SAFETY: 结构体与其中的字符串在调用期间有效。
        unsafe {
            let mut data: NOTIFYICONDATAW = std::mem::zeroed();
            data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            data.hWnd = window;
            data.uID = ICON_ID;
            data.uFlags = NIF_INFO;
            copy_wide(&mut data.szInfoTitle, title);
            copy_wide(&mut data.szInfo, body);
            data.dwInfoFlags = match kind {
                Balloon::Info => NIIF_INFO,
                Balloon::Warning => NIIF_WARNING,
                Balloon::Error => NIIF_ERROR,
            };
            data.Anonymous = NOTIFYICONDATAW_0 { uTimeout: 4000 };
            Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }

    unsafe fn notify_data(window: HWND, icon: HICON, tooltip: &str) -> NOTIFYICONDATAW {
        let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = window;
        data.uID = ICON_ID;
        data.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE;
        data.uCallbackMessage = CALLBACK_MESSAGE;
        data.hIcon = icon;
        copy_wide(&mut data.szTip, tooltip);
        data
    }

    fn tip_data(window: HWND, tooltip: &str) -> NOTIFYICONDATAW {
        // SAFETY: 全零的结构体是合法的 NOTIFYICONDATAW。
        let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = window;
        data.uID = ICON_ID;
        data.uFlags = NIF_TIP;
        copy_wide(&mut data.szTip, tooltip);
        data
    }

    fn copy_wide(target: &mut [u16], text: &str) {
        target.fill(0);
        let units: Vec<u16> = text.encode_utf16().collect();
        let count = units.len().min(target.len().saturating_sub(1));
        target[..count].copy_from_slice(&units[..count]);
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 把 RGBA 像素做成 HICON（32 位色 + 全透明掩码）。
    unsafe fn create_icon(pixels: &[u8], width: usize, height: usize) -> HICON {
        if width == 0 || height == 0 || pixels.len() < width * height * 4 {
            return std::ptr::null_mut();
        }

        let dc = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
        if dc.is_null() {
            return std::ptr::null_mut();
        }

        let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // 负数表示自上而下，跟我们给的像素顺序一致。
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };

        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let color = unsafe {
            CreateDIBSection(
                dc,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            )
        };
        if color.is_null() || bits.is_null() {
            unsafe { DeleteDC(dc) };
            return std::ptr::null_mut();
        }

        // RGBA -> BGRA
        let target = unsafe { std::slice::from_raw_parts_mut(bits as *mut u8, width * height * 4) };
        for (pixel, source) in target.chunks_exact_mut(4).zip(pixels.chunks_exact(4)) {
            pixel[0] = source[2];
            pixel[1] = source[1];
            pixel[2] = source[0];
            pixel[3] = source[3];
        }

        // 1 位掩码，按 DWORD 对齐，全 0 表示完全交给 alpha 通道。
        let mask_stride = (width.div_ceil(32)) * 4;
        let mask_bits = vec![0u8; mask_stride * height];
        let mask = unsafe {
            CreateBitmap(
                width as i32,
                height as i32,
                1,
                1,
                mask_bits.as_ptr() as *const std::ffi::c_void,
            )
        };

        let icon_info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = unsafe { CreateIconIndirect(&icon_info) };

        unsafe {
            DeleteObject(color);
            if !mask.is_null() {
                DeleteObject(mask);
            }
            DeleteDC(dc);
        }

        icon
    }
}
