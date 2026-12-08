//! 平台相关的系统调用：回收站、用默认程序打开。
//!
//! 托盘、开机自启、单实例等随后一并接进来。

use std::path::Path;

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

/// 用系统默认程序打开路径（文件、文件夹、网址都可以）。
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
