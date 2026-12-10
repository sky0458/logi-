# Changelog

## 0.2.2 — Windows desktop accessibility hotfix

- Manual launch always opens the panel; background startup is explicit.
- Duplicate launch verifies existing window response and visibility, or reports an actionable error.
- Tray uses a system stock icon; failed tray registration retains taskbar access.
- GUI smoke verifies show/hide/reopen, rather than only process exit.
- HID++ and event-driven repair logic unchanged.


## 0.2.1 — development candidate

- Immediate USB HID arrival/removal notification and generation-aware event scheduling.
- Fast retries without mandatory settle delay; polling fallback retained.
- Unifying 0x41 wireless notifications with bounded response dispatcher, receiver flag read-modify-write and synchronous fallback.
- Windows 11 tray registration, version 4 callbacks, Explorer restart recovery and visible fallback.


## 0.2.0 — development candidate

- Native Win32 tray and control panel with device discovery, confirmed capture and tuning controls.
- Single background HID owner with persistent handles, reconnect recovery, bounded retry/backoff and session counters.
- Current-user startup, single session instance, portable TOML migration with backup, bounded logs, opt-in notifications.
- Existing HID++ 0x2121 and Unifying short/long transport retained.
- CLI commands retained; GUI is now the default. Status reports worker presence.
- Windows CI tests and portable artifacts; physical device acceptance remains required.

## 0.1.1
- Unifying short/long HID++ transport and diagnostics. Verified by user with C52B through USB hub.
