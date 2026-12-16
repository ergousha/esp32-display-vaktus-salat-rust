//! The product's own cloud wire format: the `vaktus` named shadow (`reported` /
//! `desired` delta), Basic Ingest request topics, and `cmd/<thing>/*` response
//! topics.
//!
//! Everything the platform defines (enrolment, OTA, the `platform` shadow) is
//! in `iot-device-sdk`; this module holds only what Vaktus adds on top. Pure,
//! so it is tested on the host.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::backlight::{BacklightConfig, MAX_BRIGHTNESS_PERCENT, MIN_BRIGHTNESS_PERCENT};
use crate::language::Language;
use crate::location::SelectedLocation;
use crate::prayer_times::PrayerPack;

/// This firmware's product on the platform: its releases live under
/// `s3://<bucket>/vaktus/`, its registry records and provisioning template
/// carry this id, and an OTA job naming another product is refused.
pub const PRODUCT: &str = "vaktus";

/// Named shadow the device synchronizes its configuration and status in.
pub const SHADOW_NAME: &str = "vaktus";

/// Which calendar the header's date is shown in. Persisted as a single byte in
/// NVS and synchronized via `vaktus` shadow `config.date_mode`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum DateMode {
    #[default]
    Miladi,
    Hijri,
}

impl DateMode {
    pub fn to_u8(self) -> u8 {
        match self {
            DateMode::Miladi => 0,
            DateMode::Hijri => 1,
        }
    }

    pub fn from_u8(value: u8) -> Self {
        match value {
            1 => DateMode::Hijri,
            _ => DateMode::Miladi,
        }
    }

    pub fn as_code(self) -> &'static str {
        match self {
            DateMode::Miladi => "miladi",
            DateMode::Hijri => "hijri",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code.trim() {
            "miladi" => Some(DateMode::Miladi),
            "hijri" => Some(DateMode::Hijri),
            _ => None,
        }
    }
}

// --- Topic helpers ---

/// `$aws/things/{thing}/shadow/name/vaktus/get`.
pub fn shadow_get_topic(thing: &str) -> String {
    format!("$aws/things/{thing}/shadow/name/{SHADOW_NAME}/get")
}

/// `$aws/things/{thing}/shadow/name/vaktus/get/accepted`.
pub fn shadow_get_accepted_topic(thing: &str) -> String {
    format!("$aws/things/{thing}/shadow/name/{SHADOW_NAME}/get/accepted")
}

/// `$aws/things/{thing}/shadow/name/vaktus/get/rejected`.
pub fn shadow_get_rejected_topic(thing: &str) -> String {
    format!("$aws/things/{thing}/shadow/name/{SHADOW_NAME}/get/rejected")
}

/// `$aws/things/{thing}/shadow/name/vaktus/update`.
pub fn shadow_update_topic(thing: &str) -> String {
    format!("$aws/things/{thing}/shadow/name/{SHADOW_NAME}/update")
}

/// `$aws/things/{thing}/shadow/name/vaktus/update/delta`.
pub fn shadow_update_delta_topic(thing: &str) -> String {
    format!("$aws/things/{thing}/shadow/name/{SHADOW_NAME}/update/delta")
}

/// `$aws/things/{thing}/shadow/name/vaktus/update/rejected`.
pub fn shadow_update_rejected_topic(thing: &str) -> String {
    format!("$aws/things/{thing}/shadow/name/{SHADOW_NAME}/update/rejected")
}

/// Basic Ingest uplink topic for prayer-time requests (`$aws/rules/vaktus_prayers/{thing}`).
pub fn prayers_request_topic(thing: &str) -> String {
    format!("$aws/rules/{PRODUCT}_prayers/{thing}")
}

/// Basic Ingest uplink topic for location search requests (`$aws/rules/vaktus_location/{thing}`).
pub fn location_request_topic(thing: &str) -> String {
    format!("$aws/rules/{PRODUCT}_location/{thing}")
}

/// Downlink topic for retained prayer packs (`cmd/{thing}/prayers`).
pub fn prayers_cmd_topic(thing: &str) -> String {
    format!("cmd/{thing}/prayers")
}

/// Downlink topic for location search results (`cmd/{thing}/location`).
pub fn location_cmd_topic(thing: &str) -> String {
    format!("cmd/{thing}/location")
}

// --- Prayer request payload ---

/// Request published by the device to `$aws/rules/vaktus_prayers/<thing>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrayerRequest {
    pub district_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub have_until: Option<String>,
}

// --- Shadow models ---

/// Device configuration synchronized under `state.{reported,desired}.config`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceConfig {
    pub language: String,
    pub date_mode: String,
    pub location: SelectedLocation,
    #[serde(default)]
    pub backlight: BacklightConfig,
}

impl DeviceConfig {
    pub fn new(
        language: Language,
        date_mode: DateMode,
        location: SelectedLocation,
        backlight: BacklightConfig,
    ) -> Self {
        Self {
            language: language.as_code().to_string(),
            date_mode: date_mode.as_code().to_string(),
            location,
            backlight: backlight.sanitized(),
        }
    }
}

/// Summary of the currently cached prayer-time pack reported in the shadow.
/// Dates are always ISO `YYYY-MM-DD`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrayerCacheSummary {
    pub district_id: String,
    pub valid_from: String,
    pub valid_until: String,
    pub days: u16,
}

impl PrayerCacheSummary {
    pub fn from_pack(pack: &PrayerPack) -> Option<Self> {
        if !pack.is_valid_data() {
            return None;
        }
        Some(Self {
            district_id: pack.id.clone(),
            valid_from: pack.valid_from.clone(),
            valid_until: pack.valid_until.clone(),
            days: pack.d.len().min(u16::MAX as usize) as u16,
        })
    }
}

/// What the device reports in its `vaktus` named shadow.
///
/// The legacy top-level `location`, `location_id`, and `language` fields are
/// always serialized as `null` so AWS IoT Shadow merge removes them cleanly
/// after upgrading from pre-cloud firmware.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    pub product: &'static str,
    /// Running firmware version.
    pub fw: String,
    /// Running OTA slot, e.g. `ota_0`.
    pub slot: String,
    /// ATECC608B serial number, hex.
    pub secure_element: String,
    pub free_heap: u32,
    /// Legacy top-level key cleared with `null`.
    pub location: Option<()>,
    /// Legacy top-level key cleared with `null`.
    pub location_id: Option<()>,
    /// Legacy top-level key cleared with `null`.
    pub language: Option<()>,
    pub config: DeviceConfig,
    pub prayer_cache: Option<PrayerCacheSummary>,
    pub last_error: Option<String>,
}

/// Flags tracking which config fields were changed locally on the device
/// (possibly while offline) and must clear any stale `desired.config.<field>`
/// on AWS IoT before applying incoming shadow deltas.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LocalDirty {
    pub language: bool,
    pub date_mode: bool,
    pub location: bool,
    pub backlight: bool,
}

impl LocalDirty {
    pub fn is_empty(self) -> bool {
        !self.language && !self.date_mode && !self.location && !self.backlight
    }

    pub fn merge(self, other: Self) -> Self {
        Self {
            language: self.language || other.language,
            date_mode: self.date_mode || other.date_mode,
            location: self.location || other.location,
            backlight: self.backlight || other.backlight,
        }
    }

    pub fn to_u8(self) -> u8 {
        (u8::from(self.language))
            | (u8::from(self.date_mode) << 1)
            | (u8::from(self.location) << 2)
            | (u8::from(self.backlight) << 3)
    }

    pub fn from_u8(bits: u8) -> Self {
        Self {
            language: (bits & 0b0001) != 0,
            date_mode: (bits & 0b0010) != 0,
            location: (bits & 0b0100) != 0,
            backlight: (bits & 0b1000) != 0,
        }
    }
}

/// Shadow update payload: `{"state":{"reported":{..}}}`.
pub fn shadow_report(report: &Report) -> Vec<u8> {
    shadow_report_clearing_desired(report, LocalDirty::default())
}

/// Shadow update payload that reports `report` and, for every field flagged in
/// `dirty`, also sets `state.desired.config.<field>: null` so a stale remote
/// `desired` value never overwrites a newer local on-device change.
pub fn shadow_report_clearing_desired(report: &Report, dirty: LocalDirty) -> Vec<u8> {
    let mut state = Map::new();
    state.insert(
        "reported".to_string(),
        serde_json::to_value(report).expect("serializable"),
    );
    if !dirty.is_empty() {
        let mut desired_cfg = Map::new();
        if dirty.language {
            desired_cfg.insert("language".to_string(), Value::Null);
        }
        if dirty.date_mode {
            desired_cfg.insert("date_mode".to_string(), Value::Null);
        }
        if dirty.location {
            desired_cfg.insert("location".to_string(), Value::Null);
        }
        if dirty.backlight {
            desired_cfg.insert("backlight".to_string(), Value::Null);
        }
        let mut desired = Map::new();
        desired.insert("config".to_string(), Value::Object(desired_cfg));
        state.insert("desired".to_string(), Value::Object(desired));
    }
    let mut root = Map::new();
    root.insert("state".to_string(), Value::Object(state));
    serde_json::to_vec(&Value::Object(root)).expect("serializable")
}

// --- Partial (leaf-only) shadow delta parsing & merging ---

/// Partial location leaf fields from an AWS IoT shadow delta.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct LocationDelta {
    pub country_id: Option<String>,
    pub country_name: Option<String>,
    pub city_id: Option<String>,
    pub city_name: Option<String>,
    pub district_id: Option<String>,
    pub district_name: Option<String>,
}

impl LocationDelta {
    pub fn is_empty(&self) -> bool {
        self.country_id.is_none()
            && self.country_name.is_none()
            && self.city_id.is_none()
            && self.city_name.is_none()
            && self.district_id.is_none()
            && self.district_name.is_none()
    }
}

/// Partial backlight leaf fields from an AWS IoT shadow delta.
///
/// Each field is captured as a raw [`serde_json::Value`] so wrong JSON types
/// (e.g. `"50"`, `50.5`, `"true"`, or out-of-range integers) are reported in
/// [`AppliedDelta::errors`] without failing deserialization of the entire
/// shadow delta or dropping sibling `language` / `date_mode` / `location`
/// updates.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct BacklightDelta {
    pub auto_dim: Option<Value>,
    pub day: Option<Value>,
    pub evening: Option<Value>,
    pub night: Option<Value>,
    pub manual: Option<Value>,
}

impl BacklightDelta {
    pub fn is_empty(&self) -> bool {
        self.auto_dim.is_none()
            && self.day.is_none()
            && self.evening.is_none()
            && self.night.is_none()
            && self.manual.is_none()
    }
}

/// Partial `config` object from `update/delta` (`state.config`) or
/// `get/accepted` (`state.delta.config`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct DesiredConfigDelta {
    pub language: Option<String>,
    pub date_mode: Option<String>,
    pub location: Option<LocationDelta>,
    pub backlight: Option<BacklightDelta>,
}

impl DesiredConfigDelta {
    pub fn is_empty(&self) -> bool {
        self.language.is_none()
            && self.date_mode.is_none()
            && self.location.as_ref().is_none_or(LocationDelta::is_empty)
            && self.backlight.as_ref().is_none_or(BacklightDelta::is_empty)
    }

    /// Merges the partial leaf fields in `self` onto the device's current
    /// configuration and validates each changed field.
    pub fn apply_delta(
        &self,
        current_language: Language,
        current_date_mode: DateMode,
        current_location: &SelectedLocation,
        current_backlight: BacklightConfig,
    ) -> AppliedDelta {
        let mut out = AppliedDelta::default();

        if let Some(ref lang_code) = self.language {
            match Language::from_code(lang_code) {
                Some(lang) if lang != current_language => out.language = Some(lang),
                Some(_) => {}
                None => out.errors.push(format!("invalid_language:{lang_code}")),
            }
        }

        if let Some(ref mode_code) = self.date_mode {
            match DateMode::from_code(mode_code) {
                Some(mode) if mode != current_date_mode => out.date_mode = Some(mode),
                Some(_) => {}
                None => out.errors.push(format!("invalid_date_mode:{mode_code}")),
            }
        }

        if let Some(ref loc_delta) = self.location {
            if !loc_delta.is_empty() {
                let mut merged = current_location.clone();
                if let Some(ref v) = loc_delta.country_id {
                    merged.country_id = v.trim().to_string();
                }
                if let Some(ref v) = loc_delta.country_name {
                    merged.country_name = v.trim().to_string();
                }
                if let Some(ref v) = loc_delta.city_id {
                    merged.city_id = v.trim().to_string();
                }
                if let Some(ref v) = loc_delta.city_name {
                    merged.city_name = v.trim().to_string();
                }
                if let Some(ref v) = loc_delta.district_id {
                    merged.district_id = v.trim().to_string();
                }
                if let Some(ref v) = loc_delta.district_name {
                    merged.district_name = v.trim().to_string();
                }
                if merged.is_fully_valid() {
                    if merged != *current_location {
                        out.location = Some(merged);
                    }
                } else {
                    out.errors.push("invalid_location".to_string());
                }
            }
        }

        if let Some(ref bl_delta) = self.backlight {
            if !bl_delta.is_empty() {
                let current = current_backlight.sanitized();
                let mut merged = current;
                if let Some(ref raw_auto) = bl_delta.auto_dim {
                    match raw_auto.as_bool() {
                        Some(auto_dim) => merged.auto_dim = auto_dim,
                        None => out
                            .errors
                            .push(format!("invalid_backlight_auto_dim:{raw_auto}")),
                    }
                }
                apply_backlight_percent(
                    bl_delta.day.as_ref(),
                    "day",
                    &mut merged.day,
                    &mut out.errors,
                );
                apply_backlight_percent(
                    bl_delta.evening.as_ref(),
                    "evening",
                    &mut merged.evening,
                    &mut out.errors,
                );
                apply_backlight_percent(
                    bl_delta.night.as_ref(),
                    "night",
                    &mut merged.night,
                    &mut out.errors,
                );
                apply_backlight_percent(
                    bl_delta.manual.as_ref(),
                    "manual",
                    &mut merged.manual,
                    &mut out.errors,
                );
                if merged != current {
                    out.backlight = Some(merged);
                }
            }
        }

        out
    }
}

fn apply_backlight_percent(
    candidate: Option<&Value>,
    field: &str,
    target: &mut u8,
    errors: &mut Vec<String>,
) {
    if let Some(raw) = candidate {
        if let Some(val) = raw.as_i64() {
            if (i64::from(MIN_BRIGHTNESS_PERCENT)..=i64::from(MAX_BRIGHTNESS_PERCENT))
                .contains(&val)
            {
                *target = val as u8;
                return;
            }
        }
        errors.push(format!("invalid_backlight_{field}:{raw}"));
    }
}

/// Validated changes extracted from a [`DesiredConfigDelta`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppliedDelta {
    pub language: Option<Language>,
    pub date_mode: Option<DateMode>,
    pub location: Option<SelectedLocation>,
    pub backlight: Option<BacklightConfig>,
    pub errors: Vec<String>,
}

/// Parses a `vaktus` shadow `update/delta` (`is_delta_topic = true`) or
/// `get/accepted` (`is_delta_topic = false`) payload into an optional
/// [`DesiredConfigDelta`]. Returns `Ok(None)` when there is no pending config delta.
pub fn parse_shadow_delta(
    is_delta_topic: bool,
    payload: &[u8],
) -> Result<Option<DesiredConfigDelta>, serde_json::Error> {
    let root: Value = serde_json::from_slice(payload)?;
    let cfg_val = if is_delta_topic {
        root.get("state").and_then(|s| s.get("config"))
    } else {
        root.get("state")
            .and_then(|s| s.get("delta"))
            .and_then(|d| d.get("config"))
    };
    let Some(cfg_val) = cfg_val else {
        return Ok(None);
    };
    if cfg_val.is_null() {
        return Ok(None);
    }
    let delta: DesiredConfigDelta = serde_json::from_value(cfg_val.clone())?;
    if delta.is_empty() {
        Ok(None)
    } else {
        Ok(Some(delta))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_report() -> Report {
        Report {
            product: PRODUCT,
            fw: "0.10.0".into(),
            slot: "ota_0".into(),
            secure_element: "0123C471D3B627CFEE".into(),
            free_heap: 82_000,
            location: None,
            location_id: None,
            language: None,
            config: DeviceConfig::new(
                Language::Turkish,
                DateMode::Miladi,
                SelectedLocation::default_haarlem(),
                BacklightConfig::default(),
            ),
            prayer_cache: Some(PrayerCacheSummary {
                district_id: "13877".into(),
                valid_from: "2026-12-09".into(),
                valid_until: "2027-01-09".into(),
                days: 32,
            }),
            last_error: None,
        }
    }

    #[test]
    fn report_clears_legacy_top_level_keys_and_includes_config() {
        let report = sample_report();
        let v: Value = serde_json::from_slice(&shadow_report(&report)).unwrap();
        let rep = &v["state"]["reported"];
        assert_eq!(rep["product"], "vaktus");
        assert_eq!(rep["fw"], "0.10.0");
        assert!(rep.get("location").unwrap().is_null());
        assert!(rep.get("location_id").unwrap().is_null());
        assert!(rep.get("language").unwrap().is_null());
        assert!(rep.get("last_error").unwrap().is_null());
        assert_eq!(rep["config"]["language"], "tr");
        assert_eq!(rep["config"]["date_mode"], "miladi");
        assert_eq!(rep["config"]["location"]["district_id"], "13877");
        assert_eq!(rep["config"]["backlight"]["auto_dim"], true);
        assert_eq!(rep["config"]["backlight"]["day"], 100);
        assert_eq!(rep["config"]["backlight"]["evening"], 75);
        assert_eq!(rep["config"]["backlight"]["night"], 50);
        assert_eq!(rep["config"]["backlight"]["manual"], 100);
        assert_eq!(rep["prayer_cache"]["valid_until"], "2027-01-09");
        assert_eq!(rep["prayer_cache"]["days"], 32);
        assert!(v["state"].get("desired").is_none());
    }

    #[test]
    fn report_clearing_desired_sets_only_dirty_fields_to_null() {
        let report = sample_report();
        let dirty = LocalDirty {
            language: true,
            date_mode: false,
            location: true,
            backlight: true,
        };
        let v: Value =
            serde_json::from_slice(&shadow_report_clearing_desired(&report, dirty)).unwrap();
        let desired_cfg = &v["state"]["desired"]["config"];
        assert!(desired_cfg.get("language").unwrap().is_null());
        assert!(desired_cfg.get("date_mode").is_none());
        assert!(desired_cfg.get("location").unwrap().is_null());
        assert!(desired_cfg.get("backlight").unwrap().is_null());
    }

    #[test]
    fn partial_leaf_only_delta_merges_onto_current_location() {
        // Same country & city (Netherlands/721), only district changed.
        let payload = br#"{
            "state": {
                "config": {
                    "language": "en",
                    "location": {
                        "district_id": "13801",
                        "district_name": "AMSTERDAM"
                    }
                }
            }
        }"#;
        let delta = parse_shadow_delta(true, payload).unwrap().unwrap();
        let applied = delta.apply_delta(
            Language::Turkish,
            DateMode::Miladi,
            &SelectedLocation::default_haarlem(),
            BacklightConfig::default(),
        );
        assert!(applied.errors.is_empty());
        assert_eq!(applied.language, Some(Language::English));
        assert_eq!(applied.date_mode, None);
        assert_eq!(applied.backlight, None);
        let loc = applied.location.unwrap();
        assert_eq!(loc.country_id, "4");
        assert_eq!(loc.city_id, "721");
        assert_eq!(loc.district_id, "13801");
        assert_eq!(loc.district_name, "AMSTERDAM");
    }

    #[test]
    fn partial_backlight_delta_merges_and_validates_bounds() {
        let payload = br#"{
            "state": {
                "config": {
                    "backlight": {
                        "auto_dim": false,
                        "night": 35,
                        "manual": 80
                    }
                }
            }
        }"#;
        let delta = parse_shadow_delta(true, payload).unwrap().unwrap();
        let applied = delta.apply_delta(
            Language::Turkish,
            DateMode::Miladi,
            &SelectedLocation::default_haarlem(),
            BacklightConfig::default(),
        );
        assert!(applied.errors.is_empty());
        assert_eq!(
            applied.backlight,
            Some(BacklightConfig {
                auto_dim: false,
                day: 100,
                evening: 75,
                night: 35,
                manual: 80,
            })
        );

        let bad_payload = br#"{
            "state": {
                "config": {
                    "backlight": {
                        "day": 150,
                        "evening": 5,
                        "night": -10,
                        "manual": 40
                    }
                }
            }
        }"#;
        let bad_delta = parse_shadow_delta(true, bad_payload).unwrap().unwrap();
        let bad_applied = bad_delta.apply_delta(
            Language::Turkish,
            DateMode::Miladi,
            &SelectedLocation::default_haarlem(),
            BacklightConfig::default(),
        );
        // Valid leaf field (`manual: 40`) still applies; out-of-range fields are rejected.
        assert_eq!(
            bad_applied.backlight,
            Some(BacklightConfig {
                manual: 40,
                ..Default::default()
            })
        );
        assert_eq!(
            bad_applied.errors,
            vec![
                "invalid_backlight_day:150",
                "invalid_backlight_evening:5",
                "invalid_backlight_night:-10",
            ]
        );

        // Wrong JSON types (string, float, stringified bool, >i32) must not
        // fail deserialization of the entire delta or drop valid siblings.
        let mistyped_payload = br#"{
            "state": {
                "config": {
                    "language": "en",
                    "backlight": {
                        "auto_dim": "true",
                        "day": "50",
                        "evening": 50.5,
                        "night": 99999999999,
                        "manual": 60
                    }
                }
            }
        }"#;
        let mistyped_delta = parse_shadow_delta(true, mistyped_payload).unwrap().unwrap();
        let mistyped_applied = mistyped_delta.apply_delta(
            Language::Turkish,
            DateMode::Miladi,
            &SelectedLocation::default_haarlem(),
            BacklightConfig::default(),
        );
        assert_eq!(mistyped_applied.language, Some(Language::English));
        assert_eq!(
            mistyped_applied.backlight,
            Some(BacklightConfig {
                manual: 60,
                ..Default::default()
            })
        );
        assert_eq!(
            mistyped_applied.errors,
            vec![
                r#"invalid_backlight_auto_dim:"true""#,
                r#"invalid_backlight_day:"50""#,
                "invalid_backlight_evening:50.5",
                "invalid_backlight_night:99999999999",
            ]
        );
    }

    #[test]
    fn get_accepted_reads_nested_state_delta_config() {
        let payload = br#"{
            "state": {
                "desired": {"config": {"date_mode": "hijri"}},
                "reported": {"config": {"date_mode": "miladi"}},
                "delta": {"config": {"date_mode": "hijri"}}
            }
        }"#;
        let delta = parse_shadow_delta(false, payload).unwrap().unwrap();
        let applied = delta.apply_delta(
            Language::Turkish,
            DateMode::Miladi,
            &SelectedLocation::default_haarlem(),
            BacklightConfig::default(),
        );
        assert_eq!(applied.date_mode, Some(DateMode::Hijri));
        assert!(applied.errors.is_empty());

        // No delta in get/accepted -> None
        let synced = br#"{"state": {"reported": {"config": {"date_mode": "miladi"}}}}"#;
        assert_eq!(parse_shadow_delta(false, synced).unwrap(), None);
    }

    #[test]
    fn invalid_delta_fields_produce_errors_without_applying() {
        let payload = br#"{
            "state": {
                "config": {
                    "language": "de",
                    "date_mode": "lunar",
                    "location": {
                        "district_id": "not-numeric",
                        "district_name": ""
                    }
                }
            }
        }"#;
        let delta = parse_shadow_delta(true, payload).unwrap().unwrap();
        let applied = delta.apply_delta(
            Language::Turkish,
            DateMode::Miladi,
            &SelectedLocation::default_haarlem(),
            BacklightConfig::default(),
        );
        assert_eq!(applied.language, None);
        assert_eq!(applied.date_mode, None);
        assert_eq!(applied.location, None);
        assert_eq!(applied.backlight, None);
        assert_eq!(applied.errors.len(), 3);
    }

    #[test]
    fn topic_helpers_match_platform_contract() {
        let t = "38182B8456F4";
        assert_eq!(
            shadow_get_topic(t),
            "$aws/things/38182B8456F4/shadow/name/vaktus/get"
        );
        assert_eq!(
            shadow_get_accepted_topic(t),
            "$aws/things/38182B8456F4/shadow/name/vaktus/get/accepted"
        );
        assert_eq!(
            shadow_get_rejected_topic(t),
            "$aws/things/38182B8456F4/shadow/name/vaktus/get/rejected"
        );
        assert_eq!(
            shadow_update_topic(t),
            "$aws/things/38182B8456F4/shadow/name/vaktus/update"
        );
        assert_eq!(
            shadow_update_delta_topic(t),
            "$aws/things/38182B8456F4/shadow/name/vaktus/update/delta"
        );
        assert_eq!(
            shadow_update_rejected_topic(t),
            "$aws/things/38182B8456F4/shadow/name/vaktus/update/rejected"
        );
        assert_eq!(
            prayers_request_topic(t),
            "$aws/rules/vaktus_prayers/38182B8456F4"
        );
        assert_eq!(
            location_request_topic(t),
            "$aws/rules/vaktus_location/38182B8456F4"
        );
        assert_eq!(prayers_cmd_topic(t), "cmd/38182B8456F4/prayers");
        assert_eq!(location_cmd_topic(t), "cmd/38182B8456F4/location");
    }

    #[test]
    fn local_dirty_and_date_mode_round_trip() {
        for mode in [DateMode::Miladi, DateMode::Hijri] {
            assert_eq!(DateMode::from_u8(mode.to_u8()), mode);
            assert_eq!(DateMode::from_code(mode.as_code()), Some(mode));
        }
        for bits in 0u8..16 {
            let d = LocalDirty::from_u8(bits);
            assert_eq!(d.to_u8(), bits);
        }
    }
}
