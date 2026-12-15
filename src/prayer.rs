//! Re-exports the pure prayer-time models (`DayTimes`, `PrayerPack`) and
//! timezone offset resolution from `namaz-vakti-logic`.
//!
//! Prayer times are delivered exclusively over AWS IoT (`cmd/<thing>/prayers`);
//! this device never makes direct HTTPS calls to external prayer APIs.

pub use namaz_vakti_logic::prayer_times::{resolve_offset_seconds, DayTimes, PrayerPack};
