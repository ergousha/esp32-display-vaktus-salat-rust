//! Pure `DayTimes` and compact `PrayerPack` models for prayer times delivered
//! over AWS IoT Core (`cmd/<thing>/prayers`). Kept free of any ESP-IDF
//! dependency so it can be unit tested on a plain host toolchain.

use serde::{Deserialize, Serialize};

use crate::time_utils::{
    amsterdam_offset_seconds, civil_from_days, days_until, format_date_key, parse_hhmm_to_seconds,
    parse_iso_date, LocalTime, SECS_PER_DAY,
};

/// Wire format version for [`PrayerPack`].
///
/// v2 adds `Gunes` (sunrise) to each compact [`PrayerDayRow`] for Planetary
/// Hours calculation.
pub const PRAYER_PACK_VERSION: u8 = 2;

/// One day's five prayer times plus sunrise (`Gunes`), Gregorian/Hijri dates,
/// and UTC offset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayTimes {
    #[serde(rename = "MiladiTarihKisa")]
    pub date: String,
    /// Hijri date, e.g. `"30.6.1448"` (`day.month.year`) — shown when the
    /// dashboard's date mode is set to Hijri.
    #[serde(rename = "HicriTarihKisa")]
    pub hijri_date: String,
    #[serde(rename = "Imsak")]
    pub imsak: String,
    /// Sunrise (`Gunes`, `"HH:MM"`) used to compute Planetary Hours. Excluded
    /// from the 5 daily prayer cards.
    #[serde(rename = "Gunes", default)]
    pub gunes: String,
    #[serde(rename = "Ogle")]
    pub ogle: String,
    #[serde(rename = "Ikindi")]
    pub ikindi: String,
    #[serde(rename = "Aksam")]
    pub aksam: String,
    #[serde(rename = "Yatsi")]
    pub yatsi: String,
    /// Minutes ahead of UTC for this day (e.g. `+60` CET, `+120` CEST, `+180` TRT, `0` GMT).
    #[serde(default)]
    pub tz_offset_min: i16,
}

/// The 5 daily prayers in order, as `(label, "HH:MM")` pairs. Sunrise (`Gunes`)
/// is excluded from the 5 prayer cards and exposed via [`DayTimes::sunrise_seconds`].
impl DayTimes {
    pub fn prayers(&self) -> [(&'static str, &str); 5] {
        [
            ("İMSAK", &self.imsak),
            ("ÖĞLE", &self.ogle),
            ("İKİNDİ", &self.ikindi),
            ("AKŞAM", &self.aksam),
            ("YATSI", &self.yatsi),
        ]
    }

    pub fn prayer_seconds(&self) -> [(&'static str, u32); 5] {
        self.prayers()
            .map(|(name, hhmm)| (name, parse_hhmm_to_seconds(hhmm).unwrap_or(0)))
    }

    /// Parses `Gunes` (sunrise) into seconds since local midnight.
    pub fn sunrise_seconds(&self) -> Option<u32> {
        parse_hhmm_to_seconds(&self.gunes)
    }

    /// Parses `Aksam` (sunset) into seconds since local midnight.
    pub fn sunset_seconds(&self) -> Option<u32> {
        parse_hhmm_to_seconds(&self.aksam)
    }
}

/// Compact positional row inside [`PrayerPack::d`]:
/// `[MiladiTarihKisa, HicriTarihKisa, Imsak, Gunes, Ogle, Ikindi, Aksam, Yatsi, tz_offset_min]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrayerDayRow(
    pub String,
    pub String,
    pub String,
    pub String,
    pub String,
    pub String,
    pub String,
    pub String,
    pub i16,
);

impl From<&DayTimes> for PrayerDayRow {
    fn from(d: &DayTimes) -> Self {
        Self(
            d.date.clone(),
            d.hijri_date.clone(),
            d.imsak.clone(),
            d.gunes.clone(),
            d.ogle.clone(),
            d.ikindi.clone(),
            d.aksam.clone(),
            d.yatsi.clone(),
            d.tz_offset_min,
        )
    }
}

impl From<&PrayerDayRow> for DayTimes {
    fn from(r: &PrayerDayRow) -> Self {
        Self {
            date: r.0.clone(),
            hijri_date: r.1.clone(),
            imsak: r.2.clone(),
            gunes: r.3.clone(),
            ogle: r.4.clone(),
            ikindi: r.5.clone(),
            aksam: r.6.clone(),
            yatsi: r.7.clone(),
            tz_offset_min: r.8,
        }
    }
}

/// Compact cloud-to-device prayer-time bundle published on `cmd/<thing>/prayers`
/// and persisted verbatim as the NVS cache blob (`namaz/days`, ~2.4 KB for 32 days).
///
/// An error response sets `error` (and omits `d`, `valid_from`, `valid_until`)
/// and is published with `retain=false` so it never overwrites a valid retained pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrayerPack {
    pub v: u8,
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub valid_from: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub valid_until: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub d: Vec<PrayerDayRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl PrayerPack {
    /// Builds a valid v1 [`PrayerPack`] from expanded [`DayTimes`] rows.
    pub fn from_day_times(
        id: impl Into<String>,
        valid_from: impl Into<String>,
        valid_until: impl Into<String>,
        days: &[DayTimes],
    ) -> Self {
        Self {
            v: PRAYER_PACK_VERSION,
            id: id.into(),
            valid_from: valid_from.into(),
            valid_until: valid_until.into(),
            d: days.iter().map(PrayerDayRow::from).collect(),
            error: None,
        }
    }

    /// Returns `true` if this pack carries usable v1 prayer data (no error,
    /// non-empty district id and day rows, and valid ISO `valid_from`/`valid_until`).
    pub fn is_valid_data(&self) -> bool {
        self.v == PRAYER_PACK_VERSION
            && self.error.is_none()
            && !self.id.is_empty()
            && !self.d.is_empty()
            && parse_iso_date(&self.valid_from).is_some()
            && parse_iso_date(&self.valid_until).is_some()
    }

    /// Expands the compact rows into [`DayTimes`] for the dashboard timeline.
    pub fn to_day_times(&self) -> Vec<DayTimes> {
        self.d.iter().map(DayTimes::from).collect()
    }

    /// Returns `true` when the device should request a fresh pack from the cloud:
    /// invalid data, mismatched `district_id`, or fewer than `min_days_remaining`
    /// calendar days remaining until `valid_until`.
    pub fn needs_refresh(
        &self,
        expected_district_id: &str,
        today_iso: &str,
        min_days_remaining: i64,
    ) -> bool {
        if !self.is_valid_data() || self.id != expected_district_id {
            return true;
        }
        days_until(today_iso, &self.valid_until).is_none_or(|rem| rem < min_days_remaining)
    }
}

/// Resolves the UTC offset in seconds for `epoch` using the loaded prayer-time
/// rows' `tz_offset_min`. Falls back to [`amsterdam_offset_seconds`] when the
/// cache is empty (before the first cloud pack arrives).
///
/// Handles midnight crossings cleanly: starts from the UTC-date row (or first
/// row) to find the local date key, then reads that exact day's `tz_offset_min`
/// so DST transitions and non-European time zones (e.g. Istanbul UTC+3) resolve
/// accurately.
pub fn resolve_offset_seconds(days: &[DayTimes], epoch: i64) -> i64 {
    if days.is_empty() {
        return amsterdam_offset_seconds(epoch);
    }
    let utc_key = LocalTime::from_epoch_with_offset(epoch, 0).date_key();
    let candidate_min = days
        .iter()
        .find(|d| d.date == utc_key)
        .map(|d| d.tz_offset_min)
        .unwrap_or(days[0].tz_offset_min);
    let local_key = LocalTime::from_epoch_with_offset(epoch, candidate_min as i64 * 60).date_key();
    let resolved_min = days
        .iter()
        .find(|d| d.date == local_key)
        .map(|d| d.tz_offset_min)
        .unwrap_or(candidate_min);
    resolved_min as i64 * 60
}

/// Resolves the UTC epoch second for sunrise (`is_sunrise = true`) or sunset
/// (`is_sunrise = false`) on `civil_day` (days since 1970-01-01).
pub(crate) fn day_solar_epoch(days: &[DayTimes], civil_day: i64, is_sunrise: bool) -> Option<i64> {
    let (y, m, d) = civil_from_days(civil_day);
    let key = format_date_key(y, m, d);
    let row = days.iter().find(|r| r.date == key)?;
    let sod = if is_sunrise {
        row.sunrise_seconds()?
    } else {
        row.sunset_seconds()?
    };
    Some(civil_day * SECS_PER_DAY + sod as i64 - row.tz_offset_min as i64 * 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time_utils::{civil_from_days, days_from_civil, format_date_key, SECS_PER_DAY};

    fn sample() -> DayTimes {
        DayTimes {
            date: "06.07.2024".to_string(),
            hijri_date: "30.12.1445".to_string(),
            imsak: "03:15".to_string(),
            gunes: "05:31".to_string(),
            ogle: "13:25".to_string(),
            ikindi: "17:10".to_string(),
            aksam: "21:45".to_string(),
            yatsi: "23:30".to_string(),
            tz_offset_min: 120,
        }
    }

    #[test]
    fn prayers_are_in_order_and_exclude_sunrise() {
        let names: Vec<&str> = sample().prayers().iter().map(|(n, _)| *n).collect();
        assert_eq!(names, ["İMSAK", "ÖĞLE", "İKİNDİ", "AKŞAM", "YATSI"]);
    }

    #[test]
    fn prayer_seconds_parses_each_hhmm() {
        let seconds = sample().prayer_seconds();
        assert_eq!(seconds[0], ("İMSAK", 3 * 3600 + 15 * 60));
        assert_eq!(seconds[1], ("ÖĞLE", 13 * 3600 + 25 * 60));
        assert_eq!(seconds[4], ("YATSI", 23 * 3600 + 30 * 60));
    }

    #[test]
    fn prayer_seconds_defaults_to_zero_on_bad_input() {
        let mut day = sample();
        day.imsak = "not-a-time".to_string();
        assert_eq!(day.prayer_seconds()[0], ("İMSAK", 0));
    }

    #[test]
    fn prayer_pack_32_days_stays_under_3000_bytes_and_round_trips() {
        let start = days_from_civil(2026, 12, 9);
        let mut days = Vec::with_capacity(32);
        for i in 0..32 {
            let (y, m, d) = civil_from_days(start + i);
            days.push(DayTimes {
                date: format_date_key(y, m, d),
                hijri_date: format!("{}.6.1448", (i % 29) + 1),
                imsak: "06:33".into(),
                gunes: "08:37".into(),
                ogle: "12:39".into(),
                ikindi: "14:16".into(),
                aksam: "16:35".into(),
                yatsi: "18:21".into(),
                tz_offset_min: 60,
            });
        }
        let pack = PrayerPack::from_day_times("13877", "2026-12-09", "2027-01-09", &days);
        assert!(pack.is_valid_data());

        let bytes = serde_json::to_vec(&pack).unwrap();
        assert!(
            bytes.len() < 3000,
            "32-day PrayerPack JSON should be < 3000 B, got {} B",
            bytes.len()
        );

        let back: PrayerPack = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back, pack);
        assert_eq!(back.to_day_times(), days);
    }

    #[test]
    fn prayer_pack_deserializes_wire_payload_and_error_payload() {
        let ok_json = r#"{
            "v": 2,
            "id": "13877",
            "valid_from": "2026-12-09",
            "valid_until": "2027-01-09",
            "d": [
                ["09.12.2026", "30.6.1448", "06:33", "08:37", "12:39", "14:16", "16:35", "18:21", 60]
            ]
        }"#;
        let pack: PrayerPack = serde_json::from_str(ok_json).unwrap();
        assert!(pack.is_valid_data());
        let days = pack.to_day_times();
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].date, "09.12.2026");
        assert_eq!(days[0].gunes, "08:37");
        assert_eq!(days[0].tz_offset_min, 60);

        let err_json = r#"{"v": 2, "id": "13877", "error": "upstream_unavailable"}"#;
        let err_pack: PrayerPack = serde_json::from_str(err_json).unwrap();
        assert!(!err_pack.is_valid_data());
        assert_eq!(err_pack.error.as_deref(), Some("upstream_unavailable"));
    }

    #[test]
    fn prayer_pack_needs_refresh_respects_threshold_and_district() {
        let pack = PrayerPack::from_day_times("13877", "2026-12-09", "2027-01-09", &[sample()]);
        assert!(!pack.needs_refresh("13877", "2027-01-02", 7)); // exactly 7 days left
        assert!(pack.needs_refresh("13877", "2027-01-03", 7)); // 6 days left
        assert!(pack.needs_refresh("9541", "2026-12-15", 7)); // different district
    }

    #[test]
    fn resolve_offset_seconds_uses_day_tz_and_handles_midnight_crossings() {
        // Empty cache falls back to Amsterdam DST rules.
        let winter_utc = days_from_civil(2026, 12, 15) * SECS_PER_DAY + 12 * 3600;
        let summer_utc = days_from_civil(2026, 7, 15) * SECS_PER_DAY + 12 * 3600;
        assert_eq!(resolve_offset_seconds(&[], winter_utc), 3600);
        assert_eq!(resolve_offset_seconds(&[], summer_utc), 7200);

        // Istanbul (UTC+3 = +180 min) at 22:00 UTC on 2026-12-15 -> local date is 16.12.2026.
        let ist_days = vec![
            DayTimes {
                date: "15.12.2026".into(),
                tz_offset_min: 180,
                ..sample()
            },
            DayTimes {
                date: "16.12.2026".into(),
                tz_offset_min: 180,
                ..sample()
            },
        ];
        let late_utc = days_from_civil(2026, 12, 15) * SECS_PER_DAY + 22 * 3600;
        let offset = resolve_offset_seconds(&ist_days, late_utc);
        assert_eq!(offset, 180 * 60);
        let local = LocalTime::from_epoch_with_offset(late_utc, offset);
        assert_eq!(local.date_key(), "16.12.2026");
        assert_eq!(local.hour, 1);

        // London (UTC+0)
        let lon_days = vec![DayTimes {
            date: "15.12.2026".into(),
            tz_offset_min: 0,
            ..sample()
        }];
        assert_eq!(resolve_offset_seconds(&lon_days, winter_utc), 0);

        // Haarlem DST transition day (2026-03-29): 28th is +60, 29th is +120
        let haarlem_dst = vec![
            DayTimes {
                date: "28.03.2026".into(),
                tz_offset_min: 60,
                ..sample()
            },
            DayTimes {
                date: "29.03.2026".into(),
                tz_offset_min: 120,
                ..sample()
            },
        ];
        let dst_noon = days_from_civil(2026, 3, 29) * SECS_PER_DAY + 12 * 3600;
        assert_eq!(resolve_offset_seconds(&haarlem_dst, dst_noon), 120 * 60);
    }
}
