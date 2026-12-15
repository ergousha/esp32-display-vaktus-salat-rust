//! Pure Planetary Hours (Yıldız Saatleri / Kevâkib-i Seb'a) calculation.
//!
//! Computes the 12 unequal daytime hours (sunrise → sunset) and 12 unequal
//! nighttime hours (sunset → next sunrise) in UTC epoch seconds using each
//! day's `Gunes` (sunrise), `Aksam` (sunset), and `tz_offset_min` from
//! [`DayTimes`].
//!
//! In the traditional Chaldean system, the planetary day begins at sunrise:
//! between midnight and sunrise, the active period belongs to the preceding
//! day's night (`yesterday sunset → today sunrise`) and uses yesterday's
//! planetary day ruler.

use crate::prayer_times::{resolve_offset_seconds, DayTimes};
use crate::time_utils::{
    civil_from_days, days_from_civil, format_date_key, weekday_from_days, LocalTime, SECS_PER_DAY,
};

/// The seven classical planets in Chaldean (descending orbital) order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Planet {
    Saturn,
    Jupiter,
    Mars,
    Sun,
    Venus,
    Mercury,
    Moon,
}

/// Traditional astrological nature of a planet (`Sa'd` / `Memzuç` / `Nahs`),
/// mapped to the dashboard's existing green / orange / red accent palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanetNature {
    /// Benefic (*Sa'd* — Sun, Moon, Jupiter, Venus).
    Benefic,
    /// Mixed / neutral (*Memzuç* — Mercury).
    Mixed,
    /// Malefic / caution (*Nahs* — Saturn, Mars).
    Malefic,
}

/// Day or night half of a planetary day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Period {
    Day,
    Night,
}

impl Planet {
    /// Chaldean sequence used to step from one planetary hour to the next.
    pub const CHALDEAN: [Planet; 7] = [
        Planet::Saturn,
        Planet::Jupiter,
        Planet::Mars,
        Planet::Sun,
        Planet::Venus,
        Planet::Mercury,
        Planet::Moon,
    ];

    /// Position in [`Planet::CHALDEAN`].
    pub const fn chaldean_index(self) -> usize {
        match self {
            Planet::Saturn => 0,
            Planet::Jupiter => 1,
            Planet::Mars => 2,
            Planet::Sun => 3,
            Planet::Venus => 4,
            Planet::Mercury => 5,
            Planet::Moon => 6,
        }
    }

    /// Ruling planet for a civil weekday (`0 = Sunday .. 6 = Saturday`, matching
    /// [`weekday_from_days`]).
    pub const fn day_ruler(weekday: u8) -> Planet {
        match weekday % 7 {
            0 => Planet::Sun,
            1 => Planet::Moon,
            2 => Planet::Mars,
            3 => Planet::Mercury,
            4 => Planet::Jupiter,
            5 => Planet::Venus,
            _ => Planet::Saturn,
        }
    }

    /// Advances `steps` planetary hours forward in Chaldean order.
    pub const fn advance(self, steps: usize) -> Planet {
        Self::CHALDEAN[(self.chaldean_index() + steps) % 7]
    }

    /// Traditional nature classification used for visual accent tinting.
    pub const fn nature(self) -> PlanetNature {
        match self {
            Planet::Sun | Planet::Moon | Planet::Jupiter | Planet::Venus => PlanetNature::Benefic,
            Planet::Mercury => PlanetNature::Mixed,
            Planet::Saturn | Planet::Mars => PlanetNature::Malefic,
        }
    }
}

/// One unequal planetary hour (1..=12 within [`Period::Day`] or [`Period::Night`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanetaryHour {
    pub period: Period,
    /// 1-based hour index within the period (`1..=12`).
    pub hour_number: u8,
    pub planet: Planet,
    /// UTC epoch second when this hour starts (inclusive).
    pub start_epoch: i64,
    /// UTC epoch second when this hour ends (exclusive).
    pub end_epoch: i64,
    /// Local wall-clock `(hour, minute)` at `start_epoch`.
    pub start_hm: (u32, u32),
    /// Local wall-clock `(hour, minute)` at `end_epoch`.
    pub end_hm: (u32, u32),
}

/// Everything the Planetary Hours screen needs to render for a given instant.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanetarySnapshot {
    /// Planetary ruler of the active planetary day (yesterday's ruler before sunrise).
    pub day_ruler: Planet,
    /// Active planetary hour.
    pub current: PlanetaryHour,
    /// Fraction `[0.0, 1.0]` elapsed within [`Self::current`].
    pub progress: f32,
    /// Approximate minutes remaining in [`Self::current`] (rounded up, minimum 1
    /// while inside the hour).
    pub remaining_minutes: u32,
    /// Local `(hour, minute)` when the active 12-hour period started (sunrise or sunset).
    pub period_start_hm: (u32, u32),
    /// Local `(hour, minute)` when the active 12-hour period ends (sunset or next sunrise).
    pub period_end_hm: (u32, u32),
    /// Sliding 5-hour strip within the active 12-hour period for the 5-card footer.
    pub window: [PlanetaryHour; 5],
    /// Index (`0..5`) inside [`Self::window`] corresponding to [`Self::current`].
    pub window_current_idx: usize,
}

/// Resolves the UTC epoch second for sunrise (`is_sunrise = true`) or sunset
/// (`is_sunrise = false`) on `civil_day` (days since 1970-01-01).
fn day_solar_epoch(days: &[DayTimes], civil_day: i64, is_sunrise: bool) -> Option<i64> {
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

/// Converts a UTC epoch timestamp into local `(hour, minute)` using the day
/// table's UTC offsets.
fn epoch_to_local_hm(days: &[DayTimes], epoch: i64) -> (u32, u32) {
    let offset = resolve_offset_seconds(days, epoch);
    let lt = LocalTime::from_epoch_with_offset(epoch, offset);
    (lt.hour, lt.minute)
}

/// Computes the active [`PlanetarySnapshot`] at `now_epoch` (UTC seconds).
///
/// Returns `None` if `days` does not contain today's row or valid sunrise
/// (`Gunes`) and sunset (`Aksam`) times. At the very first or last day of a
/// prayer pack, falls back to shifting today's sunrise/sunset by 24h when
/// yesterday/tomorrow is absent.
pub fn compute_planetary_hours(days: &[DayTimes], now_epoch: i64) -> Option<PlanetarySnapshot> {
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

    let (period, period_start, period_end, planetary_day, base_offset) =
        if now_epoch >= today_sr && now_epoch < today_ss {
            (Period::Day, today_sr, today_ss, today_day, 0usize)
        } else if now_epoch >= today_ss {
            let next_sr = day_solar_epoch(days, today_day + 1, true)
                .filter(|&sr| sr > today_ss)
                .unwrap_or(today_sr + SECS_PER_DAY);
            (Period::Night, today_ss, next_sr, today_day, 12usize)
        } else {
            let prev_ss = day_solar_epoch(days, today_day - 1, false)
                .filter(|&ss| ss < today_sr)
                .unwrap_or(today_ss - SECS_PER_DAY);
            (Period::Night, prev_ss, today_sr, today_day - 1, 12usize)
        };

    let duration = period_end - period_start;
    if duration <= 0 {
        return None;
    }

    let weekday = weekday_from_days(planetary_day) as u8;
    let day_ruler = Planet::day_ruler(weekday);

    let make_hour = |idx: usize| -> PlanetaryHour {
        let start_epoch = period_start + (duration * idx as i64) / 12;
        let end_epoch = period_start + (duration * (idx as i64 + 1)) / 12;
        PlanetaryHour {
            period,
            hour_number: (idx + 1) as u8,
            planet: day_ruler.advance(base_offset + idx),
            start_epoch,
            end_epoch,
            start_hm: epoch_to_local_hm(days, start_epoch),
            end_hm: epoch_to_local_hm(days, end_epoch),
        }
    };

    let mut all_hours = [make_hour(0); 12];
    for (i, slot) in all_hours.iter_mut().enumerate().skip(1) {
        *slot = make_hour(i);
    }

    let cur_idx = all_hours
        .iter()
        .position(|h| now_epoch < h.end_epoch)
        .unwrap_or(11);
    let current = all_hours[cur_idx];
    let hour_dur = (current.end_epoch - current.start_epoch).max(1);
    let progress = ((now_epoch - current.start_epoch) as f32 / hour_dur as f32).clamp(0.0, 1.0);
    let remaining_secs = (current.end_epoch - now_epoch).max(0) as u32;
    let remaining_minutes = remaining_secs.div_ceil(60).max(1);

    let win_start = cur_idx.saturating_sub(2).min(12 - 5);
    let window = [
        all_hours[win_start],
        all_hours[win_start + 1],
        all_hours[win_start + 2],
        all_hours[win_start + 3],
        all_hours[win_start + 4],
    ];

    Some(PlanetarySnapshot {
        day_ruler,
        current,
        progress,
        remaining_minutes,
        period_start_hm: epoch_to_local_hm(days, period_start),
        period_end_hm: epoch_to_local_hm(days, period_end),
        window,
        window_current_idx: cur_idx - win_start,
    })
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
    fn chaldean_order_advances_24_hours_to_next_weekday_ruler() {
        for wd in 0..7u8 {
            let today = Planet::day_ruler(wd);
            let tomorrow = Planet::day_ruler((wd + 1) % 7);
            assert_eq!(today.advance(24), tomorrow, "weekday {wd} + 24h");
        }
    }

    #[test]
    fn daytime_hours_and_sliding_window_match_tuesday_haarlem() {
        // Tuesday 15.12.2026 in Haarlem (UTC+1): Sunrise 08:42, Sunset 16:28.
        // Day duration = 7h 46m = 466m -> 38m 50s per planetary hour.
        let days = vec![
            make_day("14.12.2026", "08:41", "16:28", 60),
            make_day("15.12.2026", "08:42", "16:28", 60),
            make_day("16.12.2026", "08:43", "16:28", 60),
        ];

        // 08:42 local = 07:42 UTC -> Day hour 1 (Mars, Tuesday ruler)
        let snap1 = compute_planetary_hours(&days, utc_epoch(2026, 12, 15, 7, 42, 0)).unwrap();
        assert_eq!(snap1.day_ruler, Planet::Mars);
        assert_eq!(snap1.current.period, Period::Day);
        assert_eq!(snap1.current.hour_number, 1);
        assert_eq!(snap1.current.planet, Planet::Mars);
        assert_eq!(snap1.current.start_hm, (8, 42));
        assert_eq!(snap1.window_current_idx, 0);
        assert_eq!(snap1.window[0].hour_number, 1);
        assert_eq!(snap1.window[4].hour_number, 5);

        // 14:22 local = 13:22 UTC -> Day hour 9 (Sun)
        let snap9 = compute_planetary_hours(&days, utc_epoch(2026, 12, 15, 13, 22, 0)).unwrap();
        assert_eq!(snap9.current.period, Period::Day);
        assert_eq!(snap9.current.hour_number, 9);
        assert_eq!(snap9.current.planet, Planet::Sun);
        assert_eq!(snap9.current.planet.nature(), PlanetNature::Benefic);
        assert_eq!(snap9.window_current_idx, 2);
        assert_eq!(snap9.window[0].hour_number, 7);
        assert_eq!(snap9.window[4].hour_number, 11);
        assert_eq!(snap9.period_start_hm, (8, 42));
        assert_eq!(snap9.period_end_hm, (16, 28));
    }

    #[test]
    fn evening_and_pre_sunrise_use_correct_night_bounds_and_ruler() {
        let days = vec![
            make_day("15.12.2026", "08:42", "16:28", 60), // Tuesday (Mars)
            make_day("16.12.2026", "08:43", "16:28", 60), // Wednesday (Mercury)
        ];

        // 21:11 local on Tuesday (20:11 UTC) -> Night hour 4 = Sun (Mars + 15 = Sun)
        let eve = compute_planetary_hours(&days, utc_epoch(2026, 12, 15, 20, 11, 0)).unwrap();
        assert_eq!(eve.day_ruler, Planet::Mars);
        assert_eq!(eve.current.period, Period::Night);
        assert_eq!(eve.current.hour_number, 4);
        assert_eq!(eve.current.planet, Planet::Sun);
        assert_eq!(eve.period_start_hm, (16, 28));
        assert_eq!(eve.period_end_hm, (8, 43));

        // 01:12 local on Wednesday (00:12 UTC) -> still Tuesday's planetary night!
        // Night hour 7 = Moon (Mars + 18 = Moon)
        let pre = compute_planetary_hours(&days, utc_epoch(2026, 12, 16, 0, 12, 0)).unwrap();
        assert_eq!(pre.day_ruler, Planet::Mars);
        assert_eq!(pre.current.period, Period::Night);
        assert_eq!(pre.current.hour_number, 7);
        assert_eq!(pre.current.planet, Planet::Moon);
        assert_eq!(pre.period_start_hm, (16, 28));
        assert_eq!(pre.period_end_hm, (8, 43));

        // 08:43 local on Wednesday (07:43 UTC) -> switches to Wednesday Day 1 = Mercury
        let wed = compute_planetary_hours(&days, utc_epoch(2026, 12, 16, 7, 43, 0)).unwrap();
        assert_eq!(wed.day_ruler, Planet::Mercury);
        assert_eq!(wed.current.period, Period::Day);
        assert_eq!(wed.current.hour_number, 1);
        assert_eq!(wed.current.planet, Planet::Mercury);
        assert_eq!(wed.current.planet.nature(), PlanetNature::Mixed);
    }

    #[test]
    fn dst_spring_forward_night_uses_physical_utc_duration() {
        // Sat 28.03.2026 (CET +60): sunset 19:08 local = 18:08 UTC
        // Sun 29.03.2026 (CEST +120): sunrise 07:25 local = 05:25 UTC
        // Physical night length = 11h 17m = 40620s (not 12h 17m).
        let days = vec![
            make_day("28.03.2026", "06:28", "19:08", 60),
            make_day("29.03.2026", "07:25", "20:10", 120),
        ];

        let snap = compute_planetary_hours(&days, utc_epoch(2026, 3, 28, 18, 10, 0)).unwrap();
        assert_eq!(snap.day_ruler, Planet::Saturn);
        assert_eq!(snap.current.period, Period::Night);
        assert_eq!(snap.current.hour_number, 1);
        assert_eq!(snap.period_start_hm, (19, 8));
        assert_eq!(snap.period_end_hm, (7, 25));
        let first_hour_secs = snap.current.end_epoch - snap.current.start_epoch;
        assert_eq!(first_hour_secs, 40_620 / 12);
    }

    #[test]
    fn single_day_pack_falls_back_gracefully_at_edges() {
        let days = vec![make_day("15.12.2026", "08:42", "16:28", 60)];
        // Before sunrise (missing yesterday)
        let pre = compute_planetary_hours(&days, utc_epoch(2026, 12, 15, 2, 0, 0)).unwrap();
        assert_eq!(pre.current.period, Period::Night);
        assert_eq!(pre.day_ruler, Planet::Moon); // Monday ruler
                                                 // After sunset (missing tomorrow)
        let post = compute_planetary_hours(&days, utc_epoch(2026, 12, 15, 20, 0, 0)).unwrap();
        assert_eq!(post.current.period, Period::Night);
        assert_eq!(post.day_ruler, Planet::Mars); // Tuesday ruler
    }

    #[test]
    fn missing_sunrise_returns_none() {
        let days = vec![make_day("15.12.2026", "", "16:28", 60)];
        assert!(compute_planetary_hours(&days, utc_epoch(2026, 12, 15, 12, 0, 0)).is_none());
    }
}
