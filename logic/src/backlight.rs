//! Pure automatic backlight dimming schedule, configuration, and perceptual
//! gamma mapping.
//!
//! Kept hardware-free inside `namaz-vakti-logic` so all sunrise/sunset
//! boundaries, midnight rollovers, DST transitions, and gamma conversions can
//! be unit-tested on a standard host Rust toolchain.
//!
//! # Schedule
//!
//! When `auto_dim` is enabled, the day is split into three phases computed in
//! UTC epoch seconds using each day's `Gunes` (sunrise), `Aksam` (sunset), and
//! `tz_offset_min` from [`DayTimes`]:
//!
//! - **Day** (`[sunrise, sunset)`): `config.day` (default `100%` perceived)
//! - **Evening** (`[sunset, sunset + 2h)`): `config.evening` (default `75%` perceived)
//! - **Night** (`[sunset + 2h, next sunrise)`): `config.night` (default `50%` perceived)
//!
//! Percentages represent **perceived brightness** (`10..=100%`) and are mapped
//! to linear LEDC PWM duty with a power-law gamma curve (`PERCEPTUAL_GAMMA = 2.2`).

use serde::{Deserialize, Serialize};

use crate::prayer_times::{day_solar_epoch, resolve_offset_seconds, DayTimes};
use crate::time_utils::{days_from_civil, LocalTime, SECS_PER_DAY};

/// Minimum selectable perceived brightness percentage so the panel can never be
/// turned pitch black and become unrecoverable via touch.
pub const MIN_BRIGHTNESS_PERCENT: u8 = 10;

/// Maximum selectable perceived brightness percentage.
pub const MAX_BRIGHTNESS_PERCENT: u8 = 100;

/// Default perceived brightness during daylight (`[sunrise, sunset)`).
pub const DEFAULT_DAY_PERCENT: u8 = 100;

/// Default perceived brightness during the 2-hour post-sunset evening window
/// (~50% linear PWM duty at gamma 2.2 with the 2% floor).
pub const DEFAULT_EVENING_PERCENT: u8 = 75;

/// Default perceived brightness at night (`[sunset + 2h, next sunrise)`,
/// ~19% linear PWM duty at gamma 2.2 with the 2% floor).
pub const DEFAULT_NIGHT_PERCENT: u8 = 50;

/// Default perceived brightness when `auto_dim` is disabled.
pub const DEFAULT_MANUAL_PERCENT: u8 = 100;

/// Step increment used by the on-device `-` / `+` brightness controls.
pub const BRIGHTNESS_STEP_PERCENT: u8 = 5;

/// Duration of the post-sunset evening grace window before switching to night
/// brightness (2 physical hours in UTC seconds).
pub const POST_SUNSET_GRACE_SECS: i64 = 2 * 3600;

/// Power-law exponent mapping normalized perceived brightness `[0.0, 1.0]` to
/// linear LED PWM duty across `[min_duty, max_duty]`.
pub const PERCEPTUAL_GAMMA: f32 = 2.2;

/// Minimum linear PWM duty expressed as `max_duty / MIN_LINEAR_DUTY_DIVISOR`
/// (2% duty, ~4 µs pulse at 5 kHz) so the panel's backlight transistor always
/// conducts cleanly at `MIN_BRIGHTNESS_PERCENT` instead of appearing off.
pub const MIN_LINEAR_DUTY_DIVISOR: u32 = 50;

/// Active phase of the automatic sunrise/sunset backlight schedule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BacklightPhase {
    /// `[sunrise, sunset)` — full daytime brightness.
    Day,
    /// `[sunset, sunset + 2h)` — evening transition period.
    Evening,
    /// `[sunset + 2h, next sunrise)` — nighttime dimming.
    Night,
}

/// Persisted and cloud-synchronized backlight brightness configuration.
///
/// All numeric fields are perceived brightness percentages in
/// `MIN_BRIGHTNESS_PERCENT..=MAX_BRIGHTNESS_PERCENT` (`10..=100`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BacklightConfig {
    /// When `true`, automatically follows sunrise / sunset + 2h schedule.
    /// When `false`, holds `manual` brightness continuously.
    pub auto_dim: bool,
    /// Daytime perceived brightness (`10..=100`).
    pub day: u8,
    /// Post-sunset 2-hour evening perceived brightness (`10..=100`).
    pub evening: u8,
    /// Nighttime perceived brightness (`10..=100`).
    pub night: u8,
    /// Fixed perceived brightness used when `auto_dim == false` (`10..=100`).
    pub manual: u8,
}

impl Default for BacklightConfig {
    fn default() -> Self {
        Self {
            auto_dim: true,
            day: DEFAULT_DAY_PERCENT,
            evening: DEFAULT_EVENING_PERCENT,
            night: DEFAULT_NIGHT_PERCENT,
            manual: DEFAULT_MANUAL_PERCENT,
        }
    }
}

impl BacklightConfig {
    /// Returns `true` if `value` is within the valid perceived brightness range
    /// (`10..=100`).
    pub const fn is_valid_percent(value: u8) -> bool {
        value >= MIN_BRIGHTNESS_PERCENT && value <= MAX_BRIGHTNESS_PERCENT
    }

    /// Clamps a brightness percentage into `10..=100`.
    pub const fn clamp_percent(value: u8) -> u8 {
        if value < MIN_BRIGHTNESS_PERCENT {
            MIN_BRIGHTNESS_PERCENT
        } else if value > MAX_BRIGHTNESS_PERCENT {
            MAX_BRIGHTNESS_PERCENT
        } else {
            value
        }
    }

    /// Returns a copy of `self` with every percentage clamped into `10..=100`.
    pub const fn sanitized(self) -> Self {
        Self {
            auto_dim: self.auto_dim,
            day: Self::clamp_percent(self.day),
            evening: Self::clamp_percent(self.evening),
            night: Self::clamp_percent(self.night),
            manual: Self::clamp_percent(self.manual),
        }
    }

    /// Steps a brightness percentage by `delta` (positive or negative) and
    /// clamps to `10..=100`.
    pub const fn step_percent(current: u8, delta: i8) -> u8 {
        let next = current as i16 + delta as i16;
        if next < MIN_BRIGHTNESS_PERCENT as i16 {
            MIN_BRIGHTNESS_PERCENT
        } else if next > MAX_BRIGHTNESS_PERCENT as i16 {
            MAX_BRIGHTNESS_PERCENT
        } else {
            next as u8
        }
    }
}

/// Resolves the active [`BacklightPhase`] at `now_epoch` (UTC seconds).
///
/// Returns `None` if `days` is empty, today's row is missing, `Gunes`/`Aksam`
/// cannot be parsed, or `sunset <= sunrise`.
///
/// Uses yesterday's sunset when `now_epoch < today_sunrise` so late northern
/// summer sunsets (where `sunset + 2h` crosses midnight into the next civil
/// day) stay in [`BacklightPhase::Evening`] for the full 2 physical hours. At
/// the first/last day of a prayer pack, falls back to shifting today's
/// sunrise/sunset by 24h when yesterday/tomorrow is absent.
pub fn resolve_phase(days: &[DayTimes], now_epoch: i64) -> Option<BacklightPhase> {
    if days.is_empty() {
        return None;
    }

    let offset_secs = resolve_offset_seconds(days, now_epoch);
    let local = LocalTime::from_epoch_with_offset(now_epoch, offset_secs);
    let today_day = days_from_civil(local.year, local.month, local.day);

    let today_sr = day_solar_epoch(days, today_day, true)?;
    let today_ss = day_solar_epoch(days, today_day, false)?;
    if today_ss <= today_sr {
        return None;
    }

    if now_epoch >= today_sr && now_epoch < today_ss {
        Some(BacklightPhase::Day)
    } else if now_epoch >= today_ss {
        let next_sr = day_solar_epoch(days, today_day + 1, true)
            .filter(|&sr| sr > today_ss)
            .unwrap_or(today_sr + SECS_PER_DAY);
        let evening_end = (today_ss + POST_SUNSET_GRACE_SECS).min(next_sr);
        if now_epoch < evening_end {
            Some(BacklightPhase::Evening)
        } else {
            Some(BacklightPhase::Night)
        }
    } else {
        let prev_ss = day_solar_epoch(days, today_day - 1, false)
            .filter(|&ss| ss < today_sr)
            .unwrap_or(today_ss - SECS_PER_DAY);
        let evening_end = (prev_ss + POST_SUNSET_GRACE_SECS).min(today_sr);
        if now_epoch < evening_end {
            Some(BacklightPhase::Evening)
        } else {
            Some(BacklightPhase::Night)
        }
    }
}

/// Computes the target perceived brightness percentage (`10..=100`) for
/// `now_epoch` under `config`.
///
/// When `config.auto_dim` is `false`, returns `config.manual`. When `auto_dim`
/// is `true` and solar data is unavailable, safely falls back to `config.day`.
pub fn target_percent(days: &[DayTimes], now_epoch: i64, config: &BacklightConfig) -> u8 {
    let cfg = config.sanitized();
    if !cfg.auto_dim {
        return cfg.manual;
    }
    match resolve_phase(days, now_epoch) {
        Some(BacklightPhase::Day) | None => cfg.day,
        Some(BacklightPhase::Evening) => cfg.evening,
        Some(BacklightPhase::Night) => cfg.night,
    }
}

/// Maps a perceived brightness percentage (`10..=100`, clamped) to a linear
/// LEDC PWM duty value in `min_duty..=max_duty` (or `0` only if `max_duty == 0`)
/// using [`PERCEPTUAL_GAMMA`] over a guaranteed 2% linear duty floor
/// ([`MIN_LINEAR_DUTY_DIVISOR`]).
pub fn perceived_percent_to_duty(percent: u8, max_duty: u32) -> u32 {
    if max_duty == 0 {
        return 0;
    }
    let clamped = BacklightConfig::clamp_percent(percent);
    if clamped == MAX_BRIGHTNESS_PERCENT {
        return max_duty;
    }
    let min_duty = (max_duty / MIN_LINEAR_DUTY_DIVISOR).clamp(1, max_duty);
    if clamped == MIN_BRIGHTNESS_PERCENT {
        return min_duty;
    }
    let span = f32::from(MAX_BRIGHTNESS_PERCENT - MIN_BRIGHTNESS_PERCENT);
    let t = f32::from(clamped - MIN_BRIGHTNESS_PERCENT) / span;
    let duty = min_duty + (t.powf(PERCEPTUAL_GAMMA) * (max_duty - min_duty) as f32).round() as u32;
    duty.clamp(min_duty, max_duty)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_day(date: &str, gunes: &str, aksam: &str, tz_offset_min: i16) -> DayTimes {
        DayTimes {
            date: date.to_string(),
            hijri_date: "6.7.1448".to_string(),
            imsak: "06:38".to_string(),
            gunes: gunes.to_string(),
            ogle: "12:41".to_string(),
            ikindi: "14:17".to_string(),
            aksam: aksam.to_string(),
            yatsi: "18:22".to_string(),
            tz_offset_min,
        }
    }

    fn utc_epoch(y: i64, m: u32, d: u32, h: u32, min: u32, sec: u32) -> i64 {
        days_from_civil(y, m, d) * SECS_PER_DAY + h as i64 * 3600 + min as i64 * 60 + sec as i64
    }

    #[test]
    fn exact_phase_and_percent_boundaries_in_winter() {
        // Haarlem CET (+60): 15.12.2026 sunrise 08:42 (07:42 UTC), sunset 16:28 (15:28 UTC)
        // Evening window: [16:28, 18:28) local = [15:28, 17:28) UTC.
        let days = vec![
            make_day("14.12.2026", "08:41", "16:28", 60),
            make_day("15.12.2026", "08:42", "16:28", 60),
            make_day("16.12.2026", "08:43", "16:28", 60),
        ];
        let cfg = BacklightConfig::default();

        // 1s before sunrise -> Night (50%)
        assert_eq!(
            resolve_phase(&days, utc_epoch(2026, 12, 15, 7, 41, 59)),
            Some(BacklightPhase::Night)
        );
        assert_eq!(
            target_percent(&days, utc_epoch(2026, 12, 15, 7, 41, 59), &cfg),
            50
        );

        // Exactly at sunrise -> Day (100%)
        assert_eq!(
            resolve_phase(&days, utc_epoch(2026, 12, 15, 7, 42, 0)),
            Some(BacklightPhase::Day)
        );
        assert_eq!(
            target_percent(&days, utc_epoch(2026, 12, 15, 7, 42, 0), &cfg),
            100
        );

        // 1s before sunset -> Day (100%)
        assert_eq!(
            resolve_phase(&days, utc_epoch(2026, 12, 15, 15, 27, 59)),
            Some(BacklightPhase::Day)
        );

        // Exactly at sunset -> Evening (75%)
        assert_eq!(
            resolve_phase(&days, utc_epoch(2026, 12, 15, 15, 28, 0)),
            Some(BacklightPhase::Evening)
        );
        assert_eq!(
            target_percent(&days, utc_epoch(2026, 12, 15, 15, 28, 0), &cfg),
            75
        );

        // 1s before sunset + 2h -> Evening (75%)
        assert_eq!(
            resolve_phase(&days, utc_epoch(2026, 12, 15, 17, 27, 59)),
            Some(BacklightPhase::Evening)
        );

        // Exactly at sunset + 2h -> Night (50%)
        assert_eq!(
            resolve_phase(&days, utc_epoch(2026, 12, 15, 17, 28, 0)),
            Some(BacklightPhase::Night)
        );
        assert_eq!(
            target_percent(&days, utc_epoch(2026, 12, 15, 17, 28, 0), &cfg),
            50
        );
    }

    #[test]
    fn late_summer_sunset_grace_window_crosses_midnight_cleanly() {
        // Haarlem CEST (+120): 21.06.2026 sunset 22:10 local = 20:10 UTC.
        // sunset + 2h = 00:10 local on 22.06.2026 = 22:10 UTC on 21.06.2026.
        let days = vec![
            make_day("21.06.2026", "05:18", "22:10", 120),
            make_day("22.06.2026", "05:18", "22:10", 120),
        ];

        // 00:05 local on 22.06 (22:05 UTC on 21.06) -> still Evening!
        assert_eq!(
            resolve_phase(&days, utc_epoch(2026, 6, 21, 22, 5, 0)),
            Some(BacklightPhase::Evening)
        );
        // 00:09:59 local on 22.06 (22:09:59 UTC on 21.06) -> still Evening!
        assert_eq!(
            resolve_phase(&days, utc_epoch(2026, 6, 21, 22, 9, 59)),
            Some(BacklightPhase::Evening)
        );
        // 00:10:00 local on 22.06 (22:10:00 UTC on 21.06) -> Night!
        assert_eq!(
            resolve_phase(&days, utc_epoch(2026, 6, 21, 22, 10, 0)),
            Some(BacklightPhase::Night)
        );
    }

    #[test]
    fn dst_transitions_preserve_two_physical_hours() {
        // Spring forward (28 -> 29 Mar 2026):
        // Sat 28.03 (CET +60): sunset 23:00 local = 22:00 UTC -> +2h = 00:00 UTC (29.03).
        // Sun 29.03 (CEST +120): sunrise 07:25 local = 05:25 UTC.
        let spring_days = vec![
            make_day("28.03.2026", "06:28", "23:00", 60),
            make_day("29.03.2026", "07:25", "20:10", 120),
        ];
        assert_eq!(
            resolve_phase(&spring_days, utc_epoch(2026, 3, 28, 23, 59, 59)),
            Some(BacklightPhase::Evening)
        );
        assert_eq!(
            resolve_phase(&spring_days, utc_epoch(2026, 3, 29, 0, 0, 0)),
            Some(BacklightPhase::Night)
        );

        // Fall back (24 -> 25 Oct 2026):
        // Sat 24.10 (CEST +120): sunset 22:30 local = 20:30 UTC -> +2h = 22:30 UTC (24.10).
        // Sun 25.10 (CET +60): sunrise 07:25 local = 06:25 UTC.
        let fall_days = vec![
            make_day("24.10.2026", "08:20", "22:30", 120),
            make_day("25.10.2026", "07:25", "17:23", 60),
        ];
        assert_eq!(
            resolve_phase(&fall_days, utc_epoch(2026, 10, 24, 22, 29, 59)),
            Some(BacklightPhase::Evening)
        );
        assert_eq!(
            resolve_phase(&fall_days, utc_epoch(2026, 10, 24, 22, 30, 0)),
            Some(BacklightPhase::Night)
        );
    }

    #[test]
    fn single_day_pack_falls_back_gracefully_at_edges() {
        let late_days = vec![make_day("21.06.2026", "05:18", "22:10", 120)];
        // Before sunrise on first day of pack: yesterday's sunset falls back to 22:10 - 24h.
        // 00:05 local on 21.06 (22:05 UTC on 20.06) -> Evening.
        assert_eq!(
            resolve_phase(&late_days, utc_epoch(2026, 6, 20, 22, 5, 0)),
            Some(BacklightPhase::Evening)
        );
        // 01:00 local on 21.06 (23:00 UTC on 20.06) -> Night.
        assert_eq!(
            resolve_phase(&late_days, utc_epoch(2026, 6, 20, 23, 0, 0)),
            Some(BacklightPhase::Night)
        );
        // After sunset on last day of pack (missing tomorrow):
        let winter_days = vec![make_day("15.12.2026", "08:42", "16:28", 60)];
        // 17:30 local (16:30 UTC) -> Evening
        assert_eq!(
            resolve_phase(&winter_days, utc_epoch(2026, 12, 15, 16, 30, 0)),
            Some(BacklightPhase::Evening)
        );
        // 20:00 local (19:00 UTC) -> Night
        assert_eq!(
            resolve_phase(&winter_days, utc_epoch(2026, 12, 15, 19, 0, 0)),
            Some(BacklightPhase::Night)
        );
    }

    #[test]
    fn manual_mode_and_missing_data_fallbacks() {
        let days = vec![make_day("15.12.2026", "08:42", "16:28", 60)];
        let manual_cfg = BacklightConfig {
            auto_dim: false,
            manual: 65,
            ..Default::default()
        };
        assert_eq!(
            target_percent(&days, utc_epoch(2026, 12, 15, 12, 0, 0), &manual_cfg),
            65
        );
        assert_eq!(
            target_percent(&[], utc_epoch(2026, 12, 15, 12, 0, 0), &manual_cfg),
            65
        );

        let auto_cfg = BacklightConfig {
            auto_dim: true,
            day: 90,
            ..Default::default()
        };
        // Empty pack -> falls back to config.day
        assert_eq!(resolve_phase(&[], utc_epoch(2026, 12, 15, 12, 0, 0)), None);
        assert_eq!(
            target_percent(&[], utc_epoch(2026, 12, 15, 12, 0, 0), &auto_cfg),
            90
        );

        // Missing sunrise -> None -> falls back to config.day
        let bad_sr = vec![make_day("15.12.2026", "", "16:28", 60)];
        assert_eq!(
            resolve_phase(&bad_sr, utc_epoch(2026, 12, 15, 12, 0, 0)),
            None
        );

        // Inverted sunrise/sunset -> None -> falls back to config.day
        let inverted = vec![make_day("15.12.2026", "18:00", "08:00", 60)];
        assert_eq!(
            resolve_phase(&inverted, utc_epoch(2026, 12, 15, 12, 0, 0)),
            None
        );
    }

    #[test]
    fn gamma_mapping_is_monotonic_and_respects_floor() {
        let max_duty = 4096; // 12-bit LEDC
        let min_duty = max_duty / MIN_LINEAR_DUTY_DIVISOR; // 81 (~2.0% linear)
        assert_eq!(perceived_percent_to_duty(100, max_duty), 4096);
        // 75% perceived -> ~50% linear -> ~2048 / 4096
        let eve = perceived_percent_to_duty(75, max_duty);
        assert!((2030..=2070).contains(&eve), "got {eve}");
        // 50% perceived -> ~18.6% linear -> ~761 / 4096
        let night = perceived_percent_to_duty(50, max_duty);
        assert!((745..=775).contains(&night), "got {night}");
        // 10% perceived -> guaranteed 2% linear floor (81 / 4096, ~4 us at 5 kHz)
        let floor = perceived_percent_to_duty(10, max_duty);
        assert_eq!(floor, min_duty);
        assert!(floor < night);
        // 15% perceived rises strictly above the 10% floor (no flat dead zone)
        assert!(perceived_percent_to_duty(15, max_duty) > floor);
        // Clamping below 10% matches 10% floor, above 100% matches max_duty.
        assert_eq!(perceived_percent_to_duty(0, max_duty), floor);
        assert_eq!(perceived_percent_to_duty(200, max_duty), max_duty);
        assert_eq!(perceived_percent_to_duty(50, 0), 0);

        // Strictly non-decreasing across the full valid range, never below floor.
        let mut prev = 0;
        for pct in MIN_BRIGHTNESS_PERCENT..=MAX_BRIGHTNESS_PERCENT {
            let d = perceived_percent_to_duty(pct, max_duty);
            assert!(d >= prev && d >= min_duty && d <= max_duty);
            prev = d;
        }
    }

    #[test]
    fn step_percent_clamps_to_valid_range() {
        assert_eq!(BacklightConfig::step_percent(10, -5), 10);
        assert_eq!(BacklightConfig::step_percent(12, -5), 10);
        assert_eq!(BacklightConfig::step_percent(50, 5), 55);
        assert_eq!(BacklightConfig::step_percent(98, 5), 100);
        assert_eq!(BacklightConfig::step_percent(100, 5), 100);
    }
}
