use crate::worker::Command;
use std::{
    sync::{
        atomic::{AtomicU16, AtomicU64, Ordering},
        mpsc::Sender,
        Mutex,
    },
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    UsbArrival,
    UsbRemoval,
    WirelessArrival,
    WirelessRemoval,
}
impl Kind {
    pub fn arrival(self) -> bool {
        matches!(self, Self::UsbArrival | Self::WirelessArrival)
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::UsbArrival | Self::UsbRemoval => "USB_EVENT",
            Self::WirelessArrival | Self::WirelessRemoval => "HIDPP_EVENT",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Trigger {
    pub kind: Kind,
    pub at: Instant,
    pub generation: u64,
    pub reset_receiver: bool,
}

#[derive(Default)]
struct Pending {
    event: Option<Trigger>,
    last: Option<Trigger>,
}

/// One pending event and at most one queued wake token. Callback does not do HID I/O.
pub struct Signal {
    pid: AtomicU16,
    generation: AtomicU64,
    usb_epoch: AtomicU64,
    pending: Mutex<Pending>,
    tx: Sender<Command>,
    merged: AtomicU64,
}
impl Signal {
    pub fn new(tx: Sender<Command>) -> Self {
        Self {
            pid: AtomicU16::new(0),
            generation: AtomicU64::new(0),
            usb_epoch: AtomicU64::new(0),
            pending: Mutex::new(Pending::default()),
            tx,
            merged: AtomicU64::new(0),
        }
    }
    pub fn set_pid(&self, pid: u16) {
        let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if self.pid.swap(pid, Ordering::AcqRel) != pid {
            p.event = None;
            p.last = None;
            self.generation.fetch_add(1, Ordering::AcqRel);
            self.usb_epoch.fetch_add(1, Ordering::AcqRel);
        }
    }
    pub fn invalidate(&self) {
        let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        p.event = None;
        p.last = None;
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.usb_epoch.fetch_add(1, Ordering::AcqRel);
    }
    pub fn target_pid(&self) -> u16 {
        self.pid.load(Ordering::Acquire)
    }
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
    pub fn merged(&self) -> u64 {
        self.merged.load(Ordering::Relaxed)
    }
    pub fn usb_epoch(&self) -> u64 {
        self.usb_epoch.load(Ordering::Acquire)
    }
    pub fn publish_wireless(&self, pid: u16, kind: Kind, epoch: u64) {
        self.publish_inner(pid, kind, Some(epoch));
    }
    pub fn publish(&self, pid: u16, kind: Kind) {
        self.publish_inner(pid, kind, None);
    }
    fn publish_inner(&self, pid: u16, kind: Kind, epoch: Option<u64>) {
        let at = Instant::now();
        let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if pid == 0 || pid != self.target_pid() || epoch.is_some_and(|v| v != self.usb_epoch()) {
            return;
        }
        if p.last.is_some_and(|last| {
            last.kind == kind && at.saturating_duration_since(last.at) < Duration::from_millis(50)
        }) {
            self.merged.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let physical = matches!(kind, Kind::UsbArrival | Kind::UsbRemoval);
        if physical {
            self.usb_epoch.fetch_add(1, Ordering::AcqRel);
        }
        let event = Trigger {
            kind,
            at,
            generation: self.generation.fetch_add(1, Ordering::AcqRel) + 1,
            reset_receiver: physical || p.event.is_some_and(|e| e.reset_receiver),
        };
        let wake = p.event.is_none();
        if !wake {
            self.merged.fetch_add(1, Ordering::Relaxed);
        }
        p.last = Some(event);
        p.event = Some(event);
        if wake {
            let _ = self.tx.send(Command::DeviceChanged);
        }
    }
    pub fn take(&self) -> Option<Trigger> {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .event
            .take()
    }
}

pub struct FastRetry {
    pub trigger: Trigger,
    pub deadline: Instant,
    next: Instant,
    index: usize,
}
impl FastRetry {
    pub fn new(trigger: Trigger, budget_ms: u64) -> Self {
        Self {
            trigger,
            deadline: trigger.at + Duration::from_millis(budget_ms),
            next: Instant::now(),
            index: 0,
        }
    }
    pub fn due(&self) -> Instant {
        self.next
    }
    pub fn advance(&mut self, delays: &[u64]) -> bool {
        let Some(delay) = delays.get(self.index) else {
            return false;
        };
        self.index += 1;
        self.next = Instant::now() + Duration::from_millis(*delay);
        self.next < self.deadline
    }
}

pub fn path_matches(path: &str, pid: u16) -> bool {
    if pid == 0 {
        return false;
    }
    let lower = path.to_ascii_lowercase();
    let Some((_, rest)) = lower.split_once("vid_046d&pid_") else {
        return false;
    };
    let token = format!("{pid:04x}");
    rest.starts_with(&token)
        && rest
            .as_bytes()
            .get(4)
            .is_some_and(|b| matches!(b, b'&' | b'#' | b'\\'))
}

pub fn wireless_link(data: &[u8], slot: u8) -> Option<Kind> {
    // HID++ 1.0 Unifying receiver notification: protocol 0x04,
    // device info at byte 4, bit 6 = link not established.
    if data.len() < 7 || data[0] != 0x10 || data[1] != slot || data[2] != 0x41 || data[3] != 0x04 {
        return None;
    }
    Some(if data[4] & 0x40 == 0 {
        Kind::WirelessArrival
    } else {
        Kind::WirelessRemoval
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    #[test]
    fn target_path_filter() {
        assert!(path_matches(r"\\?\HID#VID_046D&PID_C52B&MI_02#abc", 0xc52b));
        assert!(!path_matches(r"\\?\HID#VID_046D&PID_C548#abc", 0xc52b));
        assert!(!path_matches(r"\\?\HID#VID_1234&PID_C52B#abc", 0xc52b));
        assert!(!path_matches(r"\\?\HID#VID_046D&PID_C52B0#abc", 0xc52b));
    }
    #[test]
    fn coalesces_duplicates_but_not_new_connection() {
        let (tx, rx) = mpsc::channel();
        let s = Signal::new(tx);
        s.set_pid(0xc52b);
        s.publish(0xc548, Kind::UsbArrival);
        s.publish(0xc52b, Kind::UsbArrival);
        s.publish(0xc52b, Kind::UsbArrival);
        assert!(matches!(rx.try_recv(), Ok(Command::DeviceChanged)));
        assert!(rx.try_recv().is_err());
        let first = s.take().unwrap();
        s.publish(0xc52b, Kind::UsbRemoval);
        s.publish(0xc52b, Kind::UsbArrival);
        assert!(matches!(rx.try_recv(), Ok(Command::DeviceChanged)));
        let last = s.take().unwrap();
        assert!(last.generation > first.generation);
        assert!(last.kind.arrival());
        assert!(s.merged() >= 2);
    }
    #[test]
    fn wireless_packet_and_slot_validation() {
        assert_eq!(
            wireless_link(&[0x10, 1, 0x41, 4, 0x22, 0, 0], 1),
            Some(Kind::WirelessArrival)
        );
        assert_eq!(
            wireless_link(&[0x10, 1, 0x41, 4, 0x62, 0, 0], 1),
            Some(Kind::WirelessRemoval)
        );
        assert_eq!(wireless_link(&[0x10, 2, 0x41, 4, 0x22, 0, 0], 1), None);
        assert_eq!(wireless_link(&[0x10, 1, 0x41, 0x11, 0x22, 0, 0], 1), None);
    }
    #[test]
    fn old_wireless_reader_cannot_replace_new_usb_event() {
        let (tx, _rx) = mpsc::channel();
        let signal = Signal::new(tx);
        signal.set_pid(0xc52b);
        let old_epoch = signal.usb_epoch();
        signal.publish(0xc52b, Kind::UsbRemoval);
        signal.publish_wireless(0xc52b, Kind::WirelessArrival, old_epoch);
        let event = signal.take().unwrap();
        assert_eq!(event.kind, Kind::UsbRemoval);
        assert!(event.reset_receiver);
    }
    #[test]
    fn retry_is_bounded() {
        let t = Trigger {
            kind: Kind::UsbArrival,
            at: Instant::now(),
            generation: 1,
            reset_receiver: true,
        };
        let mut r = FastRetry::new(t, 1500);
        assert!(r.advance(&[25, 50]));
        assert!(r.advance(&[25, 50]));
        assert!(!r.advance(&[25, 50]));
        let mut expired = FastRetry::new(t, 0);
        assert!(!expired.advance(&[25]));
    }
}
