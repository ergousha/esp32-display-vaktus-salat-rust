//! Hardware PWM driver for the ST7796S display backlight on GPIO27 via ESP32
//! LEDC (see issue #56).
//!
//! Wraps [`LedcDriver`] with:
//! - Perceptual gamma mapping (`namaz_vakti_logic::backlight::perceived_percent_to_duty`)
//! - Smooth, non-blocking ESP-IDF hardware fading (`LedcDriver::fade_with_time`)
//! - Non-blocking fade deferral for the original ESP32: on classic ESP32
//!   (`SOC_LEDC_SUPPORT_FADE_STOP == 0`), calling LEDC while a hardware fade is
//!   still active blocks on the driver's fade semaphore until the running fade
//!   completes. Tracking `fade_busy_until` and deferring overlapping requests
//!   to [`Backlight::poll`] ensures the UI/touch loop never freezes.
//! - Change gating so calling [`Backlight::set_percent`] on every 1-second tick
//!   is a cheap no-op except at phase transitions or interactive changes.

use std::time::{Duration, Instant};

use esp_idf_svc::hal::ledc::LedcDriver;
use esp_idf_svc::sys::EspError;

use namaz_vakti_logic::backlight::{
    perceived_percent_to_duty, BacklightConfig, MAX_BRIGHTNESS_PERCENT,
};

/// Smooth fade duration (ms) for scheduled sunrise/sunset/night transitions and
/// remote shadow updates.
pub const FADE_SCHEDULE_MS: u32 = 1500;

/// Brisk fade duration (ms) when brightening the screen on touch to open
/// Settings at night.
pub const FADE_WAKE_MS: u32 = 300;

/// Gentle fade duration (ms) when dimming back to the scheduled level after
/// leaving Settings.
pub const FADE_SLEEP_MS: u32 = 800;

/// Responsive fade duration (ms) for live preview while adjusting levels inside
/// the Brightness settings screen.
pub const FADE_PREVIEW_MS: u32 = 120;

/// Small safety margin (ms) past the nominal fade duration so the ESP-IDF fade
/// completion ISR has released its channel semaphore before the next call.
const FADE_GUARD_MS: u64 = 25;

/// Owns the LEDC PWM channel driving GPIO27, tracks the active perceived
/// brightness percentage, and defers overlapping fade requests so the UI thread
/// never blocks on classic ESP32's LEDC fade semaphore.
pub struct Backlight<'d> {
    driver: LedcDriver<'d>,
    last_percent: Option<u8>,
    fade_busy_until: Option<Instant>,
    pending: Option<(u8, u32)>,
}

impl<'d> Backlight<'d> {
    /// Initializes the backlight at 100% immediately (no fade delay on boot so
    /// startup splashes, touch calibration, and WiFi setup are clearly lit).
    pub fn new(mut driver: LedcDriver<'d>) -> Result<Self, EspError> {
        let duty = perceived_percent_to_duty(MAX_BRIGHTNESS_PERCENT, driver.get_max_duty());
        driver.set_duty(duty)?;
        Ok(Self {
            driver,
            last_percent: Some(MAX_BRIGHTNESS_PERCENT),
            fade_busy_until: None,
            pending: None,
        })
    }

    /// Transitions the backlight to `percent` (perceived brightness, clamped to
    /// `10..=100`) using a non-blocking hardware fade over `fade_ms`
    /// milliseconds (or an immediate duty write when `fade_ms == 0`).
    ///
    /// If a hardware fade is currently in progress on this channel, the latest
    /// target is queued in `pending` and started from [`Self::poll`] once the
    /// active fade finishes, avoiding blocking the UI/touch loop.
    pub fn set_percent(&mut self, percent: u8, fade_ms: u32) -> Result<(), EspError> {
        let clamped = BacklightConfig::clamp_percent(percent);

        // Flush any completed pending fade first if the channel is already free.
        let now = Instant::now();
        let busy = self.fade_busy_until.is_some_and(|until| now < until);
        if !busy {
            self.fade_busy_until = None;
        }

        let effective = self.pending.map(|(p, _)| p).or(self.last_percent);
        if effective == Some(clamped) {
            return Ok(());
        }

        if busy {
            if self.last_percent == Some(clamped) {
                // Target matches the fade already running — drop the superseded pending fade.
                self.pending = None;
            } else {
                self.pending = Some((clamped, fade_ms));
            }
            return Ok(());
        }

        self.pending = None;
        self.apply_now(clamped, fade_ms)
    }

    /// Applies any deferred backlight transition once the previous hardware
    /// fade has finished. Cheap no-op when idle or still fading; call from the
    /// main and Settings touch-poll loops.
    pub fn poll(&mut self) -> Result<(), EspError> {
        let Some((target, fade_ms)) = self.pending else {
            return Ok(());
        };
        if self
            .fade_busy_until
            .is_some_and(|until| Instant::now() < until)
        {
            return Ok(());
        }
        self.fade_busy_until = None;
        self.pending = None;
        if self.last_percent == Some(target) {
            return Ok(());
        }
        self.apply_now(target, fade_ms)
    }

    fn apply_now(&mut self, percent: u8, fade_ms: u32) -> Result<(), EspError> {
        let max_duty = self.driver.get_max_duty();
        let duty = perceived_percent_to_duty(percent, max_duty);
        if fade_ms == 0 {
            self.driver.set_duty(duty)?;
            self.fade_busy_until = None;
        } else {
            let ms = fade_ms.min(i32::MAX as u32) as i32;
            self.driver.fade_with_time(duty, ms, false)?;
            self.fade_busy_until =
                Some(Instant::now() + Duration::from_millis(u64::from(fade_ms) + FADE_GUARD_MS));
        }
        self.last_percent = Some(percent);
        log::info!("Backlight -> {percent}% (duty {duty}/{max_duty}, fade {fade_ms}ms)");
        Ok(())
    }
}
