use crate::protocol::Result;
use std::{
    env,
    ffi::c_void,
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, HANDLE},
    Storage::FileSystem::{GetFileType, FILE_TYPE_DISK, FILE_TYPE_PIPE},
    System::{
        Console::{
            AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE,
            STD_OUTPUT_HANDLE,
        },
        Registry::{
            RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ,
            RRF_RT_REG_SZ,
        },
        Threading::CreateMutexW,
    },
    UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        MessageBoxW, SendMessageTimeoutW, MB_ICONERROR, MB_OK, SMTO_ABORTIFHUNG, WM_APP,
    },
};
pub const CLASS: &str = "LogiPlus.ControlPanel.v020";
pub const SHOW_WINDOW: u32 = WM_APP + 2;
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub struct Instance(HANDLE);
impl Instance {
    pub fn acquire() -> Result<Option<Self>> {
        // The Local namespace limits this singleton to the current Windows session.
        // Handles are closed on every path; no mutex ownership is needed for existence checks.
        unsafe {
            let h = CreateMutexW(null(), 0, wide("Local\\LogiPlus.HidWorker.v020").as_ptr());
            if h == 0 {
                return Err(format!("CreateMutexW: {}", GetLastError()));
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(h);
                return Ok(None);
            }
            Ok(Some(Self(h)))
        }
    }
    pub fn show_existing() -> Result<()> {
        let class = wide(CLASS);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            // The existing process may still be creating its top-level window.
            let hwnd = unsafe { FindWindowW(class.as_ptr(), null()) };
            if hwnd != 0 {
                let mut pid = 0;
                let mut result = 0usize;
                unsafe {
                    GetWindowThreadProcessId(hwnd, &mut pid);
                    if pid != 0 {
                        AllowSetForegroundWindow(pid);
                    }
                    if SendMessageTimeoutW(
                        hwnd,
                        SHOW_WINDOW,
                        0,
                        0,
                        SMTO_ABORTIFHUNG,
                        1000,
                        &mut result,
                    ) != 0
                        && IsWindowVisible(hwnd) != 0
                        && IsIconic(hwnd) == 0
                    {
                        return Ok(());
                    }
                }
                return Err("Logi+ is already running, but its control panel did not open. Close the existing instance (including watch/dry-run) and launch again.".into());
            }
            if Instant::now() >= deadline {
                return Err("Logi+ is already running without a control panel. Close the existing watch/dry-run or older Logi+ instance in Task Manager and launch again.".into());
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}
impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

pub fn attach_console() {
    // Keep redirected stdout/stderr if they were inherited from the invoking shell.
    unsafe {
        let handles = [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].map(|id| {
            let h = GetStdHandle(id);
            let ty = GetFileType(h);
            (id, h, ty)
        });
        AttachConsole(ATTACH_PARENT_PROCESS);
        for (id, h, ty) in handles {
            if ty == FILE_TYPE_DISK || ty == FILE_TYPE_PIPE {
                SetStdHandle(id, h);
            }
        }
    }
}
pub fn error_dialog(message: &str) {
    unsafe {
        MessageBoxW(
            0,
            wide(message).as_ptr(),
            wide("Logi+").as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}
const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const NAME: &str = "LogiPlus";
fn startup_command() -> Result<String> {
    let exe = env::current_exe().map_err(|e| e.to_string())?;
    Ok(format!("\"{}\" --background", exe.display()))
}
pub fn set_autostart(enabled: bool) -> Result<()> {
    let key = wide(RUN);
    let name = wide(NAME);
    let result = unsafe {
        if enabled {
            let value = wide(&startup_command()?);
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                value.as_ptr().cast::<c_void>(),
                (value.len() * 2) as u32,
            )
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr())
        }
    };
    if result == 0 || (!enabled && result == ERROR_FILE_NOT_FOUND) {
        Ok(())
    } else {
        Err(format!(
            "Unable to update current-user startup entry: {result}"
        ))
    }
}
pub fn autostart_status() -> Result<bool> {
    let mut bytes = 0u32;
    let key = wide(RUN);
    let name = wide(NAME);
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            &mut bytes,
        )
    };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(false);
    }
    if result != 0 || bytes > 65536 {
        return Err(format!("Cannot query startup entry: {result}"));
    }
    let mut data = vec![0u16; (bytes as usize).div_ceil(2)];
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            data.as_mut_ptr().cast::<c_void>(),
            &mut bytes,
        )
    };
    if result != 0 {
        return Err(format!("Cannot read startup entry: {result}"));
    }
    let actual = String::from_utf16_lossy(&data)
        .trim_end_matches('\0')
        .to_string();
    Ok(actual == startup_command()?)
}
