//! Touch-driven Display Brightness settings screen (issue #56).
//!
//! Lets the user switch between automatic sunrise/sunset dimming (`Auto`) and
//! a fixed brightness level (`Manual`), and adjust the perceived brightness
//! percentages (`10..=100%`, 5% steps) with live hardware backlight preview.
//! Changes are persisted immediately to NVS on each tap for crash safety; if
//! the final configuration differs from the initial state on exit, `local_dirty`
//! is marked and a single cloud shadow sync is triggered so rapid `-`/`+` taps
//! never exhaust the MQTT publish budget or leave a stale dirty bit when a
//! change is reverted before leaving.

use std::thread::sleep;
use std::time::Duration;

use embedded_graphics::{
    prelude::*,
    primitives::{PrimitiveStyleBuilder, Rectangle},
};
use embedded_hal::spi::SpiDevice;
use esp_idf_svc::nvs::{EspNvs, NvsDefault};

use namaz_vakti_logic::backlight::{
    BacklightConfig, BRIGHTNESS_STEP_PERCENT, MAX_BRIGHTNESS_PERCENT, MIN_BRIGHTNESS_PERCENT,
};
use namaz_vakti_logic::cloud::LocalDirty;
use namaz_vakti_logic::language::{self, Language, Msg};

use crate::backlight::{Backlight, FADE_PREVIEW_MS};
use crate::cloud::CloudHandle;
use crate::framebuf::{self, BufferedDisplay};
use crate::settings;
use crate::text::{self, HAlign};
use crate::touch::Xpt2046;
use crate::touch_calibration::Calibration;
use crate::{keyboard, settings_screen, Rgb565};

// --- Mode toggle row ---
const MARGIN_X: i32 = 12;
const MODE_ROW_Y: i32 = 64;
const MODE_BOX_W: u32 = 224;
const MODE_BOX_H: u32 = 38;
const MODE_GAP: i32 = 8;

// --- Level stepper rows ---
const ROW_W: u32 = 456;
const ROW_H: u32 = 46;
const AUTO_FIRST_ROW_Y: i32 = 126;
const AUTO_ROW_PITCH: i32 = 58;
const MANUAL_ROW_Y: i32 = 156;

const BTN_W: u32 = 48;
const BTN_H: u32 = 36;
const BTN_PAD_Y: i32 = 5;
const MINUS_X: i32 = 256;
const VALUE_CX: i32 = 356;
const PLUS_X: i32 = 408;

#[derive(Clone, Copy, PartialEq, Eq)]
enum LevelField {
    Day,
    Evening,
    Night,
    Manual,
}

impl LevelField {
    fn get(self, cfg: BacklightConfig) -> u8 {
        match self {
            LevelField::Day => cfg.day,
            LevelField::Evening => cfg.evening,
            LevelField::Night => cfg.night,
            LevelField::Manual => cfg.manual,
        }
    }

    fn set(self, cfg: &mut BacklightConfig, value: u8) {
        match self {
            LevelField::Day => cfg.day = value,
            LevelField::Evening => cfg.evening = value,
            LevelField::Night => cfg.night = value,
            LevelField::Manual => cfg.manual = value,
        }
    }

    fn label(self) -> Msg {
        match self {
            LevelField::Day => Msg::BrightnessDay,
            LevelField::Evening => Msg::BrightnessEvening,
            LevelField::Night => Msg::BrightnessNight,
            LevelField::Manual => Msg::BrightnessLevel,
        }
    }
}

enum Hit {
    Back,
    ModeAuto,
    ModeManual,
    Step(LevelField, i8),
    Preview(LevelField),
}

/// Runs the Brightness settings screen until the user taps the back arrow.
///
/// While this screen is open, the hardware backlight previews the level being
/// edited (`FADE_PREVIEW_MS`) rather than holding the Settings wake-up level.
#[allow(clippy::too_many_arguments)]
pub fn run<D, SPI>(
    display: &mut BufferedDisplay<D>,
    touch: &mut Xpt2046<SPI>,
    calibration: &Calibration,
    settings_nvs: &EspNvs<NvsDefault>,
    config: &mut BacklightConfig,
    lang: Language,
    backlight: &mut Backlight<'_>,
    cloud: &CloudHandle,
) -> anyhow::Result<()>
where
    D: DrawTarget<Color = Rgb565>,
    SPI: SpiDevice,
{
    let initial = *config;
    let mut preview = if config.auto_dim {
        LevelField::Day
    } else {
        LevelField::Manual
    };

    apply_preview(backlight, preview.get(*config));
    draw(display, *config, preview, lang)?;
    keyboard::wait_for_release(touch);

    let mut press_handled = false;
    loop {
        if let Err(e) = backlight.poll() {
            log::warn!("Backlight poll failed in Brightness: {e:?}");
        }
        match touch.sample_position() {
            Ok(Some((xr, yr))) => {
                if !press_handled {
                    press_handled = true;
                    let (x, y) = calibration.to_screen(xr, yr);
                    if let Some(hit) = hit_test(x, y, config.auto_dim) {
                        match hit {
                            Hit::Back => {
                                if *config != initial {
                                    settings::mark_dirty(
                                        settings_nvs,
                                        LocalDirty {
                                            backlight: true,
                                            ..Default::default()
                                        },
                                    );
                                    cloud.notify_local_config_changed();
                                }
                                return Ok(());
                            }
                            Hit::ModeAuto => {
                                if !config.auto_dim {
                                    config.auto_dim = true;
                                    preview = LevelField::Day;
                                    persist_local(settings_nvs, *config);
                                    apply_preview(backlight, preview.get(*config));
                                    draw(display, *config, preview, lang)?;
                                }
                            }
                            Hit::ModeManual => {
                                if config.auto_dim {
                                    config.auto_dim = false;
                                    preview = LevelField::Manual;
                                    persist_local(settings_nvs, *config);
                                    apply_preview(backlight, preview.get(*config));
                                    draw(display, *config, preview, lang)?;
                                }
                            }
                            Hit::Step(field, delta) => {
                                let cur = field.get(*config);
                                let next = BacklightConfig::step_percent(cur, delta);
                                preview = field;
                                if next != cur {
                                    field.set(config, next);
                                    persist_local(settings_nvs, *config);
                                }
                                apply_preview(backlight, field.get(*config));
                                draw(display, *config, preview, lang)?;
                            }
                            Hit::Preview(field) => {
                                preview = field;
                                apply_preview(backlight, field.get(*config));
                                draw(display, *config, preview, lang)?;
                            }
                        }
                    }
                }
            }
            Ok(None) => press_handled = false,
            Err(e) => log::warn!("Touch read failed in Brightness: {e:?}"),
        }
        sleep(Duration::from_millis(40));
    }
}

fn persist_local(settings_nvs: &EspNvs<NvsDefault>, config: BacklightConfig) {
    settings::save_backlight(settings_nvs, config);
}

fn apply_preview(backlight: &mut Backlight<'_>, percent: u8) {
    if let Err(e) = backlight.set_percent(percent, FADE_PREVIEW_MS) {
        log::warn!("Backlight preview update failed: {e:?}");
    }
}

fn in_rect(x: i32, y: i32, x0: i32, y0: i32, w: u32, h: u32) -> bool {
    x >= x0 && x < x0 + w as i32 && y >= y0 && y < y0 + h as i32
}

fn hit_test(x: i32, y: i32, auto_dim: bool) -> Option<Hit> {
    if settings_screen::point_in_icon(x, y) {
        return Some(Hit::Back);
    }
    if in_rect(x, y, MARGIN_X, MODE_ROW_Y, MODE_BOX_W, MODE_BOX_H) {
        return Some(Hit::ModeAuto);
    }
    if in_rect(
        x,
        y,
        MARGIN_X + MODE_BOX_W as i32 + MODE_GAP,
        MODE_ROW_Y,
        MODE_BOX_W,
        MODE_BOX_H,
    ) {
        return Some(Hit::ModeManual);
    }

    let step = BRIGHTNESS_STEP_PERCENT as i8;
    if auto_dim {
        let rows = [
            (LevelField::Day, AUTO_FIRST_ROW_Y),
            (LevelField::Evening, AUTO_FIRST_ROW_Y + AUTO_ROW_PITCH),
            (LevelField::Night, AUTO_FIRST_ROW_Y + 2 * AUTO_ROW_PITCH),
        ];
        for (field, row_y) in rows {
            if let Some(hit) = hit_test_row(x, y, row_y, field, step) {
                return Some(hit);
            }
        }
    } else if let Some(hit) = hit_test_row(x, y, MANUAL_ROW_Y, LevelField::Manual, step) {
        return Some(hit);
    }

    None
}

fn hit_test_row(x: i32, y: i32, row_y: i32, field: LevelField, step: i8) -> Option<Hit> {
    if !in_rect(x, y, MARGIN_X, row_y, ROW_W, ROW_H) {
        return None;
    }
    if in_rect(x, y, MINUS_X, row_y + BTN_PAD_Y, BTN_W, BTN_H) {
        return Some(Hit::Step(field, -step));
    }
    if in_rect(x, y, PLUS_X, row_y + BTN_PAD_Y, BTN_W, BTN_H) {
        return Some(Hit::Step(field, step));
    }
    Some(Hit::Preview(field))
}

fn draw<D>(
    display: &mut BufferedDisplay<D>,
    config: BacklightConfig,
    preview: LevelField,
    lang: Language,
) -> anyhow::Result<()>
where
    D: DrawTarget<Color = Rgb565>,
{
    display.render_screen(crate::col_bg(), |fb| {
        settings_screen::draw_back_icon(fb)?;

        text::draw_line(
            fb,
            language::text(lang, Msg::BrightnessTitle),
            Point::new(240, 24),
            HAlign::Center,
            crate::col_text(),
            lang,
            text::Size::Medium,
        )?;

        text::draw_line(
            fb,
            language::text(lang, Msg::BrightnessModeHeading),
            Point::new(MARGIN_X, MODE_ROW_Y - 10),
            HAlign::Left,
            crate::col_dim(),
            lang,
            text::Size::Small,
        )?;

        draw_mode_option(
            fb,
            MARGIN_X,
            language::text(lang, Msg::BrightnessAuto),
            lang,
            config.auto_dim,
        )?;
        draw_mode_option(
            fb,
            MARGIN_X + MODE_BOX_W as i32 + MODE_GAP,
            language::text(lang, Msg::BrightnessManual),
            lang,
            !config.auto_dim,
        )?;

        if config.auto_dim {
            draw_level_row(
                fb,
                AUTO_FIRST_ROW_Y,
                LevelField::Day,
                config.day,
                preview == LevelField::Day,
                lang,
            )?;
            draw_level_row(
                fb,
                AUTO_FIRST_ROW_Y + AUTO_ROW_PITCH,
                LevelField::Evening,
                config.evening,
                preview == LevelField::Evening,
                lang,
            )?;
            draw_level_row(
                fb,
                AUTO_FIRST_ROW_Y + 2 * AUTO_ROW_PITCH,
                LevelField::Night,
                config.night,
                preview == LevelField::Night,
                lang,
            )?;
        } else {
            draw_level_row(
                fb,
                MANUAL_ROW_Y,
                LevelField::Manual,
                config.manual,
                true,
                lang,
            )?;
        }

        Ok(())
    })
}

fn draw_mode_option<D>(
    display: &mut D,
    x: i32,
    label: &str,
    lang: Language,
    selected: bool,
) -> anyhow::Result<()>
where
    D: DrawTarget<Color = Rgb565>,
{
    if !framebuf::band_overlaps_y(display.bounding_box(), MODE_ROW_Y, MODE_BOX_H) {
        return Ok(());
    }
    let style = PrimitiveStyleBuilder::new()
        .stroke_color(if selected {
            crate::col_accent()
        } else {
            crate::col_dim()
        })
        .stroke_width(1)
        .fill_color(if selected {
            crate::col_accent()
        } else {
            crate::col_card_bg()
        })
        .build();
    Rectangle::new(Point::new(x, MODE_ROW_Y), Size::new(MODE_BOX_W, MODE_BOX_H))
        .into_styled(style)
        .draw(display)
        .map_err(|_| anyhow::anyhow!("draw error"))?;

    let color = if selected {
        crate::col_accent_dark()
    } else {
        crate::col_text()
    };
    text::draw_line(
        display,
        label,
        Point::new(x + MODE_BOX_W as i32 / 2, MODE_ROW_Y + 24),
        HAlign::Center,
        color,
        lang,
        text::Size::Small,
    )?;
    Ok(())
}

fn draw_level_row<D>(
    display: &mut D,
    y: i32,
    field: LevelField,
    value: u8,
    is_preview: bool,
    lang: Language,
) -> anyhow::Result<()>
where
    D: DrawTarget<Color = Rgb565>,
{
    if !framebuf::band_overlaps_y(display.bounding_box(), y, ROW_H) {
        return Ok(());
    }
    let card_style = PrimitiveStyleBuilder::new()
        .stroke_color(if is_preview {
            crate::col_accent()
        } else {
            crate::col_dim()
        })
        .stroke_width(1)
        .fill_color(crate::col_card_bg())
        .build();
    Rectangle::new(Point::new(MARGIN_X, y), Size::new(ROW_W, ROW_H))
        .into_styled(card_style)
        .draw(display)
        .map_err(|_| anyhow::anyhow!("draw error"))?;

    text::draw_line(
        display,
        language::text(lang, field.label()),
        Point::new(MARGIN_X + 14, y + 28),
        HAlign::Left,
        crate::col_text(),
        lang,
        text::Size::Small,
    )?;

    draw_step_button(
        display,
        MINUS_X,
        y + BTN_PAD_Y,
        "-",
        value > MIN_BRIGHTNESS_PERCENT,
    )?;

    let val_str = format!("{value}%");
    text::draw_line(
        display,
        &val_str,
        Point::new(VALUE_CX, y + 29),
        HAlign::Center,
        if is_preview {
            crate::col_accent()
        } else {
            crate::col_text()
        },
        Language::English,
        text::Size::Medium,
    )?;

    draw_step_button(
        display,
        PLUS_X,
        y + BTN_PAD_Y,
        "+",
        value < MAX_BRIGHTNESS_PERCENT,
    )?;

    Ok(())
}

fn draw_step_button<D>(
    display: &mut D,
    x: i32,
    y: i32,
    glyph: &str,
    enabled: bool,
) -> anyhow::Result<()>
where
    D: DrawTarget<Color = Rgb565>,
{
    let border_col = if enabled {
        crate::col_accent()
    } else {
        crate::col_dim()
    };
    let style = PrimitiveStyleBuilder::new()
        .stroke_color(border_col)
        .stroke_width(1)
        .fill_color(crate::col_bg())
        .build();
    Rectangle::new(Point::new(x, y), Size::new(BTN_W, BTN_H))
        .into_styled(style)
        .draw(display)
        .map_err(|_| anyhow::anyhow!("draw error"))?;

    text::draw_line(
        display,
        glyph,
        Point::new(x + BTN_W as i32 / 2, y + 24),
        HAlign::Center,
        border_col,
        Language::English,
        text::Size::Medium,
    )?;
    Ok(())
}
