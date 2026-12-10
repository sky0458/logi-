use crate::{
    protocol::Result,
    scheduler::{wireless_link, Signal},
};
use hidapi::HidDevice;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

type Header = [u8; 4];
type Report = ([u8; 64], usize);

struct Shared {
    stop: AtomicBool,
    healthy: AtomicBool,
    expected: Mutex<Option<Header>>,
    signal: Arc<Signal>,
    pid: u16,
    slot: u8,
    epoch: u64,
}
pub struct Dispatcher {
    shared: Arc<Shared>,
    rx: Receiver<Report>,
    readers: Vec<JoinHandle<()>>,
}

pub fn matches_response(data: &[u8], tx: Header) -> bool {
    data.len() >= 5
        && matches!(data[0], 0x10 | 0x11)
        && data[1] == tx[1]
        && ((data[2] == tx[2] && data[3] == tx[3])
            || (data.len() >= 6
                && matches!(data[2], 0x8f | 0xff)
                && data[3] == tx[2]
                && data[4] == tx[3]))
}

impl Dispatcher {
    pub fn start(devices: Vec<HidDevice>, signal: Arc<Signal>, pid: u16, slot: u8) -> Result<Self> {
        if devices.is_empty() {
            return Err("No HID reader collection".into());
        }
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            healthy: AtomicBool::new(true),
            expected: Mutex::new(None),
            epoch: signal.usb_epoch(),
            signal,
            pid,
            slot,
        });
        let (tx, rx) = mpsc::sync_channel(16);
        let mut dispatcher = Self {
            shared,
            rx,
            readers: Vec::new(),
        };
        for device in devices {
            let shared = dispatcher.shared.clone();
            let tx = tx.clone();
            let reader = thread::Builder::new()
                .name("logi-hid-reader".into())
                .spawn(move || receive(device, shared, tx))
                .map_err(|e| e.to_string())?;
            dispatcher.readers.push(reader);
        }
        Ok(dispatcher)
    }
    pub fn healthy(&self) -> bool {
        self.shared.healthy.load(Ordering::Acquire)
    }
    pub fn expect(&self, data: &[u8]) -> Result<()> {
        if !self.healthy() {
            return Err("HID event reader unavailable".into());
        }
        let header: Header = data
            .get(..4)
            .ok_or("Short HID request")?
            .try_into()
            .map_err(|_| "Invalid header")?;
        let mut expected = self
            .shared
            .expected
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        while self.rx.try_recv().is_ok() {}
        *expected = Some(header);
        Ok(())
    }
    pub fn read(&self, output: &mut [u8], timeout_ms: i32) -> Result<usize> {
        if !self.healthy() {
            return Err("HID event reader unavailable".into());
        }
        match self
            .rx
            .recv_timeout(Duration::from_millis(timeout_ms.max(0) as u64))
        {
            Ok((data, n)) => {
                let len = n.min(output.len());
                output[..len].copy_from_slice(&data[..len]);
                Ok(len)
            }
            Err(mpsc::RecvTimeoutError::Timeout) if self.healthy() => Ok(0),
            Err(_) => Err("HID event reader unavailable".into()),
        }
    }
}
impl Drop for Dispatcher {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        for reader in self.readers.drain(..) {
            let _ = reader.join();
        }
    }
}
fn receive(device: HidDevice, shared: Arc<Shared>, tx: SyncSender<Report>) {
    let mut data = [0u8; 64];
    while !shared.stop.load(Ordering::Acquire) {
        match device.read_timeout(&mut data, 100) {
            Ok(0) => continue,
            Ok(n) => {
                if shared.stop.load(Ordering::Acquire) {
                    break;
                }
                let n = n.min(data.len());
                // An in-flight exact response takes precedence over a notification
                // if a future device happens to reuse the same byte pattern.
                let expected = shared.expected.lock().unwrap_or_else(|e| e.into_inner());
                if expected.is_some_and(|header| matches_response(&data[..n], header)) {
                    match tx.try_send((data, n)) {
                        Ok(()) => {}
                        Err(TrySendError::Full(_)) => {
                            shared.healthy.store(false, Ordering::Release);
                            break;
                        }
                        Err(TrySendError::Disconnected(_)) => break,
                    }
                    continue;
                }
                drop(expected);
                if let Some(kind) = wireless_link(&data[..n], shared.slot) {
                    shared
                        .signal
                        .publish_wireless(shared.pid, kind, shared.epoch);
                }
            }
            Err(_) => {
                shared.healthy.store(false, Ordering::Release);
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn responses_do_not_consume_connection_notifications() {
        let tx = [0x10, 1, 14, 0x11];
        assert!(matches_response(&[0x11, 1, 14, 0x11, 0], tx));
        assert!(matches_response(&[0x10, 1, 0x8f, 14, 0x11, 9, 0], tx));
        assert!(!matches_response(&[0x10, 1, 0x41, 4, 0x22, 0, 0], tx));
        assert!(!matches_response(&[0x10, 2, 14, 0x11, 0], tx));
        assert!(!matches_response(&[0x10, 1, 14, 0x12, 0], tx));
    }
}
