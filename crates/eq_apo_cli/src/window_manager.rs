use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Duration;
use windows::core::HRESULT;
use windows::Win32::Foundation::{CloseHandle, BOOL, HANDLE, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    GetCurrentThreadId, OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_TERMINATE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetClassNameW, GetForegroundWindow,
    GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible, IsZoomed,
    LoadImageW, PostMessageW, SendMessageW, SetForegroundWindow, SetWindowPos, ShowWindow,
    IMAGE_ICON, LR_LOADFROMFILE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW,
    WM_CLOSE, WM_SETICON,
};

#[link(name = "user32")]
extern "system" {
    fn AttachThreadInput(id_attach: u32, id_attach_to: u32, f_attach: BOOL) -> BOOL;
    fn SetClassLongPtrW(hwnd: HWND, n_index: i32, dw_new_long: isize) -> usize;
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryInformationProcess(
        process_handle: HANDLE,
        process_information_class: u32,
        process_information: *mut std::ffi::c_void,
        process_information_length: u32,
        return_length: *mut u32,
    ) -> i32;
}

#[repr(C)]
struct NtUnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *mut u16,
}

static STORED_APP_HWND: AtomicIsize = AtomicIsize::new(0);

pub fn set_stored_app_hwnd(hwnd: HWND) {
    STORED_APP_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
}

pub fn get_app_hwnd() -> Option<HWND> {
    let val = STORED_APP_HWND.load(Ordering::SeqCst);
    if val != 0 {
        let hwnd = HWND(val as *mut _);
        unsafe {
            if IsWindow(hwnd).as_bool() {
                return Some(hwnd);
            }
        }
    }
    None
}

pub fn find_app_window() -> Option<HWND> {
    if let Some(hwnd) = get_app_hwnd() {
        return Some(hwnd);
    }
    unsafe {
        let mut target_hwnd: HWND = HWND(std::ptr::null_mut());

        unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
            if !IsWindowVisible(hwnd).as_bool() {
                return BOOL(1);
            }
            let mut buf = [0u16; 256];
            let len = GetWindowTextW(hwnd, &mut buf);
            if len >= 18 {
                let title = String::from_utf16_lossy(&buf[..len as usize]);
                if title.contains("Equalizer FD CRAFT") {
                    let mut class_buf = [0u16; 128];
                    let class_len = GetClassNameW(hwnd, &mut class_buf);
                    if class_len > 0 {
                        let class_name = String::from_utf16_lossy(&class_buf[..class_len as usize]);
                        if class_name.starts_with("WindowsForms") || class_name.contains("Tray") {
                            return BOOL(1);
                        }
                    }
                    let out_ptr = lparam.0 as *mut HWND;
                    *out_ptr = hwnd;
                    return BOOL(0); // Stop enumerating
                }
            }
            BOOL(1)
        }

        let _ = EnumWindows(
            Some(enum_proc),
            LPARAM(&mut target_hwnd as *mut _ as isize),
        );

        if !target_hwnd.0.is_null() {
            set_stored_app_hwnd(target_hwnd);
            Some(target_hwnd)
        } else {
            None
        }
    }
}

#[link(name = "dwmapi")]
extern "system" {
    fn DwmSetWindowAttribute(
        hwnd: HWND,
        dw_attribute: u32,
        pv_attribute: *const std::ffi::c_void,
        cb_attribute: u32,
    ) -> HRESULT;
}

pub fn make_window_frameless(hwnd: HWND) {
    unsafe {
        // 1. Force light gray titlebar color (#F0F0F0) and dark text (#222222) via DWM
        let caption_color: u32 = 0x00F0F0F0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            35, // DWMWA_CAPTION_COLOR
            &caption_color as *const u32 as *const std::ffi::c_void,
            4,
        );

        let text_color: u32 = 0x00222222;
        let _ = DwmSetWindowAttribute(
            hwnd,
            36, // DWMWA_TEXT_COLOR
            &text_color as *const u32 as *const std::ffi::c_void,
            4,
        );

        let dark_mode: u32 = 0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            20, // DWMWA_USE_IMMERSIVE_DARK_MODE
            &dark_mode as *const u32 as *const std::ffi::c_void,
            4,
        );

        // 2. Set custom app icon directly on the window and taskbar
        let candidate_paths = [
            std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("EqualizerFD-Craft.ico"))),
            std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("icon.ico"))),
            Some(std::path::PathBuf::from("EqualizerFD-Craft.ico")),
            Some(std::path::PathBuf::from("icon.ico")),
        ];

        for opt_path in candidate_paths.into_iter().flatten() {
            if opt_path.exists() {
                let wide: Vec<u16> = opt_path.to_string_lossy().encode_utf16().chain(Some(0)).collect();
                let handle_small = LoadImageW(
                    None,
                    windows::core::PCWSTR(wide.as_ptr()),
                    IMAGE_ICON,
                    16,
                    16,
                    LR_LOADFROMFILE,
                );
                let handle_large = LoadImageW(
                    None,
                    windows::core::PCWSTR(wide.as_ptr()),
                    IMAGE_ICON,
                    32,
                    32,
                    LR_LOADFROMFILE,
                );
                if let Ok(hs) = handle_small {
                    if !hs.is_invalid() {
                        let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(0), LPARAM(hs.0 as isize));
                        let _ = SetClassLongPtrW(hwnd, -34, hs.0 as isize); // GCLP_HICONSM
                    }
                }
                if let Ok(hl) = handle_large {
                    if !hl.is_invalid() {
                        let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(1), LPARAM(hl.0 as isize));
                        let _ = SetClassLongPtrW(hwnd, -14, hl.0 as isize); // GCLP_HICON
                    }
                }
                break;
            }
        }
    }
}

pub fn move_window_by(dx: i32, dy: i32) {
    if let Some(hwnd) = find_app_window() {
        unsafe {
            let mut rect = RECT::default();
            if GetWindowRect(hwnd, &mut rect).is_ok() {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    rect.left + dx,
                    rect.top + dy,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
    }
}

pub fn focus_existing_window() -> bool {
    if let Some(hwnd) = find_app_window() {
        unsafe {
            // 1. Un-hide and restore window
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetWindowPos(
                hwnd,
                HWND(std::ptr::null_mut()),
                0, 0, 0, 0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );

            // 2. Bypass Windows foreground restriction via thread input attachment
            let fg = GetForegroundWindow();
            let fg_thread = GetWindowThreadProcessId(fg, None);
            let cur_thread = GetCurrentThreadId();
            if fg_thread != cur_thread && fg_thread != 0 {
                let _ = AttachThreadInput(cur_thread, fg_thread, BOOL(1));
            }
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            if fg_thread != cur_thread && fg_thread != 0 {
                let _ = AttachThreadInput(cur_thread, fg_thread, BOOL(0));
            }
        }
        true
    } else {
        false
    }
}

pub fn hide_window() {
    if let Some(hwnd) = find_app_window() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

pub fn minimize_window() {
    if let Some(hwnd) = find_app_window() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
        }
    }
}

pub fn toggle_maximize_window() {
    if let Some(hwnd) = find_app_window() {
        unsafe {
            if IsZoomed(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            }
        }
    }
}

pub fn close_window() {
    crate::shutdown_application();
}

fn get_process_command_line(handle: HANDLE) -> Option<String> {
    const PROCESS_COMMAND_LINE_INFO: u32 = 60;
    let mut buf_size: u32 = 2048;
    let mut buf = vec![0u8; buf_size as usize];
    let mut ret_len: u32 = 0;

    unsafe {
        let mut status = NtQueryInformationProcess(
            handle,
            PROCESS_COMMAND_LINE_INFO,
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            buf_size,
            &mut ret_len,
        );
        // STATUS_INFO_LENGTH_MISMATCH (0xC0000004) or STATUS_BUFFER_TOO_SMALL (0xC0000023)
        if (status == -1073741820 || status == -1073741789) && ret_len > buf_size {
            buf_size = ret_len;
            buf.resize(buf_size as usize, 0);
            status = NtQueryInformationProcess(
                handle,
                PROCESS_COMMAND_LINE_INFO,
                buf.as_mut_ptr() as *mut std::ffi::c_void,
                buf_size,
                &mut ret_len,
            );
        }
        if status >= 0 && buf.len() >= std::mem::size_of::<NtUnicodeString>() {
            let us = &*(buf.as_ptr() as *const NtUnicodeString);
            if !us.buffer.is_null() && us.length > 0 {
                let char_len = (us.length / 2) as usize;
                let slice = std::slice::from_raw_parts(us.buffer, char_len);
                return Some(String::from_utf16_lossy(slice));
            }
        }
    }
    None
}

pub fn kill_app_browser_processes() {
    if let Some(hwnd) = find_app_window() {
        unsafe {
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }

    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let end = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                let exe_name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                if exe_name.eq_ignore_ascii_case("msedge.exe") || exe_name.eq_ignore_ascii_case("chrome.exe") {
                    if let Ok(proc_handle) = OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                        false,
                        entry.th32ProcessID,
                    ) {
                        if let Some(cmd_line) = get_process_command_line(proc_handle) {
                            if cmd_line.to_ascii_lowercase().contains(r"equalizerfdcraft\profile") {
                                let _ = TerminateProcess(proc_handle, 0);
                            }
                        }
                        let _ = CloseHandle(proc_handle);
                    }
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
}

pub fn wait_for_window_and_monitor() {
    let mut last_hwnd: Option<HWND> = None;
    let mut idle_polls = 0u32;
    loop {
        if let Some(hwnd) = find_app_window() {
            idle_polls = 0;
            if last_hwnd != Some(hwnd) {
                make_window_frameless(hwnd);
                last_hwnd = Some(hwnd);
                set_stored_app_hwnd(hwnd);
            }
            std::thread::sleep(Duration::from_millis(750));
        } else {
            idle_polls = idle_polls.saturating_add(1);
            let sleep_ms = if idle_polls < 10 { 400 } else { 1500 };
            std::thread::sleep(Duration::from_millis(sleep_ms));
        }
    }
}

