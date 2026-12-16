mod about;
mod backlight;
mod backlight_screen;
mod cache;
mod cloud;
mod framebuf;
mod keyboard;
mod location;
mod location_setup;
mod planetary_screen;
mod prayer;
mod rgb_led;
mod segdisplay;
mod settings;
mod settings_screen;
mod text;
mod time_utils;
mod touch;
mod touch_calibration;
mod wifi_credentials;
mod wifi_setup;

use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use embedded_graphics::{
    mono_font::{iso_8859_9::FONT_9X18_BOLD, MonoTextStyle},
    prelude::*,
    primitives::{PrimitiveStyle, PrimitiveStyleBuilder, Rectangle, StrokeAlignment},
    text::{Alignment, Text},
};
use embedded_svc::wifi::{AuthMethod, ClientConfiguration, Configuration as WifiConfiguration};
use esp_idf_svc::{
    eventloop::EspSystemEventLoop,
    hal::{
        gpio::PinDriver,
        ledc::{
            config::TimerConfig as LedcTimerConfig, LedcDriver, LedcTimerDriver,
            Resolution as LedcResolution,
        },
        peripherals::Peripherals,
        spi::{config::Config as SpiConfig, Dma, SpiDeviceDriver, SpiDriver, SpiDriverConfig},
        units::FromValueType,
    },
    nvs::EspDefaultNvsPartition,
    sntp::{EspSntp, SyncStatus},
    wifi::{BlockingWifi, EspWifi},
};
use mipidsi::{
    interface::SpiInterface,
    models::ST7796,
    options::{ColorOrder, Orientation, Rotation},
    Builder,
};

use namaz_vakti_logic::backlight as backlight_logic;
use namaz_vakti_logic::cloud::{DateMode, LocalDirty};
use namaz_vakti_logic::language::{self, Language, Msg};
use namaz_vakti_logic::planetary_hours;
use namaz_vakti_logic::zone::Zone;

use cloud::CloudToUi;
use framebuf::BufferedDisplay;
use location::SelectedLocation;
use prayer::{DayTimes, PrayerPack};
use time_utils::LocalTime;
use touch::Xpt2046;
use wifi_credentials::WifiCredentials;

// `PLATFORM`: this product as platform.toml describes it (platform-build).
include!(concat!(env!("OUT_DIR"), "/platform.rs"));

type Rgb565 = embedded_graphics::pixelcolor::Rgb565;

// Pixel-art palette (issue #15). Hex values are converted to RGB565 with the
// standard truncation (R,B: hex >> 3; G: hex >> 2). The panel is configured for
// BGR order at the MADCTL level, so `Rgb565::new(r, g, b)` still maps to logical
// RGB here. Solid colors only — no gradients, no anti-aliasing.

/// Background — Deep Night Navy `#0A1128`.
fn col_bg() -> Rgb565 {
    Rgb565::new(1, 4, 5)
}
/// Primary active accent — Mustard Yellow `#ECC94B`.
fn col_accent() -> Rgb565 {
    Rgb565::new(29, 50, 9)
}
/// Dark text drawn on top of a mustard fill (settings/wifi buttons). Uses the
/// navy background so filled accent buttons read as inverted.
fn col_accent_dark() -> Rgb565 {
    Rgb565::new(1, 4, 5)
}
/// Secondary active accent — Ice White `#E2E8F0`.
fn col_text() -> Rgb565 {
    Rgb565::new(28, 58, 30)
}
/// Muted text / inactive borders — Ash Gray `#4A5568`.
fn col_dim() -> Rgb565 {
    Rgb565::new(9, 21, 13)
}
/// Subtle card fill on the navy background (settings/wifi surfaces).
fn col_card_bg() -> Rgb565 {
    Rgb565::new(2, 8, 7)
}

/// Progress-bar track for the consumed (elapsed) portion — a navy just barely
/// lighter than the background (`#141C38`) so the full bar silhouette stays
/// visible and the remaining colored slice doesn't read as detached.
fn col_track() -> Rgb565 {
    Rgb565::new(2, 7, 7)
}
/// Progress-bar zone: *Fazilet* time — Emerald Green `#48BB78`.
fn col_zone_fazilet() -> Rgb565 {
    Rgb565::new(9, 46, 15)
}
/// Progress-bar zone: *Cevaz* time — Warm Orange `#ED8936`.
fn col_zone_cevaz() -> Rgb565 {
    Rgb565::new(29, 34, 6)
}
/// Progress-bar zone: *Kerahet* time — Warning Red `#E53E3E`.
fn col_zone_kerahet() -> Rgb565 {
    Rgb565::new(28, 15, 7)
}

/// The status-bar color for a fıkh [`Zone`] — the on-screen half of the shared
/// zone mapping. Used to tint the *current* prayer box so it matches the zone
/// the countdown is in; the RGB status LED derives its own pattern from the same
/// [`Zone`] (see [`rgb_led`]), so screen and LED can never drift. The zone
/// thresholds themselves live once in [`Zone::from_progress`].
fn zone_display_color(zone: Zone) -> Rgb565 {
    match zone {
        Zone::Fazilet => col_zone_fazilet(),
        Zone::Cevaz => col_zone_cevaz(),
        Zone::Kerahet => col_zone_kerahet(),
    }
}

// Big seven-segment countdown geometry ("HH:MM:SS"). Sized so all 8 glyphs fit
// within the 480px panel with margins; rendered through the shared strip
// framebuffer ([`framebuf::BufferedDisplay`]).
const CD_DIGIT_W: u32 = 42;
const CD_DIGIT_H: u32 = 80;
const CD_THICK: u32 = 10;
const CD_GAP: u32 = 10;
const CD_DIGITS_Y: i32 = 74;

const BAR_X: i32 = 40;
const BAR_Y: i32 = 190;
const BAR_W: u32 = 400;
const BAR_H: u32 = 10;

/// Active dashboard view rotated automatically every [`VIEW_ROTATE_INTERVAL`]
/// or immediately when the user taps anywhere outside the settings icon.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DashboardView {
    PrayerTimes,
    PlanetaryHours,
}

const VIEW_ROTATE_INTERVAL: Duration = Duration::from_secs(10);

fn main() -> anyhow::Result<()> {
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();

    let peripherals = Peripherals::take()?;
    let sys_loop = EspSystemEventLoop::take()?;
    let nvs = EspDefaultNvsPartition::take()?;
    // Before anything that can block (WiFi setup waits for a person): a new
    // OTA image that never reaches AWS IoT must still be rolled back.
    device_sdk::start_rollback_guard();
    // Counts the boot and starts the bench console (ergo commission).
    let platform = device_sdk::Platform::init(&PLATFORM, nvs.clone())?;

    // --- Persisted UI settings (language + header date mode) ---
    // Loaded before the first splash so every status message renders in the
    // saved language; defaults to Türkçe / Miladi on a fresh device.
    let settings_nvs = settings::open(nvs.clone())?;
    let mut settings = settings::load(&settings_nvs);
    log::info!("Loaded settings: {settings:?}");

    // --- Backlight (12-bit PWM with hardware fade via LEDC, GPIO27) ---
    let ledc_timer = LedcTimerDriver::new(
        peripherals.ledc.timer0,
        &LedcTimerConfig::new()
            .frequency(5.kHz().into())
            .resolution(LedcResolution::Bits12),
    )?;
    let ledc_driver = LedcDriver::new(
        peripherals.ledc.channel0,
        ledc_timer,
        peripherals.pins.gpio27,
    )?;
    let mut backlight = backlight::Backlight::new(ledc_driver)?;

    // --- Onboard RGB status LED (issue #17) ---
    // Common-anode tricolor LED on GPIO 22/16/17; the driver hides the
    // active-low inversion and mirrors the dashboard's fıkh-zone status color.
    // Starts off until the first countdown tick resolves a zone.
    let mut rgb_led = rgb_led::RgbLed::new(
        peripherals.pins.gpio22, // Red
        peripherals.pins.gpio16, // Green
        peripherals.pins.gpio17, // Blue
    )?;

    // --- Display + touch (ST7796S + XPT2046, sharing SPI2/HSPI; pin map
    // reverse-engineered from the board's C/ESP-IDF/LVGL project, see
    // README.md) ---
    let dc = PinDriver::output(peripherals.pins.gpio2)?;

    /// 4-byte aligned transfer buffer for `mipidsi::interface::SpiInterface`.
    /// ESP-IDF's SPI DMA driver requires 4-byte aligned pointer and length to
    /// transmit zero-copy without allocating a temporary bounce buffer per write.
    #[repr(align(4))]
    struct DmaBuf<const N: usize>([u8; N]);
    const SPI_DMA_BUF_SIZE: usize = 8192;

    let spi_bus = Rc::new(SpiDriver::new(
        peripherals.spi2,
        peripherals.pins.gpio14,       // SCLK
        peripherals.pins.gpio13,       // MOSI
        Some(peripherals.pins.gpio12), // MISO (needed for touch reads)
        &SpiDriverConfig::new().dma(Dma::Auto(SPI_DMA_BUF_SIZE)),
    )?);

    // 80MHz write-only matches the board's own C/LVGL driver config
    // (CONFIG_LV_TFT_SPI_CLK_DIVIDER_1 = undivided 80MHz APB clock).
    let display_spi_config = SpiConfig::new()
        .baudrate(80.MHz().into())
        .data_mode(embedded_hal::spi::MODE_0)
        .write_only(true);
    let spi_device = SpiDeviceDriver::new(
        spi_bus.clone(),
        Some(peripherals.pins.gpio15), // CS
        &display_spi_config,
    )?;

    // XPT2046 is a much slower ADC part than the display controller.
    let touch_spi_config = SpiConfig::new()
        .baudrate(2.MHz().into())
        .data_mode(embedded_hal::spi::MODE_0);
    let touch_spi = SpiDeviceDriver::new(
        spi_bus,
        Some(peripherals.pins.gpio33), // CS
        &touch_spi_config,
    )?;
    let mut touch = Xpt2046::new(touch_spi);

    let mut display_buffer = DmaBuf([0u8; SPI_DMA_BUF_SIZE]);
    let di = SpiInterface::new(spi_device, dc, &mut display_buffer.0);

    let mut delay = esp_idf_svc::hal::delay::Ets;
    let raw_display = Builder::new(ST7796, di)
        .color_order(ColorOrder::Bgr)
        // This panel's column address order is the mirror of mipidsi's default
        // for any rotation (confirmed against the C driver's MADCTL values:
        // 0x48 portrait / 0x28 landscape both have the same fixed-up parity).
        .orientation(Orientation {
            rotation: Rotation::Deg90,
            mirrored: true,
        })
        .init(&mut delay)
        .map_err(|e| anyhow::anyhow!("display init failed: {e:?}"))?;
    let mut display = BufferedDisplay::new(raw_display, framebuf::STRIP_CAPACITY_PIXELS);

    draw_status(
        &mut display,
        &[
            language::text(settings.language, Msg::AppTitle),
            language::text(settings.language, Msg::Starting),
        ],
        settings.language,
    )?;

    // --- Touchscreen calibration ---
    // Runs before WiFi so the panel's raw X/Y → screen mapping is ready for any
    // future touch-driven UI. A saved calibration in NVS is reused as-is;
    // holding the screen through this splash for 5s forces a re-calibration
    // (the only trigger for now — no settings-menu entry point yet).
    let touch_cal_nvs = touch_calibration::open(nvs.clone())?;
    let force_recalibrate =
        touch_calibration::recalibration_requested(&mut display, &mut touch, settings.language);
    if force_recalibrate {
        log::info!("Re-calibration gesture detected; clearing saved touch calibration");
        touch_calibration::clear(&touch_cal_nvs);
    }
    let mut calibration = match touch_calibration::load(&touch_cal_nvs) {
        Some(cal) if !force_recalibrate => {
            log::info!("Loaded saved touch calibration: {cal:?}");
            cal
        }
        _ => {
            let outcome = touch_calibration::run_wizard(
                &mut display,
                &mut touch,
                480,
                320,
                settings.language,
            );
            if outcome.should_persist() {
                touch_calibration::save(&touch_cal_nvs, &outcome.calibration());
            }
            outcome.calibration()
        }
    };
    // The dashboard's main loop maps raw touches with
    // `calibration.to_screen(x_raw, y_raw)` to hit-test the header gear icon,
    // which opens the settings screen.
    log::info!("Touch calibration ready: {calibration:?}");
    // The wizard/gesture painted over the splash; restore it before WiFi.
    draw_status(
        &mut display,
        &[
            language::text(settings.language, Msg::AppTitle),
            language::text(settings.language, Msg::Starting),
        ],
        settings.language,
    )?;

    // --- Prayer-time cache: opened before WiFi so a failed reconnect can show
    // a "reconnecting" indicator (there is cached data to fall back on) rather
    // than a first-time "connecting" splash. ---
    let cache_nvs = cache::open(nvs.clone())?;
    let mut prayer_pack: Option<PrayerPack> = cache::load(&cache_nvs);
    let mut days_data: Vec<DayTimes> = prayer_pack
        .as_ref()
        .map(PrayerPack::to_day_times)
        .unwrap_or_default();
    let have_cache = !days_data.is_empty();

    // --- Persisted prayer-time location (issue #21) ---
    // The district id here is the `/vakitler/{id}` key for every fetch; a fresh
    // device with nothing stored defaults to Haarlem (the historical location).
    let location_nvs = location::open(nvs.clone())?;
    let mut selected_location = location::load(&location_nvs);
    log::info!("Loaded location: {selected_location:?}");

    // --- WiFi credentials + connection ---
    // Credentials live in NVS (set on-device via the setup flow below). Wi-Fi
    // written at the bench (`ergo commission`) seeds them on first boot, so a
    // headless bench unit connects without a person to tap through setup.
    let wifi_nvs = wifi_credentials::open(nvs.clone())?;
    seed_credentials_from_platform(&wifi_nvs, &platform);
    let creds = wifi_credentials::load(&wifi_nvs);

    let mut wifi = BlockingWifi::wrap(
        EspWifi::new(peripherals.modem, sys_loop.clone(), Some(nvs.clone()))?,
        sys_loop,
    )?;

    // Saved credentials get a bounded retry budget; success continues to
    // NTP/fetch as before. With no saved credentials, or once the budget is
    // exhausted, drop into the blocking on-device setup flow instead of the old
    // reboot-loop-on-failure behavior.
    let mut connected = false;
    if let Some(c) = &creds {
        connected = try_connect(
            &mut display,
            &mut wifi,
            c,
            settings.language,
            WIFI_CONNECT_ATTEMPTS,
            have_cache,
        );
    }
    if !connected {
        provision_and_connect(
            &mut display,
            &mut touch,
            &calibration,
            &mut wifi,
            &wifi_nvs,
            settings.language,
        )?;
    }
    log::info!("WiFi connected");

    // --- Time sync (NTP) ---
    draw_status(
        &mut display,
        &[language::text(settings.language, Msg::TimeSyncing)],
        settings.language,
    )?;
    let sntp = EspSntp::new_default()?;
    let sync_deadline = SystemTime::now() + Duration::from_secs(20);
    while sntp.get_sync_status() != SyncStatus::Completed && SystemTime::now() < sync_deadline {
        std::thread::sleep(Duration::from_millis(250));
    }
    log::info!("SNTP sync status: {:?}", sntp.get_sync_status());

    // --- Cloud link (AWS IoT: provisioning, OTA updates, shadow, prayer packs,
    // lazy-cached location search) ---
    // Runs on its own thread; the dashboard never blocks on it.
    let mut cloud = cloud::spawn(platform, nvs.clone());

    let mut last_fetch_attempt: i64 = 0;
    let mut pending_location: Option<PendingLocation> = None;
    let mut status_screen: Option<Msg> = None;

    if days_data.is_empty() {
        log::info!(
            "No cached prayer pack in NVS; waiting for cloud (district {})",
            selected_location.district_id
        );
        draw_status(
            &mut display,
            &[language::text(settings.language, Msg::WaitingForCloud)],
            settings.language,
        )?;
        status_screen = Some(Msg::WaitingForCloud);
        cloud.request_prayers(selected_location.district_id.clone(), None);
        last_fetch_attempt = now_epoch();
    } else if let Some(pack) = &prayer_pack {
        log::info!(
            "Loaded cached prayer pack from NVS (id={}, days={}, valid_until={})",
            pack.id,
            pack.d.len(),
            pack.valid_until
        );
    }
    log_main_stack_hwm("boot");

    // Tracks what's currently on screen so the main loop only repaints the
    // small regions that actually changed instead of the whole panel (a full
    // 480x320 clear+redraw took 100-200ms and was visibly flickering).
    let mut frame_state: Option<FrameState> = None;
    // The header line (wall clock at minute resolution, date, weekday) and the
    // "next vakit" label only change once a minute, so they're gated on the
    // minute to avoid needlessly repainting text every second.
    let mut last_drawn_minute: Option<i64> = None;
    // The big countdown + progress bar tick every second. Rendering goes through
    // the shared strip framebuffer (`display`) to keep updates flicker-free.
    let mut last_drawn_second: Option<i64> = None;
    // The Planetary Hours screen has no ticking seconds and repaints once per
    // minute (or immediately when rotated into view).
    let mut active_view = DashboardView::PrayerTimes;
    let mut last_view_switch = Instant::now();
    let mut last_planetary_minute: Option<i64> = None;

    // The header date mode now comes from persisted settings rather than a
    // tap gesture. `press_handled` de-bounces the gear tap so one finger-down
    // opens the settings screen exactly once.
    let mut press_handled = false;

    let mut last_tick = Instant::now() - Duration::from_secs(1); // run the first tick immediately

    // --- Main loop ---
    loop {
        // Process cloud events (incoming prayer packs and shadow config deltas)
        // on every loop iteration so updates apply immediately.
        while let Some(ev) = cloud.try_recv() {
            match ev {
                CloudToUi::PrayerPackReceived(pack) => {
                    if let Some(err) = pack.error {
                        log::warn!("Cloud prayer fetch error for {}: {err}", pack.id);
                        if pending_location
                            .as_ref()
                            .is_some_and(|p| p.location.district_id == pack.id)
                        {
                            log::warn!(
                                "Keeping previous location {} after failed cloud switch to {}",
                                selected_location.district_id,
                                pack.id
                            );
                            pending_location = None;
                        }
                        cloud.report_state(Some(err));
                    } else if pack.is_valid_data() {
                        if pending_location
                            .as_ref()
                            .is_some_and(|p| p.location.district_id == pack.id)
                        {
                            let pending = pending_location.take().expect("checked above");
                            log::info!(
                                "Committing atomic remote location switch to {} ({})",
                                pending.location.district_name,
                                pending.location.district_id
                            );
                            location::save(&location_nvs, &pending.location);
                            cache::save(&cache_nvs, &pack);
                            selected_location = pending.location;
                            days_data = pack.to_day_times();
                            prayer_pack = Some(pack);
                            frame_state = None;
                            status_screen = None;
                            last_drawn_minute = None;
                            last_drawn_second = None;
                            last_planetary_minute = None;
                            cloud.report_state(None);
                        } else if pack.id == selected_location.district_id {
                            if prayer_pack.as_ref() == Some(&pack) {
                                log::debug!(
                                    "Prayer pack for {} unchanged; skipping NVS write",
                                    pack.id
                                );
                            } else {
                                log::info!(
                                    "Applied prayer pack for {} ({} days, valid_until={})",
                                    pack.id,
                                    pack.d.len(),
                                    pack.valid_until
                                );
                                cache::save(&cache_nvs, &pack);
                                days_data = pack.to_day_times();
                                prayer_pack = Some(pack);
                                frame_state = None;
                                status_screen = None;
                                last_drawn_minute = None;
                                last_drawn_second = None;
                                last_planetary_minute = None;
                                cloud.report_state(None);
                            }
                        } else {
                            log::debug!(
                                "Ignoring prayer pack for district {} (active={}, pending={:?})",
                                pack.id,
                                selected_location.district_id,
                                pending_location.as_ref().map(|p| &p.location.district_id)
                            );
                        }
                    }
                }
                CloudToUi::RemoteConfigDelta(delta) => {
                    let applied = delta.apply_delta(
                        settings.language,
                        settings.date_mode,
                        &selected_location,
                        settings.backlight,
                    );
                    let mut screen_changed = false;
                    let mut config_changed = false;
                    if let Some(lang) = applied.language {
                        log::info!("Applying remote shadow language: {lang:?}");
                        settings.language = lang;
                        settings::save_language(&settings_nvs, lang);
                        screen_changed = true;
                        config_changed = true;
                    }
                    if let Some(mode) = applied.date_mode {
                        log::info!("Applying remote shadow date_mode: {mode:?}");
                        settings.date_mode = mode;
                        settings::save_date_mode(&settings_nvs, mode);
                        screen_changed = true;
                        config_changed = true;
                    }
                    if let Some(bl) = applied.backlight {
                        log::info!("Applying remote shadow backlight: {bl:?}");
                        settings.backlight = bl;
                        settings::save_backlight(&settings_nvs, bl);
                        let target = backlight_logic::target_percent(
                            &days_data,
                            now_epoch(),
                            &settings.backlight,
                        );
                        if let Err(e) = backlight.set_percent(target, backlight::FADE_SCHEDULE_MS) {
                            log::warn!("Backlight update after shadow delta failed: {e:?}");
                        }
                        config_changed = true;
                    }
                    if let Some(new_loc) = applied.location {
                        let need_pack = new_loc.district_id != selected_location.district_id
                            || prayer_pack
                                .as_ref()
                                .is_none_or(|p| p.id != new_loc.district_id);
                        if need_pack {
                            log::info!(
                                "Staging atomic remote location change to {} ({})",
                                new_loc.district_name,
                                new_loc.district_id
                            );
                            let district_id = new_loc.district_id.clone();
                            pending_location = Some(PendingLocation {
                                location: new_loc,
                                requested_at: Instant::now(),
                            });
                            cloud.request_prayers(district_id, None);
                        } else {
                            location::save(&location_nvs, &new_loc);
                            selected_location = new_loc;
                            screen_changed = true;
                            config_changed = true;
                        }
                    }
                    if screen_changed {
                        frame_state = None;
                        status_screen = None;
                        last_drawn_minute = None;
                        last_drawn_second = None;
                        last_planetary_minute = None;
                    }
                    if !applied.errors.is_empty() {
                        let err = applied.errors.join(",");
                        log::warn!("Rejected invalid shadow delta fields: {err}");
                        cloud.report_state(Some(err));
                    } else if config_changed {
                        cloud.report_state(None);
                    }
                }
                CloudToUi::LocationResults(_) => {}
            }
        }

        if pending_location
            .as_ref()
            .is_some_and(|p| p.requested_at.elapsed() >= Duration::from_secs(30))
        {
            if let Some(p) = pending_location.take() {
                log::warn!(
                    "Remote location switch to {} timed out; keeping {}",
                    p.location.district_id,
                    selected_location.district_id
                );
                cloud.report_state(Some("location_switch_timeout".into()));
            }
        }

        // Flush any deferred backlight fade once the previous hardware fade
        // completes (non-blocking on classic ESP32).
        if let Err(e) = backlight.poll() {
            log::warn!("Backlight poll failed: {e:?}");
        }

        // Touch is polled every iteration (fast) so taps feel responsive; the
        // heavier clock/refresh logic below only runs once a second. Tapping
        // the top-right gear icon opens Settings; tapping anywhere else on the
        // dashboard toggles between Prayer Times and Planetary Hours.
        match touch.sample_position() {
            Ok(Some((x_raw, y_raw))) => {
                if !press_handled {
                    press_handled = true;
                    let (x, y) = calibration.to_screen(x_raw, y_raw);
                    if settings_screen::point_in_icon(x, y) {
                        // Temporarily brighten to daytime level when opening
                        // Settings during Evening/Night auto-dim so menus and
                        // touch keyboards stay legible without overriding an
                        // explicit Manual brightness setting.
                        if settings.backlight.auto_dim
                            && matches!(
                                backlight_logic::resolve_phase(&days_data, now_epoch()),
                                Some(
                                    backlight_logic::BacklightPhase::Evening
                                        | backlight_logic::BacklightPhase::Night
                                )
                            )
                        {
                            if let Err(e) = backlight
                                .set_percent(settings.backlight.day, backlight::FADE_WAKE_MS)
                            {
                                log::warn!("Backlight wake fade failed: {e:?}");
                            }
                        }
                        match run_settings_screen(
                            &mut display,
                            &mut touch,
                            &calibration,
                            &settings_nvs,
                            &mut settings,
                            &mut backlight,
                            &cloud,
                        )? {
                            SettingsExit::Back => {}
                            SettingsExit::Brightness => {
                                backlight_screen::run(
                                    &mut display,
                                    &mut touch,
                                    &calibration,
                                    &settings_nvs,
                                    &mut settings.backlight,
                                    settings.language,
                                    &mut backlight,
                                    &cloud,
                                )?;
                            }
                            SettingsExit::Wifi => {
                                // Re-provision on demand: run setup, then connect
                                // + persist on success. A cancel or failed connect
                                // leaves the existing credentials untouched.
                                if let Some(new_creds) = wifi_setup::run_setup(
                                    &mut display,
                                    &mut touch,
                                    &calibration,
                                    &mut wifi,
                                    settings.language,
                                )? {
                                    if try_connect(
                                        &mut display,
                                        &mut wifi,
                                        &new_creds,
                                        settings.language,
                                        WIFI_CONNECT_ATTEMPTS,
                                        false,
                                    ) {
                                        wifi_credentials::save(&wifi_nvs, &new_creds);
                                    } else {
                                        let _ = draw_status(
                                            &mut display,
                                            &[language::text(
                                                settings.language,
                                                Msg::WifiConnectFailed,
                                            )],
                                            settings.language,
                                        );
                                        std::thread::sleep(Duration::from_secs(2));
                                    }
                                }
                            }
                            SettingsExit::Recalibrate => {
                                touch_calibration::clear(&touch_cal_nvs);
                                let outcome = touch_calibration::run_wizard(
                                    &mut display,
                                    &mut touch,
                                    480,
                                    320,
                                    settings.language,
                                );
                                if outcome.should_persist() {
                                    touch_calibration::save(&touch_cal_nvs, &outcome.calibration());
                                }
                                calibration = outcome.calibration();
                            }
                            SettingsExit::About => {
                                // The MAC comes from the station interface; a
                                // read error just shows a placeholder rather
                                // than aborting the page.
                                let mac = wifi
                                    .wifi()
                                    .sta_netif()
                                    .get_mac()
                                    .map(|m| {
                                        format!(
                                            "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
                                            m[0], m[1], m[2], m[3], m[4], m[5]
                                        )
                                    })
                                    .unwrap_or_else(|e| {
                                        log::warn!("Failed to read station MAC: {e:?}");
                                        "--:--:--:--:--:--".to_string()
                                    });
                                about::run(
                                    &mut display,
                                    &mut touch,
                                    &calibration,
                                    settings.language,
                                    &mac,
                                )?;
                            }
                            SettingsExit::Location => {
                                // Search + pick a new location via AWS IoT lazy
                                // cache. Location + prayer pack are committed
                                // atomically only after valid prayer data arrives.
                                if let Some(new_sel) = location_setup::run_setup(
                                    &mut display,
                                    &mut touch,
                                    &calibration,
                                    settings.language,
                                    &mut cloud,
                                )? {
                                    let _ = draw_status(
                                        &mut display,
                                        &[language::text(settings.language, Msg::LocationSaving)],
                                        settings.language,
                                    );
                                    cloud.request_prayers(new_sel.district_id.clone(), None);
                                    match cloud.wait_for_prayer_pack(
                                        &new_sel.district_id,
                                        Duration::from_secs(12),
                                    ) {
                                        Some(pack) if pack.is_valid_data() => {
                                            location::save(&location_nvs, &new_sel);
                                            cache::save(&cache_nvs, &pack);
                                            settings::mark_dirty(
                                                &settings_nvs,
                                                LocalDirty {
                                                    location: true,
                                                    ..Default::default()
                                                },
                                            );
                                            selected_location = new_sel;
                                            days_data = pack.to_day_times();
                                            prayer_pack = Some(pack);
                                            pending_location = None;
                                            last_fetch_attempt = now_epoch();
                                            cloud.notify_local_config_changed();
                                            let _ = draw_status(
                                                &mut display,
                                                &[language::text(
                                                    settings.language,
                                                    Msg::LocationSaved,
                                                )],
                                                settings.language,
                                            );
                                            std::thread::sleep(Duration::from_millis(1200));
                                        }
                                        Some(err_pack) => {
                                            let reason = err_pack
                                                .error
                                                .unwrap_or_else(|| "prayer_fetch_failed".into());
                                            log::warn!(
                                                "Cloud prayer fetch for new location failed ({reason}), keeping previous location"
                                            );
                                            cloud.report_state(Some(reason));
                                            let _ = draw_status(
                                                &mut display,
                                                &[language::text(
                                                    settings.language,
                                                    Msg::PrayerFetchFailed,
                                                )],
                                                settings.language,
                                            );
                                            std::thread::sleep(Duration::from_secs(2));
                                        }
                                        None => {
                                            log::warn!(
                                                "Timed out waiting for cloud prayer pack for {}, keeping previous location",
                                                new_sel.district_id
                                            );
                                            cloud.report_state(Some("prayer_fetch_timeout".into()));
                                            let _ = draw_status(
                                                &mut display,
                                                &[language::text(
                                                    settings.language,
                                                    Msg::PrayerFetchFailed,
                                                )],
                                                settings.language,
                                            );
                                            std::thread::sleep(Duration::from_secs(2));
                                        }
                                    }
                                }
                            }
                        }
                        log_main_stack_hwm("after_settings");
                        // Smoothly restore scheduled (or manual) backlight level
                        // after leaving Settings or any sub-screen.
                        let target = backlight_logic::target_percent(
                            &days_data,
                            now_epoch(),
                            &settings.backlight,
                        );
                        if let Err(e) = backlight.set_percent(target, backlight::FADE_SLEEP_MS) {
                            log::warn!("Backlight restore fade failed: {e:?}");
                        }
                        // Leaving settings (or a sub-flow) forces a full repaint.
                        frame_state = None;
                        status_screen = None;
                        last_drawn_minute = None;
                        last_drawn_second = None;
                        last_planetary_minute = None;
                        last_view_switch = Instant::now();
                        last_tick = Instant::now() - Duration::from_secs(1);
                    } else if status_screen.is_none()
                        && !days_data.is_empty()
                        && planetary_hours::compute_planetary_hours(&days_data, now_epoch())
                            .is_some()
                    {
                        active_view = match active_view {
                            DashboardView::PrayerTimes => DashboardView::PlanetaryHours,
                            DashboardView::PlanetaryHours => DashboardView::PrayerTimes,
                        };
                        last_view_switch = Instant::now();
                        frame_state = None;
                        last_drawn_minute = None;
                        last_drawn_second = None;
                        last_planetary_minute = None;
                        last_tick = Instant::now() - Duration::from_secs(1);
                    }
                }
            }
            Ok(None) => press_handled = false,
            Err(e) => log::warn!("Touch read failed: {e:?}"),
        }

        if status_screen.is_none()
            && !days_data.is_empty()
            && last_view_switch.elapsed() >= VIEW_ROTATE_INTERVAL
        {
            last_view_switch = Instant::now();
            let can_show_planetary =
                planetary_hours::compute_planetary_hours(&days_data, now_epoch()).is_some();
            let next_view = match active_view {
                DashboardView::PrayerTimes if can_show_planetary => DashboardView::PlanetaryHours,
                _ => DashboardView::PrayerTimes,
            };
            if next_view != active_view {
                active_view = next_view;
                frame_state = None;
                last_drawn_minute = None;
                last_drawn_second = None;
                last_planetary_minute = None;
                last_tick = Instant::now() - Duration::from_secs(1);
            }
        }

        if last_tick.elapsed() >= Duration::from_secs(1) {
            last_tick = Instant::now();

            let epoch = now_epoch();
            // Smooth sunrise/sunset backlight dimming runs across every
            // dashboard view (and falls back safely when data is missing).
            let bl_target = backlight_logic::target_percent(&days_data, epoch, &settings.backlight);
            if let Err(e) = backlight.set_percent(bl_target, backlight::FADE_SCHEDULE_MS) {
                log::warn!("Backlight update failed: {e:?}");
            }
            let offset_secs = prayer::resolve_offset_seconds(&days_data, epoch);
            let local = LocalTime::from_epoch_with_offset(epoch, offset_secs);
            let today_iso = local.iso_date();
            let today_key = local.date_key();

            let need_refresh = pending_location.is_none()
                && prayer_pack
                    .as_ref()
                    .is_none_or(|p| p.needs_refresh(&selected_location.district_id, &today_iso, 7));
            if need_refresh && epoch - last_fetch_attempt >= 300 {
                last_fetch_attempt = epoch;
                let have_until = prayer_pack
                    .as_ref()
                    .filter(|p| p.id == selected_location.district_id)
                    .map(|p| p.valid_until.clone());
                log::info!(
                    "Requesting prayer pack refresh from cloud (district={}, have_until={:?})",
                    selected_location.district_id,
                    have_until
                );
                cloud.request_prayers(selected_location.district_id.clone(), have_until);
            }

            if days_data.is_empty() {
                if status_screen != Some(Msg::WaitingForCloud) {
                    draw_status(
                        &mut display,
                        &[language::text(settings.language, Msg::WaitingForCloud)],
                        settings.language,
                    )?;
                    status_screen = Some(Msg::WaitingForCloud);
                }
                if let Err(e) = rgb_led.set_zone(None) {
                    log::warn!("RGB LED update failed: {e:?}");
                }
                frame_state = None;
                last_planetary_minute = None;
                continue;
            }

            let today_row = days_data.iter().find(|d| d.date == today_key);
            let timeline = build_timeline(&days_data, &local);
            let now_local_secs = day_start_secs(&local) + local.seconds_of_day() as i64;
            let next = timeline.iter().position(|e| e.at > now_local_secs);

            let Some(idx) = next else {
                if status_screen != Some(Msg::PrayerDataMissing) {
                    draw_status(
                        &mut display,
                        &[language::text(settings.language, Msg::PrayerDataMissing)],
                        settings.language,
                    )?;
                    status_screen = Some(Msg::PrayerDataMissing);
                }
                // No active zone while data is missing → LED off (non-fatal).
                if let Err(e) = rgb_led.set_zone(None) {
                    log::warn!("RGB LED update failed: {e:?}");
                }
                frame_state = None; // force a full repaint once data is back
                last_planetary_minute = None;
                continue;
            };
            status_screen = None;

            let next_entry = &timeline[idx];
            let remaining = next_entry.at - now_local_secs;
            let progress = if idx > 0 {
                let prev_entry = &timeline[idx - 1];
                Some(
                    (now_local_secs - prev_entry.at) as f32
                        / (next_entry.at - prev_entry.at) as f32,
                )
            } else {
                None
            };

            let today_start = day_start_secs(&local);
            let next_is_today = next_entry.at >= today_start
                && next_entry.at < today_start + time_utils::SECS_PER_DAY;
            let next_today_label = if next_is_today {
                Some(next_entry.label)
            } else {
                None
            };
            // The vakit we're currently in is the timeline entry just before the
            // next one; its box is tinted to the progress bar's active zone. Its
            // label is always one of the five names, so it maps to a today box
            // even when the "current" entry is yesterday's Yatsı.
            let current_today_label = if idx > 0 {
                Some(timeline[idx - 1].label)
            } else {
                None
            };
            // Resolve the active fıkh zone once, then derive both the on-screen
            // tint and the LED pattern from it (single source of truth). `None`
            // before the day's first entry → no tint and LED off.
            let current_zone = progress.map(Zone::from_progress);
            let current_color = current_zone.map(zone_display_color);

            // Mirror the current-vakit zone on the onboard RGB LED. The driver
            // gates on change, so this is a no-op except at 33%/66% crossings
            // and prayer transitions. An LED write error is logged and ignored
            // so a GPIO hiccup can never stall the dashboard.
            if let Err(e) = rgb_led.set_zone(current_zone) {
                log::warn!("RGB LED update failed: {e:?}");
            }

            let current_minute = now_local_secs.div_euclid(60);

            if active_view == DashboardView::PlanetaryHours {
                if let Some(snap) = planetary_hours::compute_planetary_hours(&days_data, epoch) {
                    if last_planetary_minute != Some(current_minute) {
                        let header_str = format_header_str(
                            &local,
                            today_row,
                            settings.date_mode,
                            &selected_location.header_label(),
                            settings.language,
                        );
                        planetary_screen::draw_full(
                            &mut display,
                            &header_str,
                            settings.language,
                            &snap,
                        )?;
                        last_planetary_minute = Some(current_minute);
                    }
                    continue;
                } else {
                    active_view = DashboardView::PrayerTimes;
                    frame_state = None;
                }
            }

            let day_changed = frame_state
                .as_ref()
                .map(|f| f.today_key != today_key)
                .unwrap_or(true);

            if day_changed {
                draw_full_dashboard(
                    &mut display,
                    &local,
                    today_row,
                    settings.date_mode,
                    next_entry.label,
                    next_today_label,
                    current_today_label,
                    current_color,
                    &selected_location.header_label(),
                    settings.language,
                    remaining,
                    progress,
                )?;
                last_drawn_minute = Some(current_minute);
                last_drawn_second = Some(now_local_secs);
            } else {
                let prev = frame_state.as_ref().unwrap();
                if prev.next_today_label != next_today_label
                    || prev.current_today_label != current_today_label
                    || prev.current_color != current_color
                {
                    update_cards(
                        &mut display,
                        today_row,
                        prev.next_today_label,
                        prev.current_today_label,
                        prev.current_color,
                        next_today_label,
                        current_today_label,
                        current_color,
                        settings.language,
                    )?;
                }

                // Header + next-vakit label: minute cadence (nothing here changes
                // more often than once a minute).
                if last_drawn_minute != Some(current_minute) {
                    draw_header(
                        &mut display,
                        &local,
                        today_row,
                        settings.date_mode,
                        next_entry.label,
                        &selected_location.header_label(),
                        settings.language,
                    )?;
                    last_drawn_minute = Some(current_minute);
                }

                // Big countdown + progress bar: second cadence via the shared
                // strip framebuffer.
                if last_drawn_second != Some(now_local_secs) {
                    draw_countdown(&mut display, remaining, progress)?;
                    last_drawn_second = Some(now_local_secs);
                }
            }

            frame_state = Some(FrameState {
                today_key,
                next_today_label,
                current_today_label,
                current_color,
            });
        }

        std::thread::sleep(Duration::from_millis(120));
    }
}

struct PendingLocation {
    location: SelectedLocation,
    requested_at: Instant,
}

fn log_main_stack_hwm(tag: &str) {
    let hwm = unsafe { esp_idf_svc::sys::uxTaskGetStackHighWaterMark(core::ptr::null_mut()) };
    let free_heap = unsafe { esp_idf_svc::sys::esp_get_free_heap_size() };
    let largest_block = unsafe {
        esp_idf_svc::sys::heap_caps_get_largest_free_block(esp_idf_svc::sys::MALLOC_CAP_8BIT)
    };
    log::info!(
        "mem [{tag}]: main_stack_hwm={hwm} B, free_heap={free_heap} B, largest_8bit_block={largest_block} B"
    );
}

struct FrameState {
    today_key: String,
    next_today_label: Option<&'static str>,
    current_today_label: Option<&'static str>,
    current_color: Option<Rgb565>,
}

fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn day_start_secs(local: &LocalTime) -> i64 {
    time_utils::days_from_civil(local.year, local.month, local.day) * time_utils::SECS_PER_DAY
}

struct TimelineEntry {
    label: &'static str,
    at: i64,
}

/// Builds a chronological (label, absolute-local-seconds) timeline covering
/// yesterday/today/tomorrow, so "next prayer" and "progress" resolve correctly
/// across midnight even right after Yatsi or right before Imsak.
fn build_timeline(days_data: &[DayTimes], local: &LocalTime) -> Vec<TimelineEntry> {
    let mut out = Vec::new();
    let today_days = time_utils::days_from_civil(local.year, local.month, local.day);
    for delta in [-1i64, 0, 1] {
        let (y, m, d) = time_utils::civil_from_days(today_days + delta);
        let key = time_utils::format_date_key(y, m, d);
        if let Some(row) = days_data.iter().find(|r| r.date == key) {
            let day_start = (today_days + delta) * time_utils::SECS_PER_DAY;
            for (label, secs) in row.prayer_seconds() {
                out.push(TimelineEntry {
                    label,
                    at: day_start + secs as i64,
                });
            }
        }
    }
    out
}

/// Attempts per boot/reconnect before falling back to the on-device setup flow.
/// Each attempt is bounded by the driver's own connect/DHCP timeouts, so three
/// attempts is the retry budget referenced in the boot sequence (issue #11) —
/// no more infinite reboot-loop on broken credentials.
const WIFI_CONNECT_ATTEMPTS: u32 = 3;

/// Builds the station configuration for the given credentials. Empty PSK selects
/// an open network (`AuthMethod::None`); anything else is treated as
/// WPA2-Personal (WPA2-Enterprise/EAP is explicitly out of scope).
fn client_config(creds: &WifiCredentials) -> anyhow::Result<WifiConfiguration> {
    let auth_method = if creds.psk.is_empty() {
        AuthMethod::None
    } else {
        AuthMethod::WPA2Personal
    };
    Ok(WifiConfiguration::Client(ClientConfiguration {
        ssid: creds
            .ssid
            .as_str()
            .try_into()
            .map_err(|_| anyhow::anyhow!("SSID too long"))?,
        password: creds
            .psk
            .as_str()
            .try_into()
            .map_err(|_| anyhow::anyhow!("password too long"))?,
        auth_method,
        ..Default::default()
    }))
}

/// A single bounded connect attempt: (re)configure, ensure started, associate,
/// wait for an IP. The `BlockingWifi` connect/`wait_netif_up` calls each carry
/// the driver's built-in timeout, so this returns rather than hanging.
fn connect_once(
    wifi: &mut BlockingWifi<EspWifi<'static>>,
    creds: &WifiCredentials,
) -> anyhow::Result<()> {
    wifi.set_configuration(&client_config(creds)?)?;
    if !wifi.is_started().unwrap_or(false) {
        wifi.start()?;
    }
    wifi.connect()?;
    wifi.wait_netif_up()?;
    Ok(())
}

/// Tries to connect up to `attempts` times, returning `true` on success. Shows a
/// status splash between tries — "reconnecting" when there is cached data to
/// fall back on, otherwise "connecting". The specific disconnect reason isn't
/// surfaced by the blocking API (a wrong password and an unreachable AP both
/// present as a timeout), so a generic failure message is shown.
fn try_connect<D>(
    display: &mut BufferedDisplay<D>,
    wifi: &mut BlockingWifi<EspWifi<'static>>,
    creds: &WifiCredentials,
    lang: Language,
    attempts: u32,
    reconnecting: bool,
) -> bool
where
    D: DrawTarget<Color = Rgb565>,
{
    let heading = if reconnecting {
        Msg::WifiReconnecting
    } else {
        Msg::WifiConnecting
    };
    for attempt in 1..=attempts {
        let _ = draw_status(
            display,
            &[language::text(lang, heading), creds.ssid.as_str()],
            lang,
        );
        match connect_once(wifi, creds) {
            Ok(()) => return true,
            Err(e) => {
                log::warn!("WiFi connect attempt {attempt}/{attempts} failed: {e:?}");
                // Reset the driver state before the next association attempt.
                let _ = wifi.disconnect();
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
    let _ = draw_status(
        display,
        &[language::text(lang, Msg::WifiConnectFailed)],
        lang,
    );
    std::thread::sleep(Duration::from_secs(2));
    false
}

/// Blocking on-device provisioning: runs the setup UI, then connects with the
/// entered credentials, persisting them only on a successful connection. Loops
/// on a failed connection (e.g. a mistyped passphrase) so the user gets another
/// try without a reboot. Used at boot when there are no working saved
/// credentials.
fn provision_and_connect<D, SPI>(
    display: &mut BufferedDisplay<D>,
    touch: &mut Xpt2046<SPI>,
    calibration: &touch_calibration::Calibration,
    wifi: &mut BlockingWifi<EspWifi<'static>>,
    wifi_nvs: &esp_idf_svc::nvs::EspNvs<esp_idf_svc::nvs::NvsDefault>,
    lang: Language,
) -> anyhow::Result<()>
where
    D: DrawTarget<Color = Rgb565>,
    SPI: embedded_hal::spi::SpiDevice,
{
    loop {
        // At boot there is nothing to fall back on, so a "cancel" (None) just
        // re-opens setup — WiFi is required to make progress.
        let Some(creds) = wifi_setup::run_setup(display, touch, calibration, wifi, lang)? else {
            continue;
        };
        if try_connect(display, wifi, &creds, lang, WIFI_CONNECT_ATTEMPTS, false) {
            wifi_credentials::save(wifi_nvs, &creds);
            return Ok(());
        }
        // Connection failed with fresh credentials — loop back into setup.
    }
}

/// Seeds NVS from the Wi-Fi written at the bench (NVS `platform`, by `ergo
/// commission`) on first boot only, so a headless bench unit connects with no
/// one to tap through setup. A no-op once NVS holds credentials of its own.
fn seed_credentials_from_platform(
    wifi_nvs: &esp_idf_svc::nvs::EspNvs<esp_idf_svc::nvs::NvsDefault>,
    platform: &device_sdk::Platform,
) {
    if wifi_credentials::load(wifi_nvs).is_some() {
        return; // never override the on-device value
    }
    let Some((ssid, psk)) = platform.wifi() else {
        return;
    };
    let seed = WifiCredentials::new(&ssid, &psk);
    if seed.is_valid() {
        log::info!("Seeding WiFi credentials from the bench-provisioned ones");
        wifi_credentials::save(wifi_nvs, &seed);
    } else {
        log::warn!("bench-provisioned WiFi credentials are invalid; skipping the seed");
    }
}

/// Maps a Turkish prayer label (the stable key used across the timeline) to the
/// active language's prayer name for display.
fn localize_prayer(label: &str, lang: Language) -> &'static str {
    let tr = language::prayer_names(Language::Turkish);
    let idx = tr.iter().position(|n| *n == label).unwrap_or(0);
    language::prayer_names(lang)[idx]
}

/// Maps `LocalTime::weekday_name()` (Turkish) to the active language's weekday.
fn localize_weekday(tr_name: &str, lang: Language) -> &'static str {
    let tr = language::weekday_names(Language::Turkish);
    let idx = tr.iter().position(|n| *n == tr_name).unwrap_or(0);
    language::weekday_names(lang)[idx]
}

/// How the settings screen was left. Language / date-mode toggles are handled
/// in-place; the two system actions (WiFi setup, touch recalibration) need
/// hardware handles the caller owns (the `wifi` driver, the calibration NVS),
/// so they're returned for the main loop to run after the screen closes.
enum SettingsExit {
    Back,
    Brightness,
    Wifi,
    Recalibrate,
    About,
    Location,
}

/// Shows the settings screen and processes taps until the user leaves it.
/// Language / date-mode selections are applied immediately, persisted to NVS,
/// and re-rendered so the whole screen reflects the new choice; tapping a
/// system action returns the matching [`SettingsExit`] for the caller to run.
#[allow(clippy::too_many_arguments)]
fn run_settings_screen<D, SPI>(
    display: &mut BufferedDisplay<D>,
    touch: &mut Xpt2046<SPI>,
    calibration: &touch_calibration::Calibration,
    settings_nvs: &esp_idf_svc::nvs::EspNvs<esp_idf_svc::nvs::NvsDefault>,
    settings: &mut settings::Settings,
    backlight: &mut backlight::Backlight<'_>,
    cloud: &cloud::CloudHandle,
) -> anyhow::Result<SettingsExit>
where
    D: DrawTarget<Color = Rgb565>,
    SPI: embedded_hal::spi::SpiDevice,
{
    settings_screen::draw(display, settings)?;
    // Wait for the finger that opened the screen to lift before polling, so the
    // same press can't immediately trigger a control underneath the gear.
    while matches!(touch.is_touched(), Ok(true)) {
        if let Err(e) = backlight.poll() {
            log::warn!("Backlight poll failed in settings: {e:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    let mut press_handled = false;
    loop {
        if let Err(e) = backlight.poll() {
            log::warn!("Backlight poll failed in settings: {e:?}");
        }
        match touch.sample_position() {
            Ok(Some((x_raw, y_raw))) => {
                if !press_handled {
                    press_handled = true;
                    let (x, y) = calibration.to_screen(x_raw, y_raw);
                    match settings_screen::hit_test(x, y) {
                        Some(settings_screen::Hit::Back) => return Ok(SettingsExit::Back),
                        Some(settings_screen::Hit::Brightness) => {
                            return Ok(SettingsExit::Brightness)
                        }
                        Some(settings_screen::Hit::Wifi) => return Ok(SettingsExit::Wifi),
                        Some(settings_screen::Hit::Recalibrate) => {
                            return Ok(SettingsExit::Recalibrate)
                        }
                        Some(settings_screen::Hit::About) => return Ok(SettingsExit::About),
                        Some(settings_screen::Hit::Location) => return Ok(SettingsExit::Location),
                        Some(settings_screen::Hit::Language(l)) => {
                            if settings.language != l {
                                settings.language = l;
                                settings::save_language(settings_nvs, l);
                                settings::mark_dirty(
                                    settings_nvs,
                                    LocalDirty {
                                        language: true,
                                        ..Default::default()
                                    },
                                );
                                cloud.notify_local_config_changed();
                            }
                            settings_screen::draw(display, settings)?;
                        }
                        Some(settings_screen::Hit::DateMode(m)) => {
                            if settings.date_mode != m {
                                settings.date_mode = m;
                                settings::save_date_mode(settings_nvs, m);
                                settings::mark_dirty(
                                    settings_nvs,
                                    LocalDirty {
                                        date_mode: true,
                                        ..Default::default()
                                    },
                                );
                                cloud.notify_local_config_changed();
                            }
                            settings_screen::draw(display, settings)?;
                        }
                        None => {}
                    }
                }
            }
            Ok(None) => press_handled = false,
            Err(e) => log::warn!("Touch read failed in settings: {e:?}"),
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn draw_status<D>(
    display: &mut BufferedDisplay<D>,
    lines: &[&str],
    lang: Language,
) -> anyhow::Result<()>
where
    D: DrawTarget<Color = Rgb565>,
{
    display.render_screen(col_bg(), |fb| {
        let mut y = 150 - (lines.len() as i32 - 1) * 12;
        for line in lines {
            text::draw_line(
                fb,
                line,
                Point::new(240, y),
                text::HAlign::Center,
                col_text(),
                lang,
                text::Size::Medium,
            )?;
            y += 26;
        }
        Ok(())
    })
}

pub(crate) const CARD_MARGIN: i32 = 4;
pub(crate) const CARD_GAP: i32 = 8;
pub(crate) const CARD_W: u32 = 88;
pub(crate) const CARD_H: u32 = 95;
pub(crate) const CARD_Y: i32 = 210;

/// Visual state of a footer vakit box.
#[derive(Clone, Copy, PartialEq)]
enum CardState {
    /// Not the current or next prayer — Ash Gray border/label, Ice White time.
    Inactive,
    /// The upcoming prayer — 2px Mustard outline, Mustard label + time.
    Next,
    /// The vakit we're currently in — 2px outline + text tinted to the progress
    /// bar's active zone color (Fazilet green / Cevaz orange / Kerahet red).
    Current(Rgb565),
}

/// Resolves a box's [`CardState`] from the current next/current labels and the
/// active zone color. `Next` takes precedence if a label somehow matches both.
fn card_state_for(
    name: &str,
    next_label: Option<&str>,
    current_label: Option<&str>,
    current_color: Option<Rgb565>,
) -> CardState {
    if next_label == Some(name) {
        CardState::Next
    } else if current_label == Some(name) {
        // No zone color (e.g. before the day's first entry) → stays inactive.
        current_color.map_or(CardState::Inactive, CardState::Current)
    } else {
        CardState::Inactive
    }
}

fn format_countdown(remaining_secs: i64) -> String {
    let total = remaining_secs.max(0);
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

fn format_header_str(
    local: &LocalTime,
    today: Option<&DayTimes>,
    date_mode: DateMode,
    city: &str,
    lang: Language,
) -> String {
    let date_part = match (date_mode, today) {
        (DateMode::Hijri, Some(t)) => format!("{} (H)", t.hijri_date),
        _ => format!("{:02}.{:02}.{}", local.day, local.month, local.year),
    };
    let weekday = localize_weekday(local.weekday_name(), lang);
    format!(
        "{city}   {date_part}   {weekday}   {:02}:{:02}",
        local.hour, local.minute
    )
}

fn format_next_line(next_label: &str, lang: Language) -> String {
    format!(
        "{} {}",
        language::text(lang, Msg::NextPrayer),
        localize_prayer(next_label, lang)
    )
}

pub(crate) fn draw_header_bar<D>(
    display: &mut D,
    header_str: &str,
    lang: Language,
) -> anyhow::Result<()>
where
    D: DrawTarget<Color = Rgb565>,
{
    text::draw_line(
        display,
        header_str,
        Point::new(10, 20),
        text::HAlign::Left,
        col_dim(),
        lang,
        text::Size::Small,
    )?;
    settings_screen::draw_gear_icon(display)
}

fn draw_next_label<D>(display: &mut D, next_line: &str, lang: Language) -> anyhow::Result<()>
where
    D: DrawTarget<Color = Rgb565>,
{
    text::draw_line(
        display,
        next_line,
        Point::new(240, 58),
        text::HAlign::Center,
        col_accent(),
        lang,
        text::Size::Medium,
    )
}

/// Full-screen strip-buffered repaint of the entire dashboard (header,
/// separator, next-prayer label, countdown, progress bar, and all 5 vakit
/// cards) in one top-to-bottom pass.
#[allow(clippy::too_many_arguments)]
fn draw_full_dashboard<D>(
    display: &mut BufferedDisplay<D>,
    local: &LocalTime,
    today: Option<&DayTimes>,
    date_mode: DateMode,
    next_label: &str,
    next_today_label: Option<&str>,
    current_today_label: Option<&str>,
    current_color: Option<Rgb565>,
    city: &str,
    lang: Language,
    remaining_secs: i64,
    progress: Option<f32>,
) -> anyhow::Result<()>
where
    D: DrawTarget<Color = Rgb565>,
{
    let header_str = format_header_str(local, today, date_mode, city, lang);
    let next_line = format_next_line(next_label, lang);
    let countdown = format_countdown(remaining_secs);
    let clock_box_w = segdisplay::measure_big_time(&countdown, CD_DIGIT_W, CD_THICK, CD_GAP);
    let start_x = 240 - (clock_box_w as i32) / 2;

    display.render_screen(col_bg(), |fb| {
        let bb = fb.bounding_box();
        if framebuf::band_overlaps_y(bb, 0, 30) {
            draw_header_bar(fb, &header_str, lang)?;
        }
        if framebuf::band_overlaps_y(bb, 32, 1) {
            Rectangle::new(Point::new(0, 32), Size::new(480, 1))
                .into_styled(PrimitiveStyle::with_fill(col_dim()))
                .draw(fb)
                .map_err(|_| anyhow::anyhow!("draw error"))?;
        }
        if framebuf::band_overlaps_y(bb, 40, 24) {
            draw_next_label(fb, &next_line, lang)?;
        }
        if framebuf::band_overlaps_y(bb, CD_DIGITS_Y, CD_DIGIT_H) {
            segdisplay::draw_big_time(
                fb,
                Point::new(start_x, CD_DIGITS_Y),
                CD_DIGIT_W,
                CD_DIGIT_H,
                CD_THICK,
                CD_GAP,
                &countdown,
                col_text(),
            )
            .map_err(|_| anyhow::anyhow!("draw error"))?;
        }
        if framebuf::band_overlaps_y(bb, BAR_Y, BAR_H) {
            draw_progress_bar(fb, progress)?;
        }
        if let Some(today) = today {
            if framebuf::band_overlaps_y(bb, CARD_Y, CARD_H) {
                for i in 0..5 {
                    let name = today.prayers()[i].0;
                    let state =
                        card_state_for(name, next_today_label, current_today_label, current_color);
                    draw_card_contents(fb, today, i, state, lang)?;
                }
            }
        }
        Ok(())
    })
}

/// Redraws only the cards whose [`CardState`] changed since the last frame —
/// the previous next/current boxes reverting to inactive, the new ones taking
/// their highlight, and the current box re-tinting when the countdown crosses a
/// progress-bar zone boundary (green → orange → red).
#[allow(clippy::too_many_arguments)]
fn update_cards<D>(
    display: &mut BufferedDisplay<D>,
    today: Option<&DayTimes>,
    old_next: Option<&str>,
    old_current: Option<&str>,
    old_color: Option<Rgb565>,
    new_next: Option<&str>,
    new_current: Option<&str>,
    new_color: Option<Rgb565>,
    lang: Language,
) -> anyhow::Result<()>
where
    D: DrawTarget<Color = Rgb565>,
{
    let Some(today) = today else {
        return Ok(());
    };
    for (i, (name, _)) in today.prayers().iter().enumerate() {
        let old_state = card_state_for(name, old_next, old_current, old_color);
        let new_state = card_state_for(name, new_next, new_current, new_color);
        if old_state != new_state {
            let x = CARD_MARGIN + i as i32 * (CARD_W as i32 + CARD_GAP);
            display.render_region(
                Rectangle::new(Point::new(x, CARD_Y), Size::new(CARD_W, CARD_H)),
                col_bg(),
                |fb| draw_card_contents(fb, today, i, new_state, lang),
            )?;
        }
    }
    Ok(())
}

fn draw_card_contents<D>(
    display: &mut D,
    today: &DayTimes,
    index: usize,
    state: CardState,
    lang: Language,
) -> anyhow::Result<()>
where
    D: DrawTarget<Color = Rgb565>,
{
    let (_, hhmm) = today.prayers()[index];
    // Prayer names are localized for display; the highlight identity still
    // keys off the stable label from `prayers()`.
    let name = language::prayer_names(lang)[index];
    let x = CARD_MARGIN + index as i32 * (CARD_W as i32 + CARD_GAP);

    // Next/current boxes get a 2px outline; inactive a 1px one. None fill the
    // interior (no solid background — avoids screen glare). Text color matches
    // the border: Mustard for next, the zone color for current, and Ash Gray /
    // Ice White (label / time) for inactive.
    let (border_color, stroke_width, name_color, time_color) = match state {
        CardState::Inactive => (col_dim(), 1, col_dim(), col_text()),
        CardState::Next => (col_accent(), 2, col_accent(), col_accent()),
        CardState::Current(c) => (c, 2, c, c),
    };
    let border_style = PrimitiveStyleBuilder::new()
        .stroke_color(border_color)
        .stroke_width(stroke_width)
        .stroke_alignment(StrokeAlignment::Inside)
        .build();
    Rectangle::new(Point::new(x, CARD_Y), Size::new(CARD_W, CARD_H))
        .into_styled(border_style)
        .draw(display)
        .map_err(|_| anyhow::anyhow!("draw error"))?;

    let time_style = MonoTextStyle::new(&FONT_9X18_BOLD, time_color);

    text::draw_line(
        display,
        name,
        Point::new(x + CARD_W as i32 / 2, CARD_Y + 22),
        text::HAlign::Center,
        name_color,
        lang,
        text::Size::CardName,
    )?;

    Text::with_alignment(
        hhmm,
        Point::new(x + CARD_W as i32 / 2, CARD_Y + 60),
        time_style,
        Alignment::Center,
    )
    .draw(display)
    .map_err(|_| anyhow::anyhow!("draw error"))?;

    Ok(())
}

/// Draws the minute-cadence dynamic regions: the header line (city/date/
/// weekday/wall clock) and the "next vakit" label, each composited through the
/// shared strip framebuffer.
#[allow(clippy::too_many_arguments)]
fn draw_header<D>(
    display: &mut BufferedDisplay<D>,
    local: &LocalTime,
    today: Option<&DayTimes>,
    date_mode: DateMode,
    next_label: &str,
    city: &str,
    lang: Language,
) -> anyhow::Result<()>
where
    D: DrawTarget<Color = Rgb565>,
{
    let header_str = format_header_str(local, today, date_mode, city, lang);
    display.render_region(
        Rectangle::new(Point::new(0, 0), Size::new(480, 30)),
        col_bg(),
        |fb| draw_header_bar(fb, &header_str, lang),
    )?;

    let next_line = format_next_line(next_label, lang);
    display.render_region(
        Rectangle::new(Point::new(0, 40), Size::new(480, 24)),
        col_bg(),
        |fb| draw_next_label(fb, &next_line, lang),
    )?;

    Ok(())
}

/// Draws the per-second dynamic regions: the big seven-segment countdown
/// ("HH:MM:SS") and the progress bar, both composited through the shared strip
/// framebuffer.
fn draw_countdown<D>(
    display: &mut BufferedDisplay<D>,
    remaining_secs: i64,
    progress: Option<f32>,
) -> anyhow::Result<()>
where
    D: DrawTarget<Color = Rgb565>,
{
    let countdown = format_countdown(remaining_secs);
    let clock_box_w = segdisplay::measure_big_time(&countdown, CD_DIGIT_W, CD_THICK, CD_GAP);
    let start_x = 240 - (clock_box_w as i32) / 2;

    display.render_region(
        Rectangle::new(
            Point::new(start_x, CD_DIGITS_Y),
            Size::new(clock_box_w, CD_DIGIT_H),
        ),
        col_bg(),
        |fb| {
            segdisplay::draw_big_time(
                fb,
                Point::new(start_x, CD_DIGITS_Y),
                CD_DIGIT_W,
                CD_DIGIT_H,
                CD_THICK,
                CD_GAP,
                &countdown,
                col_text(),
            )
            .map_err(|_| anyhow::anyhow!("draw error"))?;
            Ok(())
        },
    )?;

    display.render_region(
        Rectangle::new(Point::new(BAR_X, BAR_Y), Size::new(BAR_W, BAR_H)),
        col_bg(),
        |fb| draw_progress_bar(fb, progress),
    )?;

    Ok(())
}

fn draw_progress_bar<D>(display: &mut D, progress: Option<f32>) -> anyhow::Result<()>
where
    D: DrawTarget<Color = Rgb565>,
{
    // Progress bar (Fıkh-driven remaining time). Three static, equal-width color
    // zones from left to right — Fazilet (green), Cevaz (orange), Kerahet (red).
    // As the interval elapses the bar erases from the left: consumed pixels
    // revert to the faint track color, so only the *remaining* time stays colored.
    let zone_w = BAR_W / 3;
    // The last zone absorbs the rounding remainder so the zones span the full bar.
    let zones = [
        (BAR_X, zone_w, col_zone_fazilet()),
        (BAR_X + zone_w as i32, zone_w, col_zone_cevaz()),
        (
            BAR_X + 2 * zone_w as i32,
            BAR_W - 2 * zone_w,
            col_zone_kerahet(),
        ),
    ];
    let consumed = progress
        .map(|p| (p.clamp(0.0, 1.0) * BAR_W as f32) as u32)
        .unwrap_or(0);
    if consumed > 0 {
        Rectangle::new(Point::new(BAR_X, BAR_Y), Size::new(consumed, BAR_H))
            .into_styled(PrimitiveStyle::with_fill(col_track()))
            .draw(display)
            .map_err(|_| anyhow::anyhow!("draw error"))?;
    }
    let fill_start = BAR_X + consumed as i32;
    for (zx, zw, color) in zones {
        let zone_end = zx + zw as i32;
        let vis_start = zx.max(fill_start);
        if vis_start < zone_end {
            Rectangle::new(
                Point::new(vis_start, BAR_Y),
                Size::new((zone_end - vis_start) as u32, BAR_H),
            )
            .into_styled(PrimitiveStyle::with_fill(color))
            .draw(display)
            .map_err(|_| anyhow::anyhow!("draw error"))?;
        }
    }
    Ok(())
}
