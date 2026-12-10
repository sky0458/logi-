use std::time::{Duration, Instant};

pub type Result<T> = std::result::Result<T, String>;
const REPORT: u8 = 0x11;
const MASK: u8 = 0x07;
pub const HIRES: u8 = 0x02;

pub trait Transport {
    fn write(&self, data: &[u8]) -> Result<()>;
    fn read(&self, data: &mut [u8], timeout_ms: i32) -> Result<usize>;
}

pub struct Client<'a, T: Transport> {
    io: &'a T,
    slot: u8,
    timeout: Duration,
    next_id: u8,
    short: bool,
    deadline: Option<Instant>,
    guard: Option<&'a dyn Fn() -> bool>,
}

impl<'a, T: Transport> Client<'a, T> {
    pub fn new(io: &'a T, slot: u8, timeout: Duration, seed: u8) -> Self {
        Self {
            io,
            slot,
            timeout,
            next_id: 1 + seed % 15,
            short: false,
            deadline: None,
            guard: None,
        }
    }

    pub fn prefer_short(&mut self, enabled: bool) {
        self.short = enabled;
    }

    pub fn set_deadline(&mut self, deadline: Option<Instant>) {
        self.deadline = deadline;
    }
    pub fn set_guard(&mut self, guard: Option<&'a dyn Fn() -> bool>) {
        self.guard = guard;
    }

    fn check_generation(&self) -> Result<()> {
        if self.guard.is_some_and(|valid| !valid()) {
            return Err("Connection generation changed".into());
        }
        Ok(())
    }

    pub fn ping(&mut self) -> Result<(u8, u8)> {
        let response = self.request(0, 1, &[0, 0, 0x5a])?;
        if response[2] != 0x5a {
            return Err("Unexpected ping echo".into());
        }
        Ok((response[0], response[1]))
    }

    pub fn feature_index(&mut self, feature: u16) -> Result<Option<u8>> {
        let response = self.request(0, 0, &feature.to_be_bytes())?;
        Ok((response[0] != 0).then_some(response[0]))
    }

    fn request(&mut self, feature: u8, function: u8, params: &[u8]) -> Result<[u8; 16]> {
        self.check_generation()?;
        if params.len() > 16 || function > 15 {
            return Err("Invalid request".into());
        }
        let mut tx = [0u8; 20];
        let id = self.next_id;
        self.next_id = id % 15 + 1;
        let short = self.short && params.len() <= 3;
        tx[..4].copy_from_slice(&[
            if short { 0x10 } else { REPORT },
            self.slot,
            feature,
            function << 4 | id,
        ]);
        tx[4..4 + params.len()].copy_from_slice(params);
        let start = Instant::now();
        let timeout = self.deadline.map_or(self.timeout, |d| {
            self.timeout.min(d.saturating_duration_since(start))
        });
        if timeout.is_zero() {
            return Err("Event transaction deadline exceeded".into());
        }
        self.check_generation()?;
        self.io.write(&tx[..if short { 7 } else { 20 }])?;
        loop {
            self.check_generation()?;
            let left = timeout.saturating_sub(start.elapsed());
            if left.is_zero() {
                return Err("HID++ response timeout".into());
            }
            // During a transaction, bound each receive wait so a new connection
            // generation can supersede the old request without waiting for its full timeout.
            let left = if self.guard.is_some() {
                left.min(Duration::from_millis(20))
            } else {
                left
            };
            let mut rx = [0u8; 64];
            let n = self.io.read(
                &mut rx,
                left.as_millis().max(1).min(i32::MAX as u128) as i32,
            )?;
            self.check_generation()?;
            if n < 5 || rx[1] != self.slot || !matches!(rx[0], 0x10 | REPORT) {
                continue;
            }
            if matches!(rx[2], 0xff | 0x8f) && n >= 6 && rx[3] == feature && rx[4] == tx[3] {
                return Err(format!("HID++ error 0x{:02x}", rx[5]));
            }
            if rx[2] != feature || rx[3] != tx[3] {
                continue;
            }
            let mut payload = [0; 16];
            let len = (n - 4).min(16);
            payload[..len].copy_from_slice(&rx[4..4 + len]);
            return Ok(payload);
        }
    }

    pub fn wheel_index(&mut self) -> Result<u8> {
        self.feature_index(0x2121)?
            .ok_or_else(|| "Device lacks feature 0x2121 (HiRes Wheel)".into())
    }

    pub fn get_mode(&mut self, index: u8) -> Result<u8> {
        Ok(self.request(index, 1, &[])?[0] & MASK)
    }

    #[cfg(test)]
    pub fn set_mode(&mut self, index: u8, mode: u8) -> Result<()> {
        self.set_mode_guarded(index, mode, &|| true)
    }

    pub fn set_mode_guarded(
        &mut self,
        index: u8,
        mode: u8,
        valid: &dyn Fn() -> bool,
    ) -> Result<()> {
        validate_mode(mode)?;
        let existing = self.request(index, 1, &[])?;
        if !valid() {
            return Err("Connection generation changed".into());
        }
        self.request(
            index,
            2,
            &[(existing[0] & !MASK) | mode, existing[1], existing[2]],
        )?;
        let actual = self.get_mode(index)?;
        if !valid() {
            return Err("Connection generation changed".into());
        }
        if actual != mode {
            return Err(format!("Read-back mismatch: wanted {mode}, got {actual}"));
        }
        Ok(())
    }
}

pub fn validate_mode(mode: u8) -> Result<()> {
    if mode & !MASK != 0 || mode & 1 != 0 {
        return Err(
            "Only native HID wheel modes 0, 2, 4, 6 are supported; diversion is not allowed".into(),
        );
    }
    Ok(())
}

pub fn desired_mode(baseline: u8, resolution: &str) -> Result<u8> {
    validate_mode(baseline)?;
    match resolution {
        "captured" => Ok(baseline),
        "low" => Ok(baseline & !HIRES),
        "high" => Ok(baseline | HIRES),
        _ => Err("resolution must be captured, low or high".into()),
    }
}

pub fn should_write(current: u8, desired: u8, reconnect: bool, force_on_reconnect: bool) -> bool {
    current != desired || (reconnect && force_on_reconnect)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;

    struct Fake {
        replies: RefCell<VecDeque<Vec<u8>>>,
        writes: RefCell<Vec<Vec<u8>>>,
    }
    impl Fake {
        fn new(replies: Vec<Vec<u8>>) -> Self {
            Self {
                replies: RefCell::new(replies.into()),
                writes: RefCell::new(vec![]),
            }
        }
    }
    impl Transport for Fake {
        fn write(&self, data: &[u8]) -> Result<()> {
            self.writes.borrow_mut().push(data.to_vec());
            Ok(())
        }
        fn read(&self, data: &mut [u8], _: i32) -> Result<usize> {
            let reply = self.replies.borrow_mut().pop_front().ok_or("no reply")?;
            data[..reply.len()].copy_from_slice(&reply);
            Ok(reply.len())
        }
    }
    #[test]
    fn feature_get_set_verify_and_ignore_unrelated() {
        let fake = Fake::new(vec![
            vec![0x11, 2, 0, 1, 0x77],
            vec![0x11, 1, 0, 1, 7],
            vec![0x11, 1, 7, 0x12, 6],
            vec![0x11, 1, 7, 0x13, 0x8e, 9, 7],
            vec![0x11, 1, 7, 0x24, 4],
            vec![0x11, 1, 7, 0x15, 4],
        ]);
        let mut client = Client::new(&fake, 1, Duration::from_millis(100), 0);
        let index = client.wheel_index().unwrap();
        assert_eq!(index, 7);
        assert_eq!(client.get_mode(index).unwrap(), 6);
        client.set_mode(index, 4).unwrap();
        let sent = fake.writes.borrow();
        assert_eq!(&sent[0][..6], &[0x11, 1, 0, 1, 0x21, 0x21]);
        assert_eq!(&sent[3][..7], &[0x11, 1, 7, 0x24, 0x8c, 9, 7]);
        assert_eq!(sent[0].len(), 20);
    }
    #[test]
    fn errors_and_unsupported_feature() {
        let fake = Fake::new(vec![vec![0x11, 1, 0xff, 0, 1, 7]]);
        assert!(Client::new(&fake, 1, Duration::from_millis(100), 0)
            .wheel_index()
            .unwrap_err()
            .contains("0x07"));
        let fake = Fake::new(vec![vec![0x11, 1, 0, 1, 0]]);
        assert!(Client::new(&fake, 1, Duration::from_millis(100), 0)
            .wheel_index()
            .is_err());
    }
    #[test]
    fn readback_mismatch_is_error() {
        let fake = Fake::new(vec![
            vec![0x11, 1, 7, 0x11, 0],
            vec![0x11, 1, 7, 0x22, 0],
            vec![0x11, 1, 7, 0x13, 2],
        ]);
        assert!(Client::new(&fake, 1, Duration::from_millis(100), 0)
            .set_mode(7, 0)
            .is_err());
    }
    #[test]
    fn invalid_generation_prevents_mode_write() {
        let fake = Fake::new(vec![vec![0x11, 1, 7, 0x11, 2]]);
        let mut c = Client::new(&fake, 1, Duration::from_millis(100), 0);
        assert!(c.set_mode_guarded(7, 0, &|| false).is_err());
        assert_eq!(fake.writes.borrow().len(), 1);
    }
    #[test]
    fn cancelled_generation_prevents_any_request() {
        let fake = Fake::new(vec![]);
        let mut c = Client::new(&fake, 1, Duration::from_millis(100), 0);
        c.set_guard(Some(&|| false));
        assert_eq!(
            c.wheel_index().unwrap_err(),
            "Connection generation changed"
        );
        assert!(fake.writes.borrow().is_empty());
    }
    #[test]
    fn expired_event_budget_prevents_request() {
        let fake = Fake::new(vec![]);
        let mut c = Client::new(&fake, 1, Duration::from_millis(100), 0);
        c.set_deadline(Some(Instant::now()));
        assert!(c.wheel_index().is_err());
        assert!(fake.writes.borrow().is_empty());
    }
    #[test]
    fn preserve_inversion_and_disallow_diversion() {
        assert_eq!(desired_mode(6, "low").unwrap(), 4);
        assert_eq!(desired_mode(4, "high").unwrap(), 6);
        assert_eq!(desired_mode(2, "captured").unwrap(), 2);
        assert!(desired_mode(1, "captured").is_err());
        assert!(desired_mode(8, "low").is_err());
    }
    #[test]
    fn reconnect_or_drift_triggers_repair() {
        assert!(should_write(2, 0, false, false));
        assert!(should_write(0, 0, true, true));
        assert!(!should_write(0, 0, false, true));
        assert!(!should_write(0, 0, true, false));
    }
    #[test]
    fn short_requests_accept_long_replies_and_detect_legacy_feature() {
        let fake = Fake::new(vec![
            vec![0x11, 1, 0, 0x11, 2, 0, 0x5a],
            vec![0x11, 1, 0, 2, 0],
            vec![0x11, 1, 0, 3, 9],
        ]);
        let mut client = Client::new(&fake, 1, Duration::from_millis(100), 0);
        client.prefer_short(true);
        assert_eq!(client.ping().unwrap(), (2, 0));
        assert_eq!(client.feature_index(0x2121).unwrap(), None);
        assert_eq!(client.feature_index(0x2120).unwrap(), Some(9));
        let sent = fake.writes.borrow();
        assert_eq!(sent[0], vec![0x10, 1, 0, 0x11, 0, 0, 0x5a]);
        assert_eq!(sent[2], vec![0x10, 1, 0, 3, 0x21, 0x20, 0]);
    }

    #[test]
    fn transport_failure_is_not_success() {
        let fake = Fake::new(vec![]);
        assert!(Client::new(&fake, 1, Duration::from_millis(100), 0)
            .wheel_index()
            .is_err());
    }
}
