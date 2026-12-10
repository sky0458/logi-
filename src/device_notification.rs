use crate::{protocol::Result, scheduler::{path_matches, Kind, Signal}};
use std::{ffi::c_void, mem::{offset_of, size_of, zeroed}, sync::Arc};
use windows_sys::{core::GUID, Win32::Devices::DeviceAndDriverInstallation::*};

const HID_GUID: GUID = GUID {
    data1: 0x4d1e55b2, data2: 0xf16f, data3: 0x11cf,
    data4: [0x88, 0xcb, 0x00, 0x11, 0x11, 0x00, 0x00, 0x30],
};

pub struct Registration {
    handle: HCMNOTIFICATION,
    // Box keeps the callback context stable until CM_Unregister_Notification returns.
    context: Option<Box<Arc<Signal>>>,
}

impl Registration {
    pub fn register(signal: Arc<Signal>) -> Result<Self> {
        let context = Box::new(signal);
        // SAFETY: zero is valid for the reserved fields and unused union storage.
        let mut filter: CM_NOTIFY_FILTER = unsafe { zeroed() };
        filter.cbSize = size_of::<CM_NOTIFY_FILTER>() as u32;
        filter.FilterType = CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE;
        filter.u.DeviceInterface = CM_NOTIFY_FILTER_0_2 { ClassGuid: HID_GUID };
        let mut handle = 0;
        // SAFETY: filter and output remain live throughout registration; boxed context
        // stays allocated throughout registration including callbacks during this call.
        let status = unsafe {
            CM_Register_Notification(
                &filter, (&*context as *const Arc<Signal>).cast(), Some(callback), &mut handle,
            )
        };
        if status != 0 { return Err(format!("CM_Register_Notification: 0x{status:08x}")); }
        Ok(Self { handle, context: Some(context) })
    }
}
impl Drop for Registration {
    fn drop(&mut self) {
        // Called only by the worker, never from the callback. Windows waits for
        // outstanding callbacks on successful unregister.
        let status = unsafe { CM_Unregister_Notification(self.handle) };
        if status != 0 {
            // On abnormal unregister failure, preserving context is safer than UAF.
            if let Some(context) = self.context.take() { let _ = Box::leak(context); }
        }
    }
}
unsafe extern "system" fn callback(
    _handle: HCMNOTIFICATION, context: *const c_void, action: CM_NOTIFY_ACTION,
    data: *const CM_NOTIFY_EVENT_DATA, size: u32,
) -> u32 {
    let kind = match action {
        CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL => Kind::UsbArrival,
        CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL => Kind::UsbRemoval,
        _ => return 0,
    };
    let offset = offset_of!(CM_NOTIFY_EVENT_DATA, u)
        + offset_of!(CM_NOTIFY_EVENT_DATA_0_2, SymbolicLink);
    if context.is_null() || data.is_null() || (size as usize) < offset + 2 { return 0; }
    // SAFETY: CM supplies an event buffer of size bytes for the lifetime of this call.
    // The flexible UTF-16 tail is bounded by that size, not the nominal one-element array.
    if (*data).FilterType != CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE { return 0; }
    let length = ((size as usize - offset) / 2).min(4096);
    let units = std::slice::from_raw_parts(data.cast::<u8>().add(offset).cast::<u16>(), length);
    let Some(end) = units.iter().position(|u| *u == 0) else { return 0; };
    let path = String::from_utf16_lossy(&units[..end]);
    let signal = &*context.cast::<Arc<Signal>>();
    let pid = signal.target_pid();
    if path_matches(&path, pid) { signal.publish(pid, kind); }
    0
}
