use crate::{
    config::Config,
    device::Candidate,
    logging::now,
    platform::{self, wide},
    protocol::Result,
    worker::{Command, Event, Snapshot, Worker},
};
use std::{cell::RefCell, path::PathBuf, ptr::null};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    Graphics::Gdi::{GetStockObject, COLOR_WINDOW, DEFAULT_GUI_FONT},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Shell::{
            ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP,
            NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_SELECT,
            NOTIFYICONDATAW, NOTIFYICON_VERSION_4,
        },
        WindowsAndMessaging::*,
    },
};
const TRAY_MSG: u32 = WM_APP + 1;
const NIN_KEYSELECT_MSG: u32 = NIN_SELECT + 1;
const TIMER: usize = 1;
const SCAN: u16 = 10;
const CAPTURE: u16 = 11;
const RECAPTURE: u16 = 12;
const FIX: u16 = 13;
const PAUSE: u16 = 14;
const SAVE: u16 = 15;
const RESET: u16 = 16;
const LOGS: u16 = 17;
const EXIT: u16 = 18;
const SHOW: u16 = 19;
const ABOUT: u16 = 20;
const STARTUP: u16 = 21;
const FIELDS: [&str; 12] = [
    "Resolution (captured/low/high)",
    "Poll (ms)",
    "Timeout (ms)",
    "Reconnect settle (ms)",
    "Retry count",
    "Retry interval (ms)",
    "Offline poll (ms)",
    "Log level",
    "Log size (MB)",
    "Log files",
    "Fast probe timeout (ms)",
    "Fast retry budget (ms)",
];
const CHECKS: [&str; 11] = [
    "Auto repair",
    "Force on reconnect",
    "Dry run (no writes)",
    "Start minimized",
    "Start with Windows",
    "Enable logs",
    "Notify failure",
    "Notify success",
    "Hybrid event-driven mode",
    "USB event notifications",
    "Unifying wireless events",
];

struct Ui {
    worker: Option<Worker>,
    path: PathBuf,
    hwnd: HWND,
    status: HWND,
    devices: HWND,
    edits: Vec<HWND>,
    checks: Vec<HWND>,
    candidates: Vec<Candidate>,
    config: Option<Config>,
    snapshot: Option<Snapshot>,
    message: String,
    tray: NOTIFYICONDATAW,
    has_tray: bool,
    tray_v4: bool,
    taskbar_created: u32,
    tray_retry_at: std::time::Instant,
    last_tray_report: Option<(bool, bool)>,
    smoke: bool,
    background: bool,
    settings_loaded: bool,
    smoke_passed: bool,
}
thread_local! { static UI:RefCell<Option<Ui>>=const { RefCell::new(None) }; }

fn text(hwnd: HWND, s: &str) {
    unsafe {
        SetWindowTextW(hwnd, wide(s).as_ptr());
    }
}
fn read(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd).clamp(0, 2048);
        let mut buf = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}
fn checked(hwnd: HWND) -> bool {
    unsafe { SendMessageW(hwnd, BM_GETCHECK, 0, 0) == 1 }
}
fn check(hwnd: HWND, value: bool) {
    unsafe {
        SendMessageW(hwnd, BM_SETCHECK, usize::from(value), 0);
    }
}
// Mirrors Win32 child-window coordinates and control identifiers.
#[allow(clippy::too_many_arguments)]
fn control(
    parent: HWND,
    class: &str,
    label: &str,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: u16,
) -> HWND {
    // Each UTF-16 buffer stays alive for the synchronous Win32 call.
    unsafe {
        let handle = CreateWindowExW(
            0,
            wide(class).as_ptr(),
            wide(label).as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            x,
            y,
            w,
            h,
            parent,
            id as isize,
            GetModuleHandleW(null()),
            null(),
        );
        if handle != 0 {
            SendMessageW(
                handle,
                WM_SETFONT,
                GetStockObject(DEFAULT_GUI_FONT) as usize,
                1,
            );
        }
        handle
    }
}
fn button(parent: HWND, label: &str, x: i32, y: i32, w: i32, id: u16) {
    control(
        parent,
        "BUTTON",
        label,
        WS_TABSTOP | BS_PUSHBUTTON as u32,
        x,
        y,
        w,
        29,
        id,
    );
}
fn label(parent: HWND, s: &str, x: i32, y: i32, w: i32, h: i32) -> HWND {
    control(parent, "STATIC", s, 0, x, y, w, h, 0)
}
fn confirm(hwnd: HWND, message: &str) -> bool {
    unsafe {
        MessageBoxW(
            hwnd,
            wide(message).as_ptr(),
            wide("Logi+ — confirmation").as_ptr(),
            MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
        ) == IDYES
    }
}
fn age(t: Option<u64>) -> String {
    t.map(|v| format!("{} s ago", now().saturating_sub(v)))
        .unwrap_or_else(|| "—".into())
}
fn show(hwnd: HWND) {
    unsafe {
        ShowWindow(hwnd, SW_RESTORE);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
    }
}
fn original_icon() -> isize {
    // Opaque high-contrast blue mouse on transparent background. CreateIcon
    // accepts a 32-bit BGRA XOR bitmap and a word-aligned AND mask.
    let rows: [u16; 16] = [
        0, 0x07e0, 0x0ff0, 0x1ff8, 0x1ff8, 0x1ff8, 0x1ff8, 0x1ff8, 0x1ff8, 0x1ff8, 0x1ff8, 0x1ff8,
        0x1ff8, 0x0ff0, 0x07e0, 0,
    ];
    let mut and = [0xffu8; 32];
    let mut xor = [0u8; 16 * 16 * 4];
    for (y, row) in rows.iter().enumerate() {
        for x in 0..16 {
            if row & (0x8000 >> x) != 0 {
                let offset = (y * 16 + x) * 4;
                let light = (x == 7 || x == 8) && (3..=7).contains(&y);
                xor[offset..offset + 4].copy_from_slice(if light {
                    &[255, 255, 255, 255]
                } else {
                    &[240, 140, 36, 255]
                });
                and[y * 2 + x / 8] &= !(0x80 >> (x % 8));
            }
        }
    }
    unsafe {
        CreateIcon(
            GetModuleHandleW(null()),
            16,
            16,
            1,
            32,
            and.as_ptr(),
            xor.as_ptr(),
        )
    }
}
fn add_tray(tray: &mut NOTIFYICONDATAW) -> (bool, bool) {
    tray.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    // SAFETY: HWND and icon live until the UI message loop is destroyed.
    unsafe {
        if Shell_NotifyIconW(NIM_ADD, tray) == 0 && Shell_NotifyIconW(NIM_MODIFY, tray) == 0 {
            return (false, false);
        }
        tray.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        (true, Shell_NotifyIconW(NIM_SETVERSION, tray) != 0)
    }
}
fn copy_wide(target: &mut [u16], value: &str) {
    target.fill(0);
    let value = wide(value);
    let n = value.len().min(target.len().saturating_sub(1));
    target[..n].copy_from_slice(&value[..n]);
}
impl Ui {
    fn send(&mut self, command: Command) {
        if self
            .worker
            .as_ref()
            .is_some_and(|w| w.tx.send(command).is_err())
        {
            self.message = "Worker unavailable".into();
            self.render();
        }
    }
    fn set_settings(&mut self, c: Config) {
        let values = [
            c.resolution.clone(),
            c.poll_ms.to_string(),
            c.timeout_ms.to_string(),
            c.settle_ms.to_string(),
            c.reconnect_retry_count.to_string(),
            c.reconnect_retry_interval_ms.to_string(),
            c.offline_poll_ms.to_string(),
            c.log_level.clone(),
            c.log_max_size_mb.to_string(),
            c.log_max_files.to_string(),
            c.event_probe_timeout_ms.to_string(),
            c.fast_retry_budget_ms.to_string(),
        ];
        for (hwnd, value) in self.edits.iter().zip(values) {
            text(*hwnd, &value);
        }
        let flags = [
            c.auto_repair_enabled,
            c.force_on_reconnect,
            c.dry_run,
            c.start_minimized,
            c.auto_start,
            c.log_enabled,
            c.notify_failure,
            c.notify_success,
            c.detection_mode == "hybrid",
            c.usb_event_enabled,
            c.hidpp_event_enabled,
        ];
        for (hwnd, value) in self.checks.iter().zip(flags) {
            check(*hwnd, value);
        }
        self.config = Some(c);
    }
    fn settings(&self) -> Result<Config> {
        let mut c = self
            .config
            .clone()
            .ok_or("Capture normal scrolling first")?;
        let val = |i: usize| read(self.edits[i]);
        let num = |i: usize| {
            val(i)
                .trim()
                .parse::<u64>()
                .map_err(|_| format!("Invalid {}", FIELDS[i]))
        };
        c.resolution = val(0).trim().to_lowercase();
        c.poll_ms = num(1)?;
        c.timeout_ms = num(2)?;
        c.settle_ms = num(3)?;
        c.reconnect_retry_count = u32::try_from(num(4)?).map_err(|_| "Retry count too large")?;
        c.reconnect_retry_interval_ms = num(5)?;
        c.offline_poll_ms = num(6)?;
        c.log_level = val(7).trim().to_uppercase();
        c.log_max_size_mb = num(8)?;
        c.log_max_files = u32::try_from(num(9)?).map_err(|_| "Log file count too large")?;
        c.auto_repair_enabled = checked(self.checks[0]);
        c.force_on_reconnect = checked(self.checks[1]);
        c.dry_run = checked(self.checks[2]);
        c.start_minimized = checked(self.checks[3]);
        c.auto_start = checked(self.checks[4]);
        c.log_enabled = checked(self.checks[5]);
        c.notify_failure = checked(self.checks[6]);
        c.notify_success = checked(self.checks[7]);
        c.detection_mode = if checked(self.checks[8]) {
            "hybrid"
        } else {
            "polling"
        }
        .into();
        c.usb_event_enabled = checked(self.checks[9]);
        c.hidpp_event_enabled = checked(self.checks[10]);
        c.event_probe_timeout_ms = num(10)?;
        c.fast_retry_budget_ms = num(11)?;
        c.validate()?;
        Ok(c)
    }
    fn render(&mut self) {
        if unsafe { IsWindowVisible(self.hwnd) } == 0 {
            return;
        }
        let info = if let Some(s) = &self.snapshot {
            let device = match &s.config {
                Some(c) => format!(
                    "{} / PID {:04X} / slot {} / HID++ {} / Feature 0x2121",
                    match c.receiver_pid {
                        0xc52b | 0xc532 => "Unifying",
                        0xc548 => "Bolt",
                        _ => "Logitech",
                    },
                    c.receiver_pid,
                    c.slot,
                    c.hid_version.as_deref().unwrap_or("unknown")
                ),
                None => "No bound device — scan, select and capture".into(),
            };
            let desired = s.config.as_ref().and_then(|c| c.validate().ok());
            format!("{device}\r\nState: {:?}   Online: {}   Current / target: {:?} / {:?}\r\nUptime: {} s    Connected: {}    Last repair: {}\r\nSuccessful writes: {}   Failed writes: {}   Startup valid: {:?}\r\n{}",
                s.monitor.phase,s.monitor.online,s.monitor.current,desired,now().saturating_sub(s.started),age(s.monitor.last_connection),age(s.monitor.last_repair),
                s.monitor.successes,s.monitor.failed_writes,s.startup_ok,format_args!("{}\r\nTray: {} | {}", self.message, if self.has_tray { "registered (may be in overflow)" } else { "not registered" }, s.detection))
        } else {
            self.message.clone()
        };
        text(self.status, &info);
    }
    fn update_tray(&mut self) {
        if !self.has_tray {
            return;
        }
        let state = self
            .snapshot
            .as_ref()
            .map(|s| format!("Logi+ — {:?}", s.monitor.phase))
            .unwrap_or_else(|| "Logi+ — initializing".into());
        copy_wide(&mut self.tray.szTip, &state);
        self.tray.uFlags = NIF_TIP | NIF_SHOWTIP;
        unsafe {
            if Shell_NotifyIconW(NIM_MODIFY, &self.tray) == 0 {
                self.has_tray = false;
            }
        }
    }
    fn restore_tray(&mut self) {
        let (ok, v4) = add_tray(&mut self.tray);
        self.has_tray = ok;
        self.tray_v4 = v4;
        self.report_tray();
        self.tray_retry_at = std::time::Instant::now() + std::time::Duration::from_secs(2);
        if !ok && unsafe { IsWindowVisible(self.hwnd) } == 0 {
            show(self.hwnd);
        }
    }
    fn report_tray(&mut self) {
        let status = (self.has_tray, self.tray_v4);
        if self.last_tray_report != Some(status) {
            self.last_tray_report = Some(status);
            self.send(Command::TrayStatus {
                registered: status.0,
                version4: status.1,
            });
        }
    }
    fn tick(&mut self) {
        if self.smoke {
            // Verify actual window visibility and reopen through the same public
            // message used by the duplicate-instance path. No HID access.
            unsafe {
                let visible = IsWindowVisible(self.hwnd) != 0 && IsIconic(self.hwnd) == 0;
                ShowWindow(self.hwnd, SW_HIDE);
                let hidden = IsWindowVisible(self.hwnd) == 0;
                SendMessageW(self.hwnd, platform::SHOW_WINDOW, 0, 0);
                self.smoke_passed = visible
                    && hidden
                    && IsWindowVisible(self.hwnd) != 0
                    && IsIconic(self.hwnd) == 0;
                DestroyWindow(self.hwnd);
            }
            return;
        }
        self.report_tray();
        if !self.has_tray && std::time::Instant::now() >= self.tray_retry_at {
            self.restore_tray();
        }
        loop {
            let event = self.worker.as_ref().and_then(|w| w.rx.try_recv().ok());
            match event {
                Some(Event::Settings(c, initial)) => {
                    let visible = !c.start_minimized;
                    self.set_settings(*c);
                    if initial
                        && !self.settings_loaded
                        && (!self.background || visible || !self.has_tray)
                    {
                        show(self.hwnd);
                    }
                    self.settings_loaded = true;
                }
                Some(Event::Devices(devices)) => {
                    self.candidates = devices;
                    unsafe {
                        SendMessageW(self.devices, CB_RESETCONTENT, 0, 0);
                        for c in &self.candidates {
                            SendMessageW(
                                self.devices,
                                CB_ADDSTRING,
                                0,
                                wide(&c.label()).as_ptr() as isize,
                            );
                        }
                        if self.candidates.len() == 1 {
                            SendMessageW(self.devices, CB_SETCURSEL, 0, 0);
                        }
                    }
                    if self.config.is_none() {
                        show(self.hwnd);
                    }
                }
                Some(Event::State(s)) => {
                    if self.message != s.message {
                        self.message = s.message.clone();
                    }
                    let changed = self.snapshot.as_ref().map(|old| old.monitor.phase)
                        != Some(s.monitor.phase);
                    self.snapshot = Some(*s);
                    if changed {
                        self.update_tray();
                    }
                }
                Some(Event::Message(s)) => {
                    self.message = s;
                    show(self.hwnd);
                }
                Some(Event::Notice(s)) => {
                    if self.has_tray {
                        self.tray.uFlags = NIF_INFO;
                        self.tray.dwInfoFlags = NIIF_INFO;
                        copy_wide(&mut self.tray.szInfoTitle, "Logi+");
                        copy_wide(&mut self.tray.szInfo, &s);
                        unsafe {
                            Shell_NotifyIconW(NIM_MODIFY, &self.tray);
                        }
                    }
                }
                Some(Event::Stopped) => {
                    self.message = "Worker stopped".into();
                    show(self.hwnd);
                }
                None => break,
            }
        }
        self.render();
    }
    fn action(&mut self, id: u16) {
        match id {
            SCAN => self.send(Command::Scan),
            CAPTURE => {
                let i = unsafe { SendMessageW(self.devices, CB_GETCURSEL, 0, 0) };
                if i >= 0 {
                    if let Some(c) = self.candidates.get(i as usize).cloned() {
                        if confirm(self.hwnd,&format!("{}\nIs scrolling on Windows NORMAL now? This will replace the saved baseline.",c.label())){
                            self.send(Command::Capture(c));
                        }
                    }
                } else {
                    self.message = "Scan and select a supported device first".into();
                }
            }
            RECAPTURE => {
                if self.config.is_some()
                    && confirm(
                        self.hwnd,
                        "Is scrolling on Windows NORMAL now? Replace the saved baseline?",
                    )
                {
                    self.send(Command::Recapture);
                }
            }
            FIX => self.send(Command::Fix),
            PAUSE => self.send(Command::Pause),
            SAVE => match self.settings() {
                Ok(c) => self.send(Command::Save(Box::new(c))),
                Err(e) => {
                    self.message = e;
                }
            },
            RESET => {
                if let Some(c) = &self.config {
                    let defaults = c.defaults_preserving_binding();
                    self.set_settings(defaults);
                    self.message = "Defaults staged; click Save settings to apply".into();
                }
            }
            STARTUP => {
                if let Some(mut c) = self.config.clone() {
                    c.auto_start = !c.auto_start;
                    self.send(Command::Save(Box::new(c)));
                }
            }
            LOGS => {
                let dir = self
                    .path
                    .parent()
                    .unwrap_or_else(|| std::path::Path::new("."))
                    .join("logs");
                if let Err(e) = std::fs::create_dir_all(&dir) {
                    self.message = e.to_string();
                } else {
                    unsafe {
                        ShellExecuteW(
                            self.hwnd,
                            wide("open").as_ptr(),
                            wide(&dir.to_string_lossy()).as_ptr(),
                            null(),
                            null(),
                            SW_SHOWNORMAL,
                        );
                    }
                }
            }
            SHOW => show(self.hwnd),
            ABOUT => unsafe {
                MessageBoxW(
                    self.hwnd,
                    wide(concat!(
                        "Logi+ ",
                        env!("CARGO_PKG_VERSION"),
                        "\nPortable, offline HID++ wheel recovery."
                    ))
                    .as_ptr(),
                    wide("About Logi+").as_ptr(),
                    MB_OK | MB_ICONINFORMATION,
                );
            },
            EXIT => unsafe {
                DestroyWindow(self.hwnd);
            },
            _ => {}
        }
        self.render();
    }
    fn menu(&mut self) {
        unsafe {
            let menu = CreatePopupMenu();
            if menu == 0 {
                return;
            }
            let state = self
                .snapshot
                .as_ref()
                .map(|s| format!("Status: {:?}", s.monitor.phase))
                .unwrap_or_else(|| "Initializing".into());
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, wide(&state).as_ptr());
            for (id, title) in [
                (SHOW, "Open control panel"),
                (FIX, "Repair now"),
                (SCAN, "Scan devices"),
                (
                    PAUSE,
                    if self.config.as_ref().is_some_and(|c| c.auto_repair_enabled) {
                        "Pause automatic repair"
                    } else {
                        "Resume automatic repair"
                    },
                ),
                (STARTUP, "Toggle start with Windows"),
                (LOGS, "Open logs"),
                (ABOUT, "About"),
                (EXIT, "Exit"),
            ] {
                AppendMenuW(menu, MF_STRING, id as usize, wide(title).as_ptr());
            }
            let mut point: POINT = std::mem::zeroed();
            GetCursorPos(&mut point);
            SetForegroundWindow(self.hwnd);
            let id = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                0,
                self.hwnd,
                null(),
            );
            DestroyMenu(menu);
            PostMessageW(self.hwnd, WM_NULL, 0, 0);
            if id != 0 {
                self.action(id as u16);
            }
        }
    }
}
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_DESTROY {
        PostQuitMessage(0);
        return 0;
    }
    if msg == platform::SHOW_WINDOW {
        show(hwnd);
        return 0;
    }
    let handled = UI.with(|slot| {
        let Ok(mut state) = slot.try_borrow_mut() else {
            return false;
        };
        let Some(ui) = state.as_mut() else {
            return false;
        };
        if msg != 0 && msg == ui.taskbar_created {
            ui.has_tray = false;
            ui.restore_tray();
            return true;
        }
        match msg {
            WM_CLOSE => {
                if ui.has_tray {
                    ShowWindow(hwnd, SW_HIDE);
                } else {
                    ShowWindow(hwnd, SW_MINIMIZE);
                }
                true
            }
            WM_TIMER if w == TIMER => {
                ui.tick();
                true
            }
            WM_COMMAND => {
                ui.action((w & 0xffff) as u16);
                true
            }
            TRAY_MSG => {
                let code = if ui.tray_v4 {
                    (l as u32) & 0xffff
                } else {
                    l as u32
                };
                match code {
                    WM_LBUTTONDBLCLK | NIN_SELECT | NIN_KEYSELECT_MSG => show(hwnd),
                    WM_CONTEXTMENU => ui.menu(),
                    WM_RBUTTONUP if !ui.tray_v4 => ui.menu(),
                    _ => {}
                }
                true
            }
            _ => false,
        }
    });
    if handled {
        0
    } else {
        DefWindowProcW(hwnd, msg, w, l)
    }
}
pub fn run(path: PathBuf, smoke: bool, background: bool) -> Result<()> {
    // Window and child controls are only accessed from this GUI thread. Worker
    // communicates via owned channel messages; no HID or file operations in callbacks.
    unsafe {
        let instance = GetModuleHandleW(null());
        let name = wide(platform::CLASS);
        let owned_icon = original_icon();
        let icon = if owned_icon != 0 {
            owned_icon
        } else {
            LoadIconW(0, IDI_APPLICATION)
        };
        let taskbar_created = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: icon,
            hCursor: LoadCursorW(0, IDC_ARROW),
            hbrBackground: (COLOR_WINDOW + 1) as isize,
            lpszMenuName: null(),
            lpszClassName: name.as_ptr(),
        };
        if RegisterClassW(&class) == 0 {
            if owned_icon != 0 {
                DestroyIcon(owned_icon);
            }
            return Err("RegisterClassW failed".into());
        }
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            name.as_ptr(),
            wide("Logi+ — Wheel Recovery").as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            740,
            770,
            0,
            0,
            instance,
            null(),
        );
        if hwnd == 0 {
            if owned_icon != 0 {
                DestroyIcon(owned_icon);
            }
            return Err("CreateWindowExW failed".into());
        }
        label(hwnd, "Device and runtime status", 15, 12, 690, 20);
        let status = label(hwnd, "Initializing...", 15, 36, 690, 112);
        label(hwnd, "Supported devices (read only)", 15, 151, 240, 20);
        let devices = control(
            hwnd,
            "COMBOBOX",
            "",
            WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
            15,
            175,
            690,
            150,
            101,
        );
        button(hwnd, "Scan", 15, 208, 85, SCAN);
        button(hwnd, "Capture normal", 106, 208, 130, CAPTURE);
        button(hwnd, "Recapture", 242, 208, 105, RECAPTURE);
        button(hwnd, "Repair now", 353, 208, 105, FIX);
        button(hwnd, "Pause / resume", 464, 208, 120, PAUSE);
        button(hwnd, "Logs", 590, 208, 115, LOGS);
        label(
            hwnd,
            "Settings — changes apply only after Save",
            15,
            251,
            690,
            22,
        );
        let mut edits = Vec::new();
        for (i, field) in FIELDS.iter().enumerate() {
            let col = (i / 6) as i32;
            let row = (i % 6) as i32;
            let x = 15 + col * 350;
            let y = 278 + row * 31;
            label(hwnd, field, x, y + 4, 208, 22);
            edits.push(control(
                hwnd,
                "EDIT",
                "",
                WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32,
                x + 210,
                y,
                125,
                24,
                200 + i as u16,
            ));
        }
        let mut checks = Vec::new();
        for (i, title) in CHECKS.iter().enumerate() {
            let col = (i % 2) as i32;
            let row = (i / 2) as i32;
            checks.push(control(
                hwnd,
                "BUTTON",
                title,
                WS_TABSTOP | BS_AUTOCHECKBOX as u32,
                15 + col * 350,
                466 + row * 25,
                330,
                26,
                300 + i as u16,
            ));
        }
        button(hwnd, "Save settings", 15, 625, 150, SAVE);
        button(hwnd, "Reset defaults", 175, 625, 150, RESET);
        button(hwnd, "About", 335, 625, 100, ABOUT);
        button(hwnd, "Exit", 585, 625, 120, EXIT);
        label(
            hwnd,
            "Close hides to tray, or minimizes if tray is unavailable. Exit stops monitoring.",
            15,
            668,
            690,
            25,
        );
        if status == 0 || devices == 0 || edits.contains(&0) || checks.contains(&0) {
            DestroyWindow(hwnd);
            if owned_icon != 0 {
                DestroyIcon(owned_icon);
            }
            return Err("Unable to create GUI controls".into());
        }
        let mut tray: NOTIFYICONDATAW = std::mem::zeroed();
        tray.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        tray.hWnd = hwnd;
        tray.uID = 1;
        tray.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        tray.uCallbackMessage = TRAY_MSG;
        // Avoid custom bitmap transparency/format ambiguity on Windows 11 Shell.
        // The custom mouse icon remains the window icon; stock icon is shared.
        tray.hIcon = LoadIconW(0, IDI_APPLICATION);
        if tray.hIcon == 0 {
            tray.hIcon = icon;
        }
        copy_wide(&mut tray.szTip, "Logi+");
        let (has_tray, tray_v4) = add_tray(&mut tray);
        let initial_visible = !background || !path.exists();
        let worker = if smoke {
            None
        } else {
            match Worker::start(path.clone(), false, false) {
                Ok(w) => Some(w),
                Err(e) => {
                    if has_tray {
                        Shell_NotifyIconW(NIM_DELETE, &tray);
                    }
                    DestroyWindow(hwnd);
                    if owned_icon != 0 {
                        DestroyIcon(owned_icon);
                    }
                    return Err(e);
                }
            }
        };
        UI.with(|s| {
            *s.borrow_mut() = Some(Ui {
                worker,
                path,
                hwnd,
                status,
                devices,
                edits,
                checks,
                candidates: Vec::new(),
                config: None,
                snapshot: None,
                message: "Initializing...".into(),
                tray,
                has_tray,
                tray_v4,
                taskbar_created,
                tray_retry_at: std::time::Instant::now() + std::time::Duration::from_secs(2),
                last_tray_report: None,
                smoke,
                background,
                settings_loaded: false,
                smoke_passed: false,
            })
        });
        if smoke || initial_visible || !has_tray {
            show(hwnd);
        }
        let timer_failed = SetTimer(hwnd, TIMER, if smoke { 100 } else { 250 }, None) == 0;
        if timer_failed {
            DestroyWindow(hwnd);
        }
        let mut msg: MSG = std::mem::zeroed();
        let result = loop {
            let result = GetMessageW(&mut msg, 0, 0, 0);
            if result <= 0 {
                break result;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        };
        let smoke_passed = UI.with(|slot| {
            if let Some(mut ui) = slot.borrow_mut().take() {
                if ui.has_tray {
                    Shell_NotifyIconW(NIM_DELETE, &ui.tray);
                }
                if let Some(worker) = ui.worker.as_mut() {
                    worker.stop();
                }
                ui.smoke_passed
            } else {
                false
            }
        });
        if owned_icon != 0 {
            DestroyIcon(owned_icon);
        }
        if timer_failed {
            Err("Unable to initialize GUI timer".into())
        } else if smoke && !smoke_passed {
            Err("GUI smoke failed: show, hide or reopen did not work".into())
        } else if result < 0 {
            Err("Windows message loop failed".into())
        } else {
            Ok(())
        }
    }
}
