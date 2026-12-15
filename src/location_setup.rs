//! On-device location selection UI: a keyboard-first, cloud-filtered
//! country → city → district picker backed by AWS IoT lazy read-through cache.
//!
//! Each level opens the on-screen keyboard first so the user enters a query,
//! sends a Basic Ingest request (`$aws/rules/vaktus_location/<thing>`) with a
//! monotonically increasing `req: u32`, waits up to 10 s for the matching
//! `cmd/<thing>/location` reply (at most 7 items), and renders the bounded
//! picker. No full lists or external HTTPS requests ever touch the ESP32.

use std::thread::sleep;
use std::time::{Duration, Instant};

use embedded_graphics::{
    prelude::*,
    primitives::{PrimitiveStyleBuilder, Rectangle},
};
use embedded_hal::spi::SpiDevice;

use namaz_vakti_logic::language::{self, Language, Msg};

use crate::cloud::CloudHandle;
use crate::framebuf::{self, BufferedDisplay};
use crate::keyboard;
use crate::location::{LocationItem, LocationLevel, SelectedLocation};
use crate::text::{self, HAlign};
use crate::touch::Xpt2046;
use crate::touch_calibration::Calibration;
use crate::{settings_screen, Rgb565};

/// A search query rarely needs to be long — a few characters narrow any list.
const MAX_QUERY_LEN: usize = 24;
/// Maximum wait for a cloud location search response before showing an error.
const SEARCH_TIMEOUT: Duration = Duration::from_secs(10);

// --- Results picker geometry (shared by draw + hit-test) ---
const ROW_X: i32 = 8;
const ROW_W: u32 = 464;
const ROW_H: u32 = 34;
const ROW_GAP: i32 = 3;
const LIST_TOP: i32 = 40;

fn row_y(index: usize) -> i32 {
    LIST_TOP + index as i32 * (ROW_H as i32 + ROW_GAP)
}

/// Runs the full country → city → district selection. Returns the confirmed
/// selection, or `None` if the user backed out of the country level (the caller
/// keeps the existing location untouched).
///
/// Implemented as an explicit level state machine rather than recursion so that
/// "go back a level" (repeatable without limit) can never grow the task stack.
pub fn run_setup<D, SPI>(
    display: &mut BufferedDisplay<D>,
    touch: &mut Xpt2046<SPI>,
    calibration: &Calibration,
    lang: Language,
    cloud: &mut CloudHandle,
) -> anyhow::Result<Option<SelectedLocation>>
where
    D: DrawTarget<Color = Rgb565>,
    SPI: SpiDevice,
{
    let mut country: Option<LocationItem> = None;
    let mut city: Option<LocationItem> = None;

    loop {
        if country.is_none() {
            match run_level(
                display,
                touch,
                calibration,
                lang,
                Msg::LocationSearchCountry,
                None,
                LocationLevel::Countries,
                "",
                cloud,
            )? {
                Some(c) => country = Some(c),
                None => return Ok(None),
            }
        } else if city.is_none() {
            let c = country.as_ref().unwrap();
            let crumb = c.display_name().to_string();
            match run_level(
                display,
                touch,
                calibration,
                lang,
                Msg::LocationSearchCity,
                Some(&crumb),
                LocationLevel::Cities,
                c.id(),
                cloud,
            )? {
                Some(s) => city = Some(s),
                None => country = None,
            }
        } else {
            let c = country.as_ref().unwrap();
            let s = city.as_ref().unwrap();
            let crumb = format!("{} / {}", c.display_name(), s.display_name());
            match run_level(
                display,
                touch,
                calibration,
                lang,
                Msg::LocationSearchDistrict,
                Some(&crumb),
                LocationLevel::Districts,
                s.id(),
                cloud,
            )? {
                Some(district) => {
                    return Ok(Some(SelectedLocation {
                        country_id: c.id().to_string(),
                        country_name: c.display_name().to_string(),
                        city_id: s.id().to_string(),
                        city_name: s.display_name().to_string(),
                        district_id: district.id().to_string(),
                        district_name: district.display_name().to_string(),
                    }));
                }
                None => city = None,
            }
        }
    }
}

/// The outcome of one level's picker step.
enum LevelResult {
    Picked(LocationItem),
    Back,
}

/// Runs one level: keyboard entry → cloud search request (with loading screen
/// and 10 s timeout) → bounded picker (max 7 results).
#[allow(clippy::too_many_arguments)]
fn run_level<D, SPI>(
    display: &mut BufferedDisplay<D>,
    touch: &mut Xpt2046<SPI>,
    calibration: &Calibration,
    lang: Language,
    title: Msg,
    crumb: Option<&str>,
    level: LocationLevel,
    parent: &str,
    cloud: &mut CloudHandle,
) -> anyhow::Result<Option<LocationItem>>
where
    D: DrawTarget<Color = Rgb565>,
    SPI: SpiDevice,
{
    loop {
        let query = match keyboard::run_text_entry(
            display,
            touch,
            calibration,
            lang,
            title,
            crumb,
            MAX_QUERY_LEN,
        )? {
            Some(q) => q,
            None => return Ok(None),
        };

        crate::draw_status(display, &[language::text(lang, Msg::LocationLoading)], lang)?;
        let req = cloud.start_location_search(level, parent.to_string(), query);
        let resp = wait_for_search(touch, calibration, cloud, req);

        let resp = match resp {
            SearchWait::Cancelled => continue,
            SearchWait::Response(r) if r.error.is_none() => r,
            SearchWait::Response(r) => {
                log::warn!("Cloud location search returned error: {:?}", r.error);
                crate::draw_status(display, &[language::text(lang, Msg::LocationError)], lang)?;
                sleep(Duration::from_millis(2000));
                continue;
            }
            SearchWait::Timeout => {
                log::warn!("Cloud location search timed out (req={req})");
                crate::draw_status(display, &[language::text(lang, Msg::LocationError)], lang)?;
                sleep(Duration::from_millis(2000));
                continue;
            }
        };

        match run_picker(
            display,
            touch,
            calibration,
            lang,
            &resp.items,
            resp.truncated,
        )? {
            LevelResult::Picked(item) => return Ok(Some(item)),
            LevelResult::Back => continue,
        }
    }
}

enum SearchWait {
    Response(crate::location::LocationSearchResponse),
    Timeout,
    Cancelled,
}

/// Waits up to [`SEARCH_TIMEOUT`] for the matching `req` response while letting
/// the user tap the top-right back area to cancel early if offline.
fn wait_for_search<SPI: SpiDevice>(
    touch: &mut Xpt2046<SPI>,
    calibration: &Calibration,
    cloud: &mut CloudHandle,
    req: u32,
) -> SearchWait {
    let deadline = Instant::now() + SEARCH_TIMEOUT;
    keyboard::wait_for_release(touch);
    loop {
        if let Some(resp) = cloud.poll_location_response(req, Duration::from_millis(50)) {
            return SearchWait::Response(resp);
        }
        if let Ok(Some((xr, yr))) = touch.sample_position() {
            let (x, y) = calibration.to_screen(xr, yr);
            if settings_screen::point_in_icon(x, y) {
                return SearchWait::Cancelled;
            }
        }
        if Instant::now() >= deadline {
            return SearchWait::Timeout;
        }
    }
}

/// Draws the filtered matches and polls until the user taps a row (→ `Picked`)
/// or the back arrow (→ `Back`, to re-search this level).
fn run_picker<D, SPI>(
    display: &mut BufferedDisplay<D>,
    touch: &mut Xpt2046<SPI>,
    calibration: &Calibration,
    lang: Language,
    matches: &[LocationItem],
    truncated: bool,
) -> anyhow::Result<LevelResult>
where
    D: DrawTarget<Color = Rgb565>,
    SPI: SpiDevice,
{
    draw_picker(display, lang, matches, truncated)?;
    keyboard::wait_for_release(touch);

    let mut press_handled = false;
    loop {
        match touch.sample_position() {
            Ok(Some((xr, yr))) => {
                if !press_handled {
                    press_handled = true;
                    let (x, y) = calibration.to_screen(xr, yr);
                    if settings_screen::point_in_icon(x, y) {
                        return Ok(LevelResult::Back);
                    }
                    if let Some(i) = picker_hit(x, y, matches.len()) {
                        return Ok(LevelResult::Picked(matches[i].clone()));
                    }
                }
            }
            Ok(None) => press_handled = false,
            Err(e) => log::warn!("Touch read failed in location picker: {e:?}"),
        }
        sleep(Duration::from_millis(40));
    }
}

/// Maps a calibrated tap to a result row index, if any.
fn picker_hit(x: i32, y: i32, n: usize) -> Option<usize> {
    if x < ROW_X || x >= ROW_X + ROW_W as i32 {
        return None;
    }
    for i in 0..n {
        let ry = row_y(i);
        if y >= ry && y < ry + ROW_H as i32 {
            return Some(i);
        }
    }
    None
}

fn draw_picker<D>(
    display: &mut BufferedDisplay<D>,
    lang: Language,
    matches: &[LocationItem],
    truncated: bool,
) -> anyhow::Result<()>
where
    D: DrawTarget<Color = Rgb565>,
{
    display.render_screen(crate::col_bg(), |fb| {
        settings_screen::draw_back_icon(fb)?;

        if matches.is_empty() {
            text::draw_line(
                fb,
                language::text(lang, Msg::LocationNoResults),
                Point::new(240, row_y(1) + 20),
                HAlign::Center,
                crate::col_dim(),
                lang,
                text::Size::Medium,
            )?;
            return Ok(());
        }

        for (i, item) in matches.iter().enumerate() {
            draw_row(fb, i, item.display_name())?;
        }

        if truncated {
            text::draw_line(
                fb,
                language::text(lang, Msg::LocationMore),
                Point::new(240, row_y(matches.len()) + 16),
                HAlign::Center,
                crate::col_dim(),
                lang,
                text::Size::Small,
            )?;
        }
        Ok(())
    })
}

fn draw_row<D>(display: &mut D, index: usize, label: &str) -> anyhow::Result<()>
where
    D: DrawTarget<Color = Rgb565>,
{
    let y = row_y(index);
    if !framebuf::band_overlaps_y(display.bounding_box(), y, ROW_H) {
        return Ok(());
    }
    let border = PrimitiveStyleBuilder::new()
        .stroke_color(crate::col_dim())
        .stroke_width(1)
        .fill_color(crate::col_card_bg())
        .build();
    Rectangle::new(Point::new(ROW_X, y), Size::new(ROW_W, ROW_H))
        .into_styled(border)
        .draw(display)
        .map_err(|_| anyhow::anyhow!("draw error"))?;
    text::draw_line(
        display,
        label,
        Point::new(ROW_X + 12, y + 22),
        HAlign::Left,
        crate::col_text(),
        Language::default(),
        text::Size::Small,
    )?;
    Ok(())
}
