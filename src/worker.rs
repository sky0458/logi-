use crate::{
    config::{self, Config},
    device::{Candidate, Session},
    device_notification::Registration,
    logging::{now, Logger},
    metrics::Metrics,
    monitor::{Monitor, Phase},
    platform,
    protocol::Result,
    scheduler::{FastRetry, Kind, Signal, Trigger},
};
use std::{
    path::PathBuf,
    sync::{
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub enum Command {
    Scan,
    Capture(Candidate),
    Recapture,
    Save(Box<Config>),
    TrayStatus { registered: bool, version4: bool },
    Pause,
    Fix,
    Stop,
    DeviceChanged,
}
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub config: Option<Config>,
    pub monitor: Monitor,
    pub started: u64,
    pub message: String,
    pub startup_ok: Option<bool>,
    pub detection: String,
}
pub enum Event {
    State(Box<Snapshot>),
    Settings(Box<Config>, bool),
    Devices(Vec<Candidate>),
    Message(String),
    Notice(String),
    Stopped,
}
pub struct Worker {
    pub tx: Sender<Command>,
    pub rx: Receiver<Event>,
    join: Option<JoinHandle<()>>,
}
impl Worker {
    pub fn start(path: PathBuf, console: bool, override_dry: bool) -> Result<Self> {
        let (tx, commands) = mpsc::channel();
        let (events, rx) = mpsc::channel();
        let signal = Arc::new(Signal::new(tx.clone()));
        let join = thread::Builder::new()
            .name("logi-hid-worker".into())
            .spawn(move || run(path, console, override_dry, commands, events, signal))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            tx,
            rx,
            join: Some(join),
        })
    }
    pub fn stop(&mut self) {
        let _ = self.tx.send(Command::Stop);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Runtime {
    path: PathBuf,
    session: Session,
    config: Option<Config>,
    state: Monitor,
    log: Logger,
    events: Sender<Event>,
    started: u64,
    message: String,
    override_dry: bool,
    last_notice: u64,
    last_log_error: bool,
    startup_ok: Option<bool>,
    signal: Arc<Signal>,
    registration: Option<Registration>,
    retry: Option<FastRetry>,
    wireless_confirmed: bool,
    metrics: Metrics,
}
impl Runtime {
    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }
    fn snapshot(&self) {
        self.emit(Event::State(Box::new(Snapshot {
            config: self.config.clone(),
            monitor: self.state.clone(),
            started: self.started,
            message: self.message.clone(),
            startup_ok: self.startup_ok,
            detection: self.detection_status(),
        })));
    }
    fn detection_status(&self) -> String {
        let usb = self.registration.is_some();
        let wireless = self.session.wireless_active();
        let mode = if usb || wireless { "HYBRID" } else { "POLLING" };
        format!(
            "{mode} USB={} HID++={} | {}",
            usb,
            wireless,
            self.metrics.summary()
        )
    }
    fn log(&mut self, level: &str, message: &str) {
        match self.log.write(self.config.as_ref(), level, message) {
            Ok(()) => self.last_log_error = false,
            Err(e) => {
                if !self.last_log_error {
                    self.message = format!("Log write failed: {e}");
                    self.emit(Event::Message(self.message.clone()));
                }
                self.last_log_error = true;
            }
        }
    }
    fn error(&mut self, e: String) {
        self.message = e.clone();
        self.log("WARN", &e);
        self.emit(Event::Message(e));
    }
    fn notify(&mut self, message: String) {
        if now().saturating_sub(self.last_notice) >= 60 {
            self.last_notice = now();
            self.emit(Event::Notice(message));
        }
    }
    fn scan(&mut self) {
        self.state.online = false;
        self.state.current = None;
        self.state.phase = Phase::Initializing;
        self.message = "Scanning Logitech receivers (read only)...".into();
        self.snapshot();
        match self.session.scan(false) {
            Ok(devices) => {
                self.message = format!(
                    "Found {} supported device(s). Confirm normal scrolling before capture.",
                    devices.len()
                );
                self.log("INFO", &self.message.clone());
                self.emit(Event::Devices(devices));
            }
            Err(e) => self.error(e),
        }
        self.snapshot();
    }
    fn install(&mut self, c: Config, initial: bool, binding_change: bool) -> Result<()> {
        c.validate()?;
        if !binding_change
            && self
                .config
                .as_ref()
                .is_some_and(|old| !old.same_binding(&c))
        {
            return Err("Use confirmed capture to change the device or baseline".into());
        }
        let old_start = self.config.as_ref().is_some_and(|old| old.auto_start);
        let changed = c.auto_start != old_start || (c.auto_start && self.startup_ok != Some(true));
        if changed {
            platform::set_autostart(c.auto_start)?;
        }
        if let Err(e) = config::save(&self.path, &c) {
            if changed {
                let _ = platform::set_autostart(old_start);
            }
            return Err(e);
        }
        self.startup_ok = platform::autostart_status().ok();
        let reset = binding_change
            || self.config.as_ref().is_some_and(|old| {
                old.detection_mode != c.detection_mode
                    || old.hidpp_event_enabled != c.hidpp_event_enabled
                    || old.usb_event_enabled != c.usb_event_enabled
                    || old.dry_run != c.dry_run
            })
            || self
                .config
                .as_ref()
                .is_some_and(|old| !old.auto_repair_enabled && c.auto_repair_enabled);
        self.config = Some(c.clone());
        self.configure_events();
        if reset {
            self.session.reset();
            self.signal.invalidate();
            self.retry = None;
            self.wireless_confirmed = false;
            self.state.online = false;
            self.state.current = None;
            self.state.failures = 0;
        }
        if !c.auto_repair_enabled {
            self.state.phase = Phase::Paused;
        }
        self.message = "Configuration saved".into();
        self.log("INFO", "Configuration saved");
        self.emit(Event::Settings(Box::new(c), initial));
        self.snapshot();
        Ok(())
    }
    fn capture(&mut self, target: Config) -> Result<()> {
        let candidate = self.session.capture(&target)?;
        let mut c = self.config.clone().unwrap_or_else(|| candidate.config());
        c.receiver_pid = candidate.pid;
        c.slot = candidate.slot;
        c.receiver_serial = candidate.serial;
        c.baseline_mode = candidate.mode;
        c.resolution = "captured".into();
        c.hid_version = candidate.version.map(|(a, b)| format!("{a}.{b}"));
        if self.config.is_none() && self.path.exists() {
            let backup = self.path.with_extension("toml.invalid.bak");
            if backup.exists() {
                return Err(
                    "Invalid config backup already exists; move it before replacing config".into(),
                );
            }
            std::fs::copy(&self.path, backup).map_err(|e| e.to_string())?;
        }
        self.install(c, false, true)?;
        self.log("INFO", "Confirmed normal wheel state captured");
        Ok(())
    }
    fn configure_events(&mut self) {
        let hybrid = self
            .config
            .as_ref()
            .filter(|c| c.detection_mode == "hybrid");
        let pid = hybrid
            .filter(|c| c.usb_event_enabled || c.hidpp_event_enabled)
            .map_or(0, |c| c.receiver_pid);
        let usb = hybrid.is_some_and(|c| c.usb_event_enabled);
        self.signal.set_pid(pid);
        if !usb {
            self.registration = None;
            if pid == 0 {
                self.retry = None;
            }
        } else if self.registration.is_none() {
            match Registration::register(self.signal.clone()) {
                Ok(reg) => {
                    self.registration = Some(reg);
                    self.log("INFO", "USB_EVENT listener registered");
                }
                Err(e) => {
                    self.metrics.subscription_failures += 1;
                    self.log(
                        "WARN",
                        &format!("USB_EVENT unavailable; polling fallback: {e}"),
                    );
                }
            }
        }
    }
    fn ensure_wireless(&mut self) {
        let Some(c) = self.config.clone() else {
            return;
        };
        if c.detection_mode != "hybrid" || !c.hidpp_event_enabled || !c.auto_repair_enabled {
            return;
        }
        let dry = self.override_dry || c.dry_run;
        match self.session.ensure_wireless(&c, self.signal.clone(), dry) {
            Some(Ok(())) => self.log(
                "INFO",
                "HIDPP_EVENT listener registered (Unifying wireless bit verified)",
            ),
            Some(Err(e)) => {
                self.metrics.subscription_failures += 1;
                self.log(
                    "WARN",
                    &format!("HIDPP_EVENT unavailable; polling fallback: {e}"),
                );
            }
            None => {}
        }
    }
    fn device_changed(&mut self, trigger: Trigger) {
        self.metrics.event(trigger.kind.label());
        self.retry = None;
        if trigger.reset_receiver {
            self.session.reset();
            self.wireless_confirmed = false;
        }
        if matches!(trigger.kind, Kind::WirelessArrival | Kind::WirelessRemoval) {
            self.wireless_confirmed = true;
        }
        self.state
            .expected_offline(format!("{} {:?}", trigger.kind.label(), trigger.kind));
        self.log(
            "INFO",
            &format!(
                "{} {:?} generation={} wake_ms={} merged={}",
                trigger.kind.label(),
                trigger.kind,
                trigger.generation,
                trigger.at.elapsed().as_millis(),
                self.signal.merged()
            ),
        );
        if let Some(c) = self.config.as_ref() {
            if trigger.kind.arrival() && c.auto_repair_enabled {
                self.retry = Some(FastRetry::new(trigger, c.fast_retry_budget_ms));
            }
        }
        if self.config.as_ref().is_some_and(|c| !c.auto_repair_enabled) {
            self.state.phase = Phase::Paused;
        }
        self.snapshot();
    }
    fn attempt_event(&mut self) {
        let Some(mut retry) = self.retry.take() else {
            return;
        };
        if retry.trigger.generation != self.signal.generation() || Instant::now() >= retry.deadline
        {
            return;
        }
        let Some(c) = self.config.as_ref() else {
            return;
        };
        if !c.auto_repair_enabled {
            return;
        }
        let delays = c.fast_retry_delays_ms.clone();
        let writes = self.state.successes;
        self.probe_inner(false, Some((retry.trigger, retry.deadline)));
        if self.state.online && retry.trigger.generation == self.signal.generation() {
            let verified = self.state.successes > writes;
            let elapsed = retry.trigger.at.elapsed();
            self.metrics
                .completed(retry.trigger.kind.label(), elapsed, verified);
            let outcome = if verified {
                "verified"
            } else {
                "ready_no_write"
            };
            self.log(
                "INFO",
                &format!(
                    "{} generation={} outcome={} event_to_complete_ms={}",
                    retry.trigger.kind.label(),
                    retry.trigger.generation,
                    outcome,
                    elapsed.as_millis()
                ),
            );
            self.log("DEBUG", &self.metrics.summary());
            self.snapshot();
            self.ensure_wireless();
        } else if retry.trigger.generation == self.signal.generation() && retry.advance(&delays) {
            self.metrics.fast_retries += 1;
            self.retry = Some(retry);
        } else {
            self.log(
                "INFO",
                "Fast retry budget exhausted or connection superseded; polling fallback",
            );
        }
    }
    fn probe(&mut self, manual: bool) {
        self.probe_inner(manual, None);
        self.ensure_wireless();
    }
    fn probe_inner(&mut self, manual: bool, event: Option<(Trigger, Instant)>) {
        let Some(mut c) = self.config.clone() else {
            return;
        };
        if !c.auto_repair_enabled && !manual {
            self.state.phase = Phase::Paused;
            self.snapshot();
            return;
        }
        let reconnect = !self.state.online;
        if manual || reconnect {
            self.state.phase = Phase::Repairing;
            self.snapshot();
        }
        let dry = self.override_dry || c.dry_run;
        let start = Instant::now();
        let generation = event.map_or_else(|| self.signal.generation(), |(t, _)| t.generation);
        let signal = self.signal.clone();
        if event.is_some() {
            c.settle_ms = 0;
            c.timeout_ms = c.timeout_ms.min(c.event_probe_timeout_ms);
        }
        let result = self.session.probe_guarded(
            &c,
            reconnect,
            manual,
            dry,
            event.map(|(_, deadline)| deadline),
            &|| signal.generation() == generation,
        );
        if signal.generation() != generation {
            // The queued event owns the connection transition; do not discard a
            // healthy receiver on a wireless-only notification.
            return;
        }
        if event.is_some() {
            self.log(
                "DEBUG",
                &format!(
                    "event_probe_ms={} success={}",
                    start.elapsed().as_millis(),
                    result.is_ok()
                ),
            );
        }
        match result {
            Ok(o) => {
                if reconnect {
                    self.message = "Device reachable".into();
                    self.log("INFO", "Device reachable");
                }
                self.state.success(o.current, o.applied, now());
                if o.applied {
                    if event.is_none() {
                        let source = if manual { "MANUAL" } else { "POLL_FALLBACK" };
                        self.metrics.completed(source, start.elapsed(), true);
                        self.log(
                            "INFO",
                            &format!(
                                "{source} outcome=verified probe_ms={}",
                                start.elapsed().as_millis()
                            ),
                        );
                    }
                    self.message = format!(
                        "Restored and verified: mode {} -> {}",
                        o.previous, o.desired
                    );
                    self.log("INFO", &self.message.clone());
                    if c.notify_success {
                        self.notify(self.message.clone());
                    }
                } else if o.would_write && (manual || reconnect) {
                    self.message =
                        format!("Dry run: would restore {} -> {}", o.previous, o.desired);
                    self.log("INFO", &self.message.clone());
                } else if manual {
                    self.message = "No write needed".into();
                }
                if !c.auto_repair_enabled {
                    self.state.phase = Phase::Paused;
                }
            }
            Err(e) => {
                let changed = self.state.last_error.as_deref() != Some(&e.message);
                let expected_offline = !e.attempted
                    && (e.message.contains("0x09") || e.message.contains("HID++ response timeout"));
                if expected_offline {
                    self.state.expected_offline(e.message.clone());
                } else {
                    self.state.failure(e.message.clone(), e.attempted, &c);
                }
                self.message = e.message;
                if changed || e.attempted {
                    self.log(
                        if expected_offline { "INFO" } else { "WARN" },
                        &self.message.clone(),
                    );
                }
                if c.notify_failure && self.state.phase == Phase::Degraded {
                    self.notify(self.message.clone());
                }
                if !c.auto_repair_enabled {
                    self.state.phase = Phase::Paused;
                }
            }
        }
        self.snapshot();
    }
}
fn run(
    path: PathBuf,
    console: bool,
    override_dry: bool,
    commands: Receiver<Command>,
    events: Sender<Event>,
    signal: Arc<Signal>,
) {
    let dir = path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("logs");
    let mut r = Runtime {
        path,
        session: Session::new(),
        config: None,
        state: Monitor::new(),
        log: Logger::new(dir, console),
        events,
        started: now(),
        message: "Starting".into(),
        override_dry,
        last_notice: 0,
        last_log_error: false,
        startup_ok: None,
        signal,
        registration: None,
        retry: None,
        wireless_confirmed: false,
        metrics: Metrics::default(),
    };
    if r.path.exists() {
        match config::load(&r.path) {
            Ok(c) => {
                r.startup_ok = platform::autostart_status().ok();
                r.config = Some(c.clone());
                r.emit(Event::Settings(Box::new(c), true));
                r.log("INFO", "Logi+ started");
                if r.config.as_ref().is_some_and(|c| c.auto_start) && r.startup_ok != Some(true) {
                    r.error("Startup entry missing or points to a different EXE. Save settings to repair it.".into());
                }
            }
            Err(e) => r.error(format!("Invalid configuration: {e}")),
        }
    }
    r.configure_events();
    if r.config.is_none() {
        r.scan();
    } else {
        r.probe(false);
    }
    loop {
        let mut wait = r
            .config
            .as_ref()
            .map(|c| r.state.delay(c))
            .unwrap_or(Duration::from_secs(60));
        if let Some(c) = r.config.as_ref() {
            if r.state.phase == Phase::Online
                && r.session.wireless_active()
                && r.wireless_confirmed
                && r.registration.is_some()
                && c.detection_mode == "hybrid"
            {
                wait = Duration::from_millis(c.hybrid_online_poll_ms);
            }
        }
        if let Some(retry) = &r.retry {
            wait = retry.due().saturating_duration_since(Instant::now());
        }
        let command = match commands.recv_timeout(wait) {
            Ok(c) => c,
            Err(RecvTimeoutError::Timeout) => {
                if r.retry
                    .as_ref()
                    .is_some_and(|retry| retry.due() <= Instant::now())
                {
                    r.attempt_event();
                } else if r.retry.is_none() {
                    r.probe(false);
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let result = match command {
            Command::Stop => break,
            Command::DeviceChanged => {
                if let Some(t) = r.signal.take() {
                    r.device_changed(t);
                }
                Ok(())
            }
            Command::Scan => {
                r.retry = None;
                r.scan();
                Ok(())
            }
            Command::Capture(target) => r.capture(target.config()),
            Command::Recapture => match r.config.clone() {
                Some(c) => r.capture(c),
                None => Err("No bound device".into()),
            },
            Command::Save(c) => {
                if r.config.is_none() {
                    Err("Capture a normal state first".into())
                } else {
                    r.install(*c, false, false)
                }
            }
            Command::TrayStatus {
                registered,
                version4,
            } => {
                r.log(
                    "INFO",
                    &format!("TRAY registered={registered} version4={version4}"),
                );
                Ok(())
            }
            Command::Pause => match r.config.clone() {
                Some(mut c) => {
                    c.auto_repair_enabled = !c.auto_repair_enabled;
                    r.install(c, false, false)
                }
                None => Err("No bound device".into()),
            },
            Command::Fix => {
                r.retry = None;
                r.probe(true);
                Ok(())
            }
        };
        if let Err(e) = result {
            r.error(e);
        }
        r.snapshot();
    }
    r.log("INFO", "Logi+ stopped");
    r.emit(Event::Stopped);
}
