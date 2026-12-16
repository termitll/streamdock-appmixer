use crate::audio::AudioError;
use std::marker::PhantomData;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows::core::PWSTR;

/// Attaches to the parent console when running CLI flags (`--test-audio`, `--help`)
/// from a GUI-subsystem release executable.
pub fn attach_parent_console() {
    // SAFETY: `AttachConsole(ATTACH_PARENT_PROCESS)` is safe to invoke on Windows; if the
    // process already has a console or no parent console exists, it simply returns FALSE.
    let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

/// RAII guard for COM initialization on the dedicated audio worker thread.
/// Marked `!Send + !Sync` because COM apartment initialization is thread-affine.
pub struct ComGuard {
    _not_send_sync: PhantomData<*mut ()>,
}

impl ComGuard {
    pub fn new_mta() -> Result<Self, AudioError> {
        // SAFETY: `CoInitializeEx` with `None` reserved pointer and `COINIT_MULTITHREADED`
        // initializes the COM MTA for the current OS thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_err() {
            return Err(AudioError::ComInit(format!(
                "CoInitializeEx failed with HRESULT 0x{:08X}: {}",
                hr.0 as u32,
                hr.message()
            )));
        }
        Ok(Self {
            _not_send_sync: PhantomData,
        })
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        // SAFETY: Matches a successful `CoInitializeEx` call on the same OS thread.
        unsafe {
            CoUninitialize();
        }
    }
}

/// RAII wrapper for `PWSTR` strings allocated by COM (`CoTaskMemAlloc`), such as
/// `IAudioSessionControl::GetDisplayName`.
pub struct CoTaskMemString(pub PWSTR);

impl CoTaskMemString {
    pub fn to_string_lossy(&self) -> Option<String> {
        if self.0.is_null() {
            return None;
        }
        // SAFETY: `self.0` is a valid non-null NUL-terminated UTF-16 string returned by COM
        // and remains valid until `CoTaskMemFree` in `Drop`.
        let text = unsafe { self.0.to_string().ok()? };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    }
}

impl Drop for CoTaskMemString {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by COM task allocator and is freed at most once.
            unsafe {
                CoTaskMemFree(Some(self.0.0.cast()));
            }
            self.0 = PWSTR::null();
        }
    }
}

/// RAII wrapper for Win32 process handles opened with `OpenProcess`.
pub struct OwnedWinHandle(pub HANDLE);

impl Drop for OwnedWinHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is a valid owned Win32 handle returned by `OpenProcess`.
            let _ = unsafe { CloseHandle(self.0) };
            self.0 = HANDLE::default();
        }
    }
}
