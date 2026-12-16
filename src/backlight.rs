//! Hardware PWM driver for the ST7796S display backlight on GPIO27 via ESP32
//! LEDC (see issue #56).
//!
//! Wraps [`LedcDriver`] with:
//! - Perceptual gamma mapping (`namaz_vakti_logic::backlight::perceived_percent_to_duty`)
//! - Smooth, non-blocking ESP-IDF hardware fading (`LedcDriver::fade_with_time`)
//! - Change gating so calling [`Backlight::set_percent`] on every 1-second tick
//!   is a cheap no-op except at phase transitions or interactive changes.

use esp_idf_svc::hal::ledc::LedcDriver;
use esp_idf_svc::sys::EspError;

use namaz_vakti_logic::backlight::{
    perceived_percent_to_duty, BacklightConfig, MAX_BRIGHTNESS_PERCENT,
};

/// Smooth fade duration (ms) for scheduled sunrise/sunset/night transitions and
/// remote shadow updates.
pub const FADE_SCHEDULE_MS: u32 = 2000;

/// Brisk fade duration (ms) when brightening the screen on touch to open
/// Settings at night.
pub const FADE_WAKE_MS: u32 = 300;

/// Gentle fade duration (ms) when dimming back to the scheduled level after
/// leaving Settings.
pub const FADE_SLEEP_MS: u32 = 1200;

/// Responsive fade duration (ms) for live preview while adjusting levels inside
/// the Brightness settings screen.
pub const FADE_PREVIEW_MS: u32 = 120;

/// Owns the LEDC PWM channel driving GPIO27 and tracks the last perceived
/// brightness percentage applied so redundant updates are skipped.
pub struct Backlight<'d> {
    driver: LedcDriver<'d>,
    last_percent: Option<u8>,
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
        })
    }

    /// Returns the last perceived brightness percentage applied (`10..=100`).
    pub fn current_percent(&self) -> u8 {
        self.last_percent.unwrap_or(MAX_BRIGHTNESS_PERCENT)
    }

    /// Transitions the backlight to `percent` (perceived brightness, clamped to
    /// `10..=100`) using a non-blocking hardware fade over `fade_ms`
    /// milliseconds (or an immediate duty write when `fade_ms == 0`).
    ///
    /// A no-op when `percent` already matches the active level.
    pub fn set_percent(&mut self, percent: u8, fade_ms: u32) -> Result<(), EspError> {
        let clamped = BacklightConfig::clamp_percent(percent);
        if self.last_percent == Some(clamped) {
            return Ok(());
        }

        let max_duty = self.driver.get_max_duty();
        let duty = perceived_percent_to_duty(clamped, max_duty);
        if fade_ms == 0 {
            self.driver.set_duty(duty)?;
        } else {
            let ms = fade_ms.min(i32::MAX as u32) as i32;
            self.driver.fade_with_time(duty, ms, false)?;
        }
        self.last_percent = Some(clamped);
        log::info!("Backlight -> {clamped}% (duty {duty}/{max_duty}, fade {fade_ms}ms)");
        Ok(())
    }
}
