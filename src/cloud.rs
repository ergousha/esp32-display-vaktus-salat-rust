//! Bidirectional link to AWS IoT Core on `iot-device-sdk`:
//! - ATECC608B identity, enrolment, OTA Jobs, and the `platform` shadow (SDK).
//! - Product `vaktus` named shadow (`reported` + `desired` partial delta +
//!   offline `local_dirty` reconciliation).
//! - Basic Ingest uplinks (`$aws/rules/vaktus_prayers/<thing>`,
//!   `$aws/rules/vaktus_location/<thing>`) and `cmd/<thing>/{prayers,location}`
//!   downlinks.
//! - Outbox queue with exponential backoff on `RateLimited` publish refusals so
//!   no request is dropped under the 10-publishes/minute rolling device budget.

use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use device_sdk::{Event, Platform, Session};
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use namaz_vakti_logic::cloud::{
    self as wire, DesiredConfigDelta, DeviceConfig, LocalDirty, PrayerCacheSummary, PrayerRequest,
};
use namaz_vakti_logic::location::{LocationLevel, LocationSearchRequest, LocationSearchResponse};
use namaz_vakti_logic::prayer_times::PrayerPack;

/// How often the `vaktus` shadow report is refreshed while idle.
const REPORT_EVERY: Duration = Duration::from_secs(6 * 3600);
/// Backoff before restarting the cloud link after a fatal session setup error.
const RUN_RETRY: Duration = Duration::from_secs(60);
/// Stack size for the cloud thread (carries TLS + OTA streaming downloads).
const CLOUD_STACK: usize = 16 * 1024;
/// Maximum results requested from cloud location search (matches picker rows).
const MAX_LOCATION_RESULTS: u8 = 7;

/// Commands sent from the UI thread to the cloud thread.
#[derive(Debug, Clone)]
pub enum UiToCloud {
    /// Ask the cloud Lambda for prayer times for `district_id`.
    RequestPrayers {
        district_id: String,
        have_until: Option<String>,
    },
    /// Ask the cloud Lambda to filter a lazy-cached location list.
    SearchLocation {
        req: u32,
        level: LocationLevel,
        parent: String,
        query: String,
    },
    /// Notify the cloud thread that local config changed on-device and
    /// `local_dirty` flags were persisted in NVS.
    LocalConfigChanged,
    /// Publish an updated `reported` shadow (e.g. after cache refresh, remote
    /// delta application, or error state change).
    ReportState { last_error: Option<String> },
}

/// Events delivered from the cloud thread to the UI thread.
#[derive(Debug, Clone)]
pub enum CloudToUi {
    PrayerPackReceived(PrayerPack),
    LocationResults(LocationSearchResponse),
    RemoteConfigDelta(DesiredConfigDelta),
}

/// UI-side handle for communicating with the background cloud thread.
pub struct CloudHandle {
    tx: Sender<UiToCloud>,
    rx: Receiver<CloudToUi>,
    pending: VecDeque<CloudToUi>,
    next_req: u32,
}

impl CloudHandle {
    pub fn send(&self, cmd: UiToCloud) {
        if let Err(e) = self.tx.send(cmd) {
            log::warn!("cloud: failed to send UI command: {e}");
        }
    }

    pub fn request_prayers(&self, district_id: String, have_until: Option<String>) {
        self.send(UiToCloud::RequestPrayers {
            district_id,
            have_until,
        });
    }

    pub fn notify_local_config_changed(&self) {
        self.send(UiToCloud::LocalConfigChanged);
    }

    pub fn report_state(&self, last_error: Option<String>) {
        self.send(UiToCloud::ReportState { last_error });
    }

    /// Starts a cloud location search and returns the monotonically increasing
    /// `req` id to match responses against.
    pub fn start_location_search(
        &mut self,
        level: LocationLevel,
        parent: String,
        query: String,
    ) -> u32 {
        self.next_req = self.next_req.wrapping_add(1).max(1);
        let req = self.next_req;
        self.send(UiToCloud::SearchLocation {
            req,
            level,
            parent,
            query,
        });
        req
    }

    /// Polls for the next UI event (draining any events stashed during modal
    /// waits first).
    pub fn try_recv(&mut self) -> Option<CloudToUi> {
        if let Some(ev) = self.pending.pop_front() {
            return Some(ev);
        }
        self.rx.try_recv().ok()
    }

    /// Waits up to `wait` for a [`LocationSearchResponse`] matching `expected_req`.
    /// Stale location replies are dropped; non-location events are stashed so the
    /// main loop processes them after exiting location setup.
    pub fn poll_location_response(
        &mut self,
        expected_req: u32,
        wait: Duration,
    ) -> Option<LocationSearchResponse> {
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left) {
                Ok(CloudToUi::LocationResults(resp)) => {
                    if resp.req == expected_req {
                        return Some(resp);
                    }
                    log::debug!(
                        "cloud: ignoring stale location response req={} (expected={})",
                        resp.req,
                        expected_req
                    );
                }
                Ok(other) => self.pending.push_back(other),
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    /// Waits up to `timeout` for a [`PrayerPack`] matching `district_id` (used
    /// for atomic location confirmation from the touchscreen). Unrelated events
    /// are stashed for the main loop.
    pub fn wait_for_prayer_pack(
        &mut self,
        district_id: &str,
        timeout: Duration,
    ) -> Option<PrayerPack> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            let step = left.min(Duration::from_millis(100));
            match self.rx.recv_timeout(step) {
                Ok(CloudToUi::PrayerPackReceived(pack)) if pack.id == district_id => {
                    return Some(pack);
                }
                Ok(other) => self.pending.push_back(other),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
    }
}

/// One line for the About page.
pub fn status_line() -> String {
    device_sdk::status()
}

/// Starts the cloud thread and returns a [`CloudHandle`] for UI ↔ Cloud
/// messaging. Call once WiFi is up; the thread waits for SNTP before TLS.
pub fn spawn(platform: Platform, nvs: EspDefaultNvsPartition) -> CloudHandle {
    let (ui_tx, ui_rx) = mpsc::channel::<UiToCloud>();
    let (cloud_tx, cloud_rx) = mpsc::channel::<CloudToUi>();

    let spawned = std::thread::Builder::new()
        .name("cloud".into())
        .stack_size(CLOUD_STACK)
        .spawn(move || {
            let mut state = CloudState::new();
            loop {
                // Never give up: a cloud link that stopped would mean no OTA
                // and no prayer updates until a power cycle.
                if let Err(e) = run(&platform, &nvs, &ui_rx, &cloud_tx, &mut state) {
                    log::error!("cloud: {e:#}");
                }
                // Keep draining UI commands while sleeping so channels don't pile up.
                let retry_until = Instant::now() + RUN_RETRY;
                while Instant::now() < retry_until {
                    while let Ok(cmd) = ui_rx.try_recv() {
                        state.enqueue_ui_command(cmd);
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
        });
    if let Err(e) = spawned {
        log::error!("could not start the cloud thread: {e}");
    }

    CloudHandle {
        tx: ui_tx,
        rx: cloud_rx,
        pending: VecDeque::new(),
        next_req: 0,
    }
}

#[derive(Debug, Clone)]
enum OutboxItem {
    ShadowUpdate { clear_dirty: bool, get_after: bool },
    ShadowGet,
    RequestPrayers(PrayerRequest),
    SearchLocation(LocationSearchRequest),
}

struct CloudState {
    outbox: VecDeque<OutboxItem>,
    last_error: Option<String>,
    last_report: Instant,
    next_publish_at: Instant,
    backoff_secs: u64,
}

impl CloudState {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            outbox: VecDeque::new(),
            last_error: None,
            last_report: now,
            next_publish_at: now,
            backoff_secs: 2,
        }
    }

    fn enqueue_ui_command(&mut self, cmd: UiToCloud) {
        match cmd {
            UiToCloud::RequestPrayers {
                district_id,
                have_until,
            } => {
                self.outbox
                    .retain(|item| !matches!(item, OutboxItem::RequestPrayers(_)));
                self.outbox
                    .push_back(OutboxItem::RequestPrayers(PrayerRequest {
                        district_id,
                        have_until,
                    }));
            }
            UiToCloud::SearchLocation {
                req,
                level,
                parent,
                query,
            } => {
                self.outbox
                    .retain(|item| !matches!(item, OutboxItem::SearchLocation(_)));
                let item = OutboxItem::SearchLocation(LocationSearchRequest {
                    req,
                    level,
                    parent,
                    q: query,
                    limit: MAX_LOCATION_RESULTS,
                });
                // Interactive search goes ahead of background shadow reports
                // unless a dirty-clearing sync is at the front.
                let keep_front = matches!(
                    self.outbox.front(),
                    Some(OutboxItem::ShadowUpdate {
                        clear_dirty: true,
                        ..
                    })
                );
                if keep_front {
                    self.outbox.insert(1, item);
                } else {
                    self.outbox.push_front(item);
                }
            }
            UiToCloud::LocalConfigChanged => {
                self.queue_shadow_update(true, false);
            }
            UiToCloud::ReportState { last_error } => {
                self.last_error = last_error;
                self.queue_shadow_update(false, false);
            }
        }
    }

    fn queue_shadow_update(&mut self, clear_dirty: bool, get_after: bool) {
        for item in &mut self.outbox {
            if let OutboxItem::ShadowUpdate {
                clear_dirty: cd,
                get_after: ga,
            } = item
            {
                *cd |= clear_dirty;
                *ga |= get_after;
                return;
            }
        }
        let item = OutboxItem::ShadowUpdate {
            clear_dirty,
            get_after,
        };
        if clear_dirty && get_after {
            self.outbox.push_front(item);
        } else {
            self.outbox.push_back(item);
        }
    }

    fn queue_shadow_get(&mut self) {
        if !self
            .outbox
            .iter()
            .any(|item| matches!(item, OutboxItem::ShadowGet))
        {
            self.outbox.push_back(OutboxItem::ShadowGet);
        }
    }
}

struct Topics {
    prayers_cmd: String,
    location_cmd: String,
    shadow_get: String,
    shadow_get_accepted: String,
    shadow_get_rejected: String,
    shadow_update: String,
    shadow_update_delta: String,
    shadow_update_rejected: String,
    prayers_req: String,
    location_req: String,
}

impl Topics {
    fn new(thing: &str) -> Self {
        Self {
            prayers_cmd: wire::prayers_cmd_topic(thing),
            location_cmd: wire::location_cmd_topic(thing),
            shadow_get: wire::shadow_get_topic(thing),
            shadow_get_accepted: wire::shadow_get_accepted_topic(thing),
            shadow_get_rejected: wire::shadow_get_rejected_topic(thing),
            shadow_update: wire::shadow_update_topic(thing),
            shadow_update_delta: wire::shadow_update_delta_topic(thing),
            shadow_update_rejected: wire::shadow_update_rejected_topic(thing),
            prayers_req: wire::prayers_request_topic(thing),
            location_req: wire::location_request_topic(thing),
        }
    }

    fn subscriptions(&self) -> [&str; 6] {
        [
            &self.prayers_cmd,
            &self.location_cmd,
            &self.shadow_get_accepted,
            &self.shadow_get_rejected,
            &self.shadow_update_delta,
            &self.shadow_update_rejected,
        ]
    }
}

fn run(
    platform: &Platform,
    nvs: &EspDefaultNvsPartition,
    ui_rx: &Receiver<UiToCloud>,
    cloud_tx: &Sender<CloudToUi>,
    state: &mut CloudState,
) -> anyhow::Result<()> {
    // TLS checks certificate dates: wait for SNTP, which the UI started.
    while !device_sdk::clock_is_set() {
        while let Ok(cmd) = ui_rx.try_recv() {
            state.enqueue_ui_command(cmd);
        }
        std::thread::sleep(Duration::from_secs(2));
    }

    let identity = platform.identity()?;
    let mut session = platform.connect(&identity, &Default::default())?;
    let topics = Topics::new(session.thing_name());

    // Session::connect already reached CONNACK without emitting Event::Connected
    // on poll(), so initialize subscriptions and shadow sync immediately.
    on_connected(&session, &topics, nvs, state);

    loop {
        while let Ok(cmd) = ui_rx.try_recv() {
            state.enqueue_ui_command(cmd);
        }

        drain_outbox(&session, &topics, nvs, state);

        match session.poll(Duration::from_millis(100)) {
            Some(Event::Connected) => {
                on_connected(&session, &topics, nvs, state);
            }
            Some(Event::Message { topic, data }) => {
                handle_message(&topic, &data, &topics, cloud_tx);
            }
            Some(Event::Restart) => device_sdk::restart_into_update(),
            Some(Event::Disconnected) | None => {}
        }

        if session.is_connected() && state.last_report.elapsed() >= REPORT_EVERY {
            state.queue_shadow_update(false, false);
            state.last_report = Instant::now();
        }
    }
}

fn on_connected(
    session: &Session,
    topics: &Topics,
    nvs: &EspDefaultNvsPartition,
    state: &mut CloudState,
) {
    for sub in topics.subscriptions() {
        if let Err(e) = session.client().subscribe(sub) {
            log::warn!("cloud: subscribe {sub} failed: {e:#}");
        }
    }

    let dirty = crate::settings::open(nvs.clone())
        .map(|s| crate::settings::load_dirty(&s))
        .unwrap_or_default();

    if !dirty.is_empty() {
        // Offline local changes win over stale desired state: report + clear
        // desired.config.<field> FIRST, then issue shadow/get once that succeeds.
        log::info!("cloud: reconciling local_dirty={dirty:?} before reading shadow desired state");
        state
            .outbox
            .retain(|item| !matches!(item, OutboxItem::ShadowGet));
        state.queue_shadow_update(true, true);
    } else {
        state.queue_shadow_get();
        state.queue_shadow_update(false, false);
    }
    state.last_report = Instant::now();
}

fn handle_message(topic: &str, data: &[u8], topics: &Topics, cloud_tx: &Sender<CloudToUi>) {
    if topic == topics.prayers_cmd {
        if data.is_empty() {
            return;
        }
        match serde_json::from_slice::<PrayerPack>(data) {
            Ok(pack) => {
                log::info!(
                    "cloud: received prayer pack id={} days={} error={:?}",
                    pack.id,
                    pack.d.len(),
                    pack.error
                );
                let _ = cloud_tx.send(CloudToUi::PrayerPackReceived(pack));
            }
            Err(e) => log::warn!("cloud: malformed prayer pack on {topic}: {e}"),
        }
    } else if topic == topics.location_cmd {
        match serde_json::from_slice::<LocationSearchResponse>(data) {
            Ok(resp) => {
                log::info!(
                    "cloud: received location results req={} items={} truncated={} error={:?}",
                    resp.req,
                    resp.items.len(),
                    resp.truncated,
                    resp.error
                );
                let _ = cloud_tx.send(CloudToUi::LocationResults(resp));
            }
            Err(e) => log::warn!("cloud: malformed location response on {topic}: {e}"),
        }
    } else if topic == topics.shadow_get_accepted || topic == topics.shadow_update_delta {
        let is_delta = topic == topics.shadow_update_delta;
        match wire::parse_shadow_delta(is_delta, data) {
            Ok(Some(delta)) => {
                log::info!("cloud: received vaktus shadow delta: {delta:?}");
                let _ = cloud_tx.send(CloudToUi::RemoteConfigDelta(delta));
            }
            Ok(None) => {}
            Err(e) => log::warn!("cloud: malformed shadow delta on {topic}: {e}"),
        }
    } else if topic == topics.shadow_get_rejected {
        log::info!(
            "cloud: vaktus shadow get rejected (may not exist yet): {}",
            String::from_utf8_lossy(data)
        );
    } else if topic == topics.shadow_update_rejected {
        log::warn!(
            "cloud: vaktus shadow update rejected: {}",
            String::from_utf8_lossy(data)
        );
    }
}

fn drain_outbox(
    session: &Session,
    topics: &Topics,
    nvs: &EspDefaultNvsPartition,
    state: &mut CloudState,
) {
    if !session.is_connected() || Instant::now() < state.next_publish_at {
        return;
    }
    let Some(item) = state.outbox.front().cloned() else {
        return;
    };

    let (topic, payload, clear_dirty, get_after) = match &item {
        OutboxItem::ShadowUpdate {
            clear_dirty,
            get_after,
        } => {
            let dirty = if *clear_dirty {
                crate::settings::open(nvs.clone())
                    .map(|s| crate::settings::load_dirty(&s))
                    .unwrap_or_default()
            } else {
                LocalDirty::default()
            };
            let report = build_report(nvs, state.last_error.clone());
            let body = wire::shadow_report_clearing_desired(&report, dirty);
            (
                topics.shadow_update.as_str(),
                body,
                !dirty.is_empty(),
                *get_after,
            )
        }
        OutboxItem::ShadowGet => (topics.shadow_get.as_str(), Vec::new(), false, false),
        OutboxItem::RequestPrayers(req) => {
            let body = serde_json::to_vec(req).expect("serializable");
            (topics.prayers_req.as_str(), body, false, false)
        }
        OutboxItem::SearchLocation(req) => {
            let body = serde_json::to_vec(req).expect("serializable");
            (topics.location_req.as_str(), body, false, false)
        }
    };

    match session.publish(topic, &payload) {
        Ok(()) => {
            state.outbox.pop_front();
            state.backoff_secs = 2;
            state.next_publish_at = Instant::now();
            if clear_dirty {
                if let Ok(settings_nvs) = crate::settings::open(nvs.clone()) {
                    crate::settings::clear_dirty(&settings_nvs);
                }
            }
            if get_after {
                state.queue_shadow_get();
            }
            if matches!(item, OutboxItem::ShadowUpdate { .. }) {
                state.last_report = Instant::now();
            }
        }
        Err(e) => {
            let msg = format!("{e:#}");
            if let Some(wait_s) = rate_limit_retry_secs(&msg) {
                let delay = wait_s.clamp(1, 15).max(state.backoff_secs);
                log::warn!("cloud: rate-limited publishing {topic}, retrying in {delay}s");
                state.next_publish_at = Instant::now() + Duration::from_secs(delay);
                state.backoff_secs = (state.backoff_secs * 2).min(15);
            } else {
                log::warn!("cloud: publish to {topic} failed: {msg}; retrying in 3s");
                state.next_publish_at = Instant::now() + Duration::from_secs(3);
            }
        }
    }
}

fn rate_limit_retry_secs(err_msg: &str) -> Option<u64> {
    if !err_msg.contains("publish limit reached") {
        return None;
    }
    if let Some(rest) = err_msg.split("next slot in ").nth(1) {
        if let Some(num) = rest.split_whitespace().next() {
            if let Ok(s) = num.parse::<u64>() {
                return Some(s.saturating_add(1));
            }
        }
    }
    Some(2)
}

fn build_report(nvs: &EspDefaultNvsPartition, last_error: Option<String>) -> wire::Report {
    let location = crate::location::open(nvs.clone())
        .map(|n| crate::location::load(&n))
        .unwrap_or_default();
    let settings = crate::settings::open(nvs.clone())
        .map(|n| crate::settings::load(&n))
        .unwrap_or_default();
    let prayer_cache = crate::cache::open(nvs.clone())
        .ok()
        .and_then(|n| crate::cache::load(&n))
        .and_then(|pack| PrayerCacheSummary::from_pack(&pack));

    let free_heap = unsafe { esp_idf_svc::sys::esp_get_free_heap_size() };
    let largest_block = unsafe {
        esp_idf_svc::sys::heap_caps_get_largest_free_block(esp_idf_svc::sys::MALLOC_CAP_8BIT)
    };
    log::info!("cloud: heap free={free_heap} B, largest_8bit_block={largest_block} B");

    wire::Report {
        product: crate::PLATFORM.id,
        fw: crate::PLATFORM.fw_version.into(),
        slot: device_sdk::running_slot(),
        secure_element: device_sdk::secure_element_serial().unwrap_or_default(),
        free_heap,
        location: None,
        location_id: None,
        language: None,
        config: DeviceConfig::new(
            settings.language,
            settings.date_mode,
            location,
            settings.backlight,
        ),
        prayer_cache,
        last_error,
    }
}
