use crate::audio::windows::com_guard::OwnedWinHandle;
use std::path::Path;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetForegroundWindow, GetWindowThreadProcessId,
};
use windows::core::{BOOL, PWSTR};

/// Resolves the lowercase executable filename (e.g., `"discord.exe"`) for a Win32 PID.
pub fn process_exe_name(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }

    // SAFETY: `OpenProcess` with `PROCESS_QUERY_LIMITED_INFORMATION` requests read-only
    // image path query rights for `pid`; handle is wrapped in `OwnedWinHandle` for `CloseHandle`.
    let raw_handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let handle = OwnedWinHandle(raw_handle);

    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;

    // SAFETY: `buf` is a writable UTF-16 buffer of `len` elements and `handle.0` is valid.
    unsafe {
        QueryFullProcessImageNameW(
            handle.0,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    }
    .ok()?;

    let full_path = String::from_utf16_lossy(&buf[..len as usize]);
    let file_name = Path::new(&full_path).file_name()?.to_str()?;
    let lower = file_name.trim().to_lowercase();
    if lower.is_empty() { None } else { Some(lower) }
}

/// Returns the lowercase executable filename of the process owning the current foreground window.
/// If the foreground window is a UWP host (`applicationframehost.exe`), inspects child windows
/// to locate the hosted app PID.
pub fn foreground_process_name() -> Option<String> {
    // SAFETY: `GetForegroundWindow` is thread-safe and returns either a valid `HWND` or null.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return None;
    }

    let mut pid: u32 = 0;
    // SAFETY: `hwnd` is non-null and `pid` points to stack storage for the output DWORD.
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return None;
    }

    let exe = process_exe_name(pid)?;
    if exe == "applicationframehost.exe"
        && let Some(child_pid) = find_hosted_uwp_pid(hwnd, pid)
        && let Some(child_exe) = process_exe_name(child_pid)
    {
        return Some(child_exe);
    }

    Some(exe)
}

struct ChildPidSearch {
    host_pid: u32,
    found_pid: Option<u32>,
}

fn find_hosted_uwp_pid(parent: HWND, host_pid: u32) -> Option<u32> {
    let mut state = ChildPidSearch {
        host_pid,
        found_pid: None,
    };
    let state_ptr = (&raw mut state) as isize;

    // SAFETY: `state` outlives `EnumChildWindows`, which executes synchronously on this thread
    // and passes `LPARAM(state_ptr)` only to `enum_child_cb`.
    unsafe {
        let _ = EnumChildWindows(Some(parent), Some(enum_child_cb), LPARAM(state_ptr));
    }

    state.found_pid
}

unsafe extern "system" fn enum_child_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let state_ptr = lparam.0 as *mut ChildPidSearch;
    if state_ptr.is_null() {
        return BOOL(0);
    }
    // SAFETY: `lparam` points to the live `ChildPidSearch` on the caller's stack.
    let state = unsafe { &mut *state_ptr };

    let mut child_pid: u32 = 0;
    // SAFETY: `hwnd` is provided by `EnumChildWindows` and `child_pid` is valid stack storage.
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut child_pid));
    }

    if child_pid != 0 && child_pid != state.host_pid {
        state.found_pid = Some(child_pid);
        return BOOL(0); // stop enumeration
    }

    BOOL(1)
}
