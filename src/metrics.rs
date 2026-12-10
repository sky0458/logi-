use std::{collections::VecDeque, time::Duration};

const MAX_SAMPLES: usize = 256;

#[derive(Default)]
pub struct Metrics {
    usb_events: u64,
    hidpp_events: u64,
    event_repairs: u64,
    fallback_repairs: u64,
    manual_repairs: u64,
    pub fast_retries: u64,
    pub subscription_failures: u64,
    last_source: Option<&'static str>,
    last_ms: u64,
    samples: VecDeque<u64>,
    percentiles: [u64; 3],
}
impl Metrics {
    pub fn event(&mut self, source: &str) {
        match source {
            "USB_EVENT" => self.usb_events += 1,
            "HIDPP_EVENT" => self.hidpp_events += 1,
            _ => {}
        }
    }
    pub fn completed(&mut self, source: &'static str, elapsed: Duration, verified: bool) {
        self.last_source = Some(source);
        self.last_ms = elapsed.as_millis().min(u64::MAX as u128) as u64;
        if !verified {
            return;
        }
        match source {
            "USB_EVENT" | "HIDPP_EVENT" => {
                self.event_repairs += 1;
                if self.samples.len() == MAX_SAMPLES {
                    self.samples.pop_front();
                }
                self.samples.push_back(self.last_ms);
                let mut sorted: Vec<u64> = self.samples.iter().copied().collect();
                sorted.sort_unstable();
                for (index, p) in [50, 95, 99].into_iter().enumerate() {
                    self.percentiles[index] = sorted[(sorted.len() * p).div_ceil(100) - 1];
                }
            }
            "POLL_FALLBACK" => self.fallback_repairs += 1,
            "MANUAL" => self.manual_repairs += 1,
            _ => {}
        }
    }
    pub fn summary(&self) -> String {
        let source = self.last_source.unwrap_or("none");
        format!(
            "last={source}/{}ms events={}/{} repairs={}/{}/{} retries={} sub_fail={} P50/95/99={}/{}/{}ms n={}",
            self.last_ms, self.usb_events, self.hidpp_events, self.event_repairs,
            self.fallback_repairs, self.manual_repairs, self.fast_retries,
            self.subscription_failures, self.percentiles[0], self.percentiles[1],
            self.percentiles[2], self.samples.len()
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn samples_are_bounded_and_only_verified_events_count() {
        let mut m = Metrics::default();
        m.event("USB_EVENT");
        m.completed("USB_EVENT", Duration::from_millis(1), false);
        assert_eq!(m.event_repairs, 0);
        for i in 1..=300 {
            m.completed("USB_EVENT", Duration::from_millis(i), true);
        }
        assert_eq!(m.samples.len(), MAX_SAMPLES);
        assert_eq!(m.event_repairs, 300);
        assert_eq!(m.percentiles, [172, 288, 298]);
        m.completed("POLL_FALLBACK", Duration::from_millis(5), true);
        assert_eq!(m.fallback_repairs, 1);
        assert_eq!(m.samples.len(), MAX_SAMPLES);
    }
}
