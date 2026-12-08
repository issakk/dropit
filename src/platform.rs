//! 平台相关的系统调用：回收站、默认程序打开、开机自启、单实例。
//!
//! 非 Windows 平台给出温和的降级（返回失败 / 不启用），保证代码仍能编译检查。

use std::path::Path;

// ---------------------------------------------------------------- 回收站 / 打开

/// 把一批路径移入回收站：整批一次 Shell 调用，可随时还原。
///
/// 返回 `true` 表示 Shell 报告成功且用户没有中途取消。
#[cfg(windows)]
pub fn recycle(paths: &[&Path]) -> bool {
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::UI::Shell::{
        SHFileOperationW, SHFILEOPSTRUCTW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI,
        FOF_SILENT, FO_DELETE,
    };

    if paths.is_empty() {
        return true;
    }

    // Shell 要的是「双 \0 结尾」的多字符串。
    let mut from: Vec<u16> = Vec::new();
    for path in paths {
        from.extend(path.as_os_str().encode_wide());
        from.push(0);
    }
    from.push(0);

    // SAFETY: 调用期间 `from` 一直有效，`pFrom` 以双 \0 结尾；
    // 结构体其余字段为零（无窗口句柄、无进度对话框），符合 API 要求。
    unsafe {
        let mut operation: SHFILEOPSTRUCTW = std::mem::zeroed();
        operation.wFunc = FO_DELETE;
        operation.pFrom = from.as_ptr();
        operation.fFlags =
            (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u16;
        let code = SHFileOperationW(&mut operation);
        code == 0 && operation.fAnyOperationsAborted == 0
    }
}

/// 非 Windows 平台没有回收站，交给调用方记失败。
#[cfg(not(windows))]
pub fn recycle(_paths: &[&Path]) -> bool {
    false
}

/// 用系统默认程序打开路径（文件、文件夹都可以）。
#[cfg(windows)]
pub fn open_path(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let target: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: `target` 以 \0 结尾且在调用期间有效；其余参数为默认值（空）。
    unsafe {
        let result = ShellExecuteW(
            std::ptr::null_mut(),
            std::ptr::null(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
        result as isize > 32
    }
}

/// 非 Windows 平台用 `xdg-open` 凑合打开。
#[cfg(not(windows))]
pub fn open_path(path: &Path) -> bool {
    std::process::Command::new("xdg-open")
        .arg(path)
        .spawn()
        .is_ok()
}

// ---------------------------------------------------------------- 单实例

/// 单实例守卫：进程结束或丢弃时释放。
pub struct SingleInstance {
    #[cfg(windows)]
    handle: *mut std::ffi::c_void,
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        #[cfg(windows)]
        if !self.handle.is_null() {
            // SAFETY: 句柄由 `CreateMutexW` 创建，只释放一次。
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.handle) };
        }
    }
}

/// 取得单实例锁；已有实例在运行时返回 `None`。
pub fn acquire_single_instance() -> Option<SingleInstance> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::CreateMutexW;

        let name: Vec<u16> = "Local\\DropLite.SingleInstance\0".encode_utf16().collect();
        // SAFETY: 名字以 \0 结尾；返回的句柄由 `SingleInstance` 负责关闭。
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
            if handle.is_null() {
                // 创建失败：不要因为单实例检查拦下整个程序。
                return Some(SingleInstance { handle });
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                windows_sys::Win32::Foundation::CloseHandle(handle);
                return None;
            }
            Some(SingleInstance { handle })
        }
    }
    #[cfg(not(windows))]
    {
        Some(SingleInstance {})
    }
}

// ---------------------------------------------------------------- 开机自启

/// 注册表里自启项的位置。
#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// 自启项的名字。
#[cfg(windows)]
const RUN_VALUE: &str = "DropLite";

/// 是否已经设置开机自启。
#[cfg(windows)]
pub fn autostart_enabled() -> bool {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegQueryValueExW, KEY_QUERY_VALUE,
    };

    let Some(key) = open_run_key(KEY_QUERY_VALUE) else {
        return false;
    };
    let name = wide(RUN_VALUE);
    let mut size: u32 = 0;
    // SAFETY: 只查询值是否存在；传空缓冲区时 API 会回填所需大小。
    let status = unsafe {
        RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    // SAFETY: key 来自 open_run_key。
    unsafe { RegCloseKey(key) };
    status == 0 && size > 2
}

/// 非 Windows 平台不支持开机自启。
#[cfg(not(windows))]
pub fn autostart_enabled() -> bool {
    false
}

/// 打开或关闭开机自启（写 HKCU 的 Run 项，值为带引号的可执行文件路径）。
#[cfg(windows)]
pub fn set_autostart(enabled: bool) {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegSetValueExW, HKEY, KEY_SET_VALUE, REG_SZ,
    };

    if enabled {
        let path = wide(RUN_KEY);
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: 路径以 \0 结尾；成功的句柄在下面关闭。
        let status = unsafe {
            RegCreateKeyExW(
                windows_sys::Win32::System::Registry::HKEY_CURRENT_USER,
                path.as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_SET_VALUE,
                std::ptr::null(),
                &mut key,
                std::ptr::null_mut(),
            )
        };
        if status != 0 || key.is_null() {
            return;
        }

        let executable = std::env::current_exe()
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        let value = wide(&format!("\"{executable}\""));
        let name = wide(RUN_VALUE);
        // SAFETY: 字符串在调用期间有效；REG_SZ 以 UTF-16 字节数计长。
        unsafe {
            RegSetValueExW(
                key,
                name.as_ptr(),
                0,
                REG_SZ,
                value.as_ptr() as *const u8,
                (value.len() * 2) as u32,
            );
            RegCloseKey(key);
        }
    } else if let Some(key) = open_run_key(KEY_SET_VALUE) {
        let name = wide(RUN_VALUE);
        // SAFETY: key 来自 open_run_key。
        unsafe {
            RegDeleteValueW(key, name.as_ptr());
            RegCloseKey(key);
        }
    }
}

/// 非 Windows 平台不支持开机自启。
#[cfg(not(windows))]
pub fn set_autostart(_enabled: bool) {}

#[cfg(windows)]
fn open_run_key(access: u32) -> Option<windows_sys::Win32::System::Registry::HKEY> {
    use windows_sys::Win32::System::Registry::{RegOpenKeyExW, HKEY, HKEY_CURRENT_USER};

    let path = wide(RUN_KEY);
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: 路径以 \0 结尾；成功时回填的句柄交给调用方关闭。
    let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, access, &mut key) };
    (status == 0 && !key.is_null()).then_some(key)
}

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

// ---------------------------------------------------------------- 提示框

/// 单实例冲突这类启动期提示：用系统消息框，不依赖界面已经跑起来。
#[cfg(windows)]
pub fn message_box(text: &str, title: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONINFORMATION, MB_OK,
    };

    let text: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: 两个字符串都以 \0 结尾，且在调用期间有效。
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

/// 非 Windows 平台把提示打到标准错误。
#[cfg(not(windows))]
pub fn message_box(text: &str, _title: &str) {
    eprintln!("{text}");
}

// ---------------------------------------------------------------- 拖动辅助

/// 屏幕上的鼠标位置（物理像素），拖动悬浮图标时用。
///
/// 拖动靠轮询这个：鼠标一旦滑出几十像素的小窗，窗口内的移动事件就没了，
/// 事件驱动地跟鼠标会「卡住不动」。
#[cfg(windows)]
pub fn cursor_position() -> Option<(f32, f32)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

    // SAFETY: `point` 是可写的局部变量，调用只写它。
    unsafe {
        let mut point = POINT { x: 0, y: 0 };
        (GetCursorPos(&mut point) != 0).then(|| (point.x as f32, point.y as f32))
    }
}

/// 非 Windows 平台没有全局鼠标位置。
#[cfg(not(windows))]
pub fn cursor_position() -> Option<(f32, f32)> {
    None
}

/// 左键是否还按着。
///
/// 拖动时没做鼠标捕获，松手消息可能落在别的窗口上，所以直接问按键状态。
#[cfg(windows)]
pub fn primary_button_down() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};

    // SAFETY: 只有整数参数，不涉及指针。最高位为 1 表示此刻按着。
    unsafe { GetAsyncKeyState(VK_LBUTTON as i32) < 0 }
}

/// 非 Windows 平台没有全局按键状态。
#[cfg(not(windows))]
pub fn primary_button_down() -> bool {
    false
}

// ---------------------------------------------------------------- 右键菜单

/// 系统右键菜单里的一项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEntry {
    /// 一条分隔线。
    Separator,
    /// 一行文字，可以带勾。
    Item {
        /// 调用方给这一项编的号（必须非 0），点中时 `popup_menu` 原样返回。
        id: usize,
        /// 显示的文字。
        label: String,
        /// 是否打勾。
        checked: bool,
    },
    /// 二级菜单。
    Submenu {
        /// 显示的文字。
        label: String,
        /// 子菜单里的条目。
        entries: Vec<MenuEntry>,
    },
}

/// 取窗口的原生句柄，给系统菜单当 owner（菜单要靠它定位和抢前台）。
#[cfg(windows)]
pub fn menu_owner(ui: &cpui::Ui<'_>) -> Option<isize> {
    use cpui::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let handle = ui.window_handle().ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(window) => Some(window.hwnd.get()),
        _ => None,
    }
}

/// 非 Windows 平台没有系统菜单。
#[cfg(not(windows))]
pub fn menu_owner(_ui: &cpui::Ui<'_>) -> Option<isize> {
    None
}

/// 在光标处弹出系统右键菜单，返回被点中的条目 `id`（取消时 `None`）。
///
/// 菜单是系统画的弹出窗，不受悬浮窗尺寸限制，点到外面会自己消失。
#[cfg(windows)]
pub fn popup_menu(owner: isize, entries: &[MenuEntry]) -> Option<usize> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreatePopupMenu, DestroyMenu, GetCursorPos, PostMessageW, SetForegroundWindow,
        TrackPopupMenu, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_NULL,
    };

    let owner = owner as *mut core::ffi::c_void;
    // SAFETY: 临时菜单句柄在弹出期间有效、用完立即销毁；文字缓冲在调用期间有效。
    unsafe {
        let handle = CreatePopupMenu();
        if handle.is_null() {
            return None;
        }
        append_entries(handle, entries);

        let mut point = POINT { x: 0, y: 0 };
        GetCursorPos(&mut point);
        // 不先把 owner 拉成前台，点菜单外面它不会消失。
        SetForegroundWindow(owner);
        let selected = TrackPopupMenu(
            handle,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            owner,
            std::ptr::null(),
        );
        PostMessageW(owner, WM_NULL, 0, 0);
        // 子菜单挂在父菜单上，这一步一并销毁。
        DestroyMenu(handle);
        // 0 表示菜单被取消。
        (selected > 0).then(|| selected as usize)
    }
}

/// 把一组条目追加到菜单上，子菜单递归建好后挂在父菜单下。
///
/// # Safety
/// `handle` 必须是有效的菜单句柄。
#[cfg(windows)]
unsafe fn append_entries(handle: *mut core::ffi::c_void, entries: &[MenuEntry]) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING,
    };

    for entry in entries {
        match entry {
            MenuEntry::Separator => {
                AppendMenuW(handle, MF_SEPARATOR, 0, std::ptr::null());
            }
            MenuEntry::Item { id, label, checked } => {
                let mut flags = MF_STRING;
                if *checked {
                    flags |= MF_CHECKED;
                }
                let text = wide(label);
                AppendMenuW(handle, flags, *id, text.as_ptr());
            }
            MenuEntry::Submenu { label, entries } => {
                let sub = CreatePopupMenu();
                if sub.is_null() {
                    continue;
                }
                append_entries(sub, entries);
                let text = wide(label);
                AppendMenuW(handle, MF_POPUP, sub as usize, text.as_ptr());
            }
        }
    }
}

/// NUL 结尾的宽字符，活到菜单条目追加完为止。
#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 非 Windows 平台不弹菜单。
#[cfg(not(windows))]
pub fn popup_menu(_owner: isize, _entries: &[MenuEntry]) -> Option<usize> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn second_instance_is_refused() {
        let first = acquire_single_instance();
        assert!(first.is_some(), "第一次应当拿到单实例锁");
        assert!(
            acquire_single_instance().is_none(),
            "同一进程里第二次也应当被拒绝"
        );
        drop(first);
    }

    #[test]
    fn opening_a_missing_path_fails_quietly() {
        assert!(!open_path(Path::new("Z:\\droplite-no-such-path\\x.txt")));
    }
}
