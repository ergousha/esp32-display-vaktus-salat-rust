//! Emblem-focused Planetary Hours (Yıldız Saatleri) screen — Design B.
//!
//! Renders into the shared strip-buffered [`BufferedDisplay`] using the exact
//! pixel-art RGB565 palette and 5-card footer geometry of the Prayer Times
//! dashboard. Planet symbols are stored as compact 16x16 1-bit bitmaps
//! (224 bytes total across all 7 classical planets) and drawn at integer
//! scales (`6x` = 96x96 in the hero card, `2x` = 32x32 in the footer cards).

use embedded_graphics::{
    mono_font::{iso_8859_9::FONT_9X18_BOLD, MonoTextStyle},
    prelude::*,
    primitives::{PrimitiveStyle, PrimitiveStyleBuilder, Rectangle, StrokeAlignment},
    text::{Alignment, Text},
};

use namaz_vakti_logic::language::{self, Language, Msg};
use namaz_vakti_logic::planetary_hours::{Period, Planet, PlanetNature, PlanetarySnapshot};

use crate::framebuf::{self, BufferedDisplay};
use crate::text::{self, HAlign};
use crate::{Rgb565, CARD_GAP, CARD_H, CARD_MARGIN, CARD_W, CARD_Y};

// --- 16x16 1-bit pixel-art glyphs (MSB = leftmost pixel, bit 15..0) ---

const GLYPH_SUN: [u16; 16] = [
    0b0000011111100000,
    0b0001111111111000,
    0b0011100000011100,
    0b0110000000000110,
    0b0110000000000110,
    0b1100000000000011,
    0b1100000110000011,
    0b1100001111000011,
    0b1100001111000011,
    0b1100000110000011,
    0b1100000000000011,
    0b0110000000000110,
    0b0110000000000110,
    0b0011100000011100,
    0b0001111111111000,
    0b0000011111100000,
];

const GLYPH_MOON: [u16; 16] = [
    0b0000011111000000,
    0b0000111111110000,
    0b0001111111111000,
    0b0000011111111100,
    0b0000000111111100,
    0b0000000011111110,
    0b0000000001111110,
    0b0000000001111110,
    0b0000000001111110,
    0b0000000001111110,
    0b0000000011111110,
    0b0000000111111100,
    0b0000011111111100,
    0b0001111111111000,
    0b0000111111110000,
    0b0000011111000000,
];

const GLYPH_MARS: [u16; 16] = [
    0b0000000001111111,
    0b0000000001111111,
    0b0000000000001111,
    0b0000000000011011,
    0b0000000000110011,
    0b0001111101100011,
    0b0011111110000011,
    0b0110000011000000,
    0b1100000001100000,
    0b1100000001100000,
    0b1100000001100000,
    0b1100000001100000,
    0b1100000001100000,
    0b0110000011000000,
    0b0011111110000000,
    0b0001111100000000,
];

const GLYPH_MERCURY: [u16; 16] = [
    0b0001100000011000,
    0b0001110000111000,
    0b0000111111110000,
    0b0000011111100000,
    0b0001110000111000,
    0b0001100000011000,
    0b0001100000011000,
    0b0001100000011000,
    0b0001110000111000,
    0b0000111111110000,
    0b0000000110000000,
    0b0000000110000000,
    0b0000111111110000,
    0b0000111111110000,
    0b0000000110000000,
    0b0000000110000000,
];

const GLYPH_JUPITER: [u16; 16] = [
    0b0001111000000000,
    0b0011111100000000,
    0b0110000110000000,
    0b0110000110011000,
    0b0000000110011000,
    0b0000001100011000,
    0b0000011000011000,
    0b0000110000011000,
    0b0001100000011000,
    0b0011111111111110,
    0b0011111111111110,
    0b0000000000011000,
    0b0000000000011000,
    0b0000000000011000,
    0b0000000000011000,
    0b0000000000011000,
];

const GLYPH_VENUS: [u16; 16] = [
    0b0000011111100000,
    0b0001111111111000,
    0b0011100000011100,
    0b0011000000001100,
    0b0011000000001100,
    0b0011000000001100,
    0b0011000000001100,
    0b0011100000011100,
    0b0001111111111000,
    0b0000011111100000,
    0b0000000110000000,
    0b0000000110000000,
    0b0000111111110000,
    0b0000111111110000,
    0b0000000110000000,
    0b0000000110000000,
];

const GLYPH_SATURN: [u16; 16] = [
    0b0000110000000000,
    0b0000110000000000,
    0b0111111110000000,
    0b0111111110000000,
    0b0000110000000000,
    0b0000110000000000,
    0b0000110111100000,
    0b0000111111110000,
    0b0000111000111000,
    0b0000110000011000,
    0b0000110000011000,
    0b0000110000111000,
    0b0000110001110000,
    0b0000000011100011,
    0b0000000011111111,
    0b0000000001111110,
];

fn planet_glyph(planet: Planet) -> &'static [u16; 16] {
    match planet {
        Planet::Sun => &GLYPH_SUN,
        Planet::Moon => &GLYPH_MOON,
        Planet::Mars => &GLYPH_MARS,
        Planet::Mercury => &GLYPH_MERCURY,
        Planet::Jupiter => &GLYPH_JUPITER,
        Planet::Venus => &GLYPH_VENUS,
        Planet::Saturn => &GLYPH_SATURN,
    }
}

fn nature_color(nature: PlanetNature) -> Rgb565 {
    match nature {
        PlanetNature::Benefic => crate::col_zone_fazilet(),
        PlanetNature::Mixed => crate::col_zone_cevaz(),
        PlanetNature::Malefic => crate::col_zone_kerahet(),
    }
}

/// Draws a 16x16 1-bit pixel-art bitmap scaled by `scale`, merging horizontal
/// runs into solid rectangles and skipping rows outside the current strip band.
fn draw_planet_glyph<D>(
    display: &mut D,
    planet: Planet,
    x0: i32,
    y0: i32,
    scale: u32,
    color: Rgb565,
) -> anyhow::Result<()>
where
    D: DrawTarget<Color = Rgb565>,
{
    let total_h = 16 * scale;
    let bb = display.bounding_box();
    if !framebuf::band_overlaps_y(bb, y0, total_h) {
        return Ok(());
    }

    let rows = planet_glyph(planet);
    let fill = PrimitiveStyle::with_fill(color);
    for (r, &bits) in rows.iter().enumerate() {
        let ry = y0 + (r as u32 * scale) as i32;
        if !framebuf::band_overlaps_y(bb, ry, scale) {
            continue;
        }
        let mut c = 0u32;
        while c < 16 {
            if (bits & (1u16 << (15 - c))) != 0 {
                let start = c;
                while c < 16 && (bits & (1u16 << (15 - c))) != 0 {
                    c += 1;
                }
                let run_w = (c - start) * scale;
                Rectangle::new(
                    Point::new(x0 + (start * scale) as i32, ry),
                    Size::new(run_w, scale),
                )
                .into_styled(fill)
                .draw(display)
                .map_err(|_| anyhow::anyhow!("draw error"))?;
            } else {
                c += 1;
            }
        }
    }
    Ok(())
}

// --- Design B Hero Geometry ---
const HERO_BOX_X: i32 = 20;
const HERO_BOX_Y: i32 = 48;
const HERO_BOX_W: u32 = 136;
const HERO_BOX_H: u32 = 146;

const INFO_X: i32 = 178;
const INFO_RIGHT: i32 = 460;
const PBAR_Y: i32 = 166;
const PBAR_W: u32 = (INFO_RIGHT - INFO_X) as u32; // 282
const PBAR_H: u32 = 8;

/// Full-screen strip-buffered repaint of the Planetary Hours view (Design B).
pub fn draw_full<D>(
    display: &mut BufferedDisplay<D>,
    header_str: &str,
    lang: Language,
    snap: &PlanetarySnapshot,
) -> anyhow::Result<()>
where
    D: DrawTarget<Color = Rgb565>,
{
    let cur = snap.current;
    let accent_col = nature_color(cur.planet.nature());

    let period_word = match cur.period {
        Period::Day => language::text(lang, Msg::PlanetaryDay),
        Period::Night => language::text(lang, Msg::PlanetaryNight),
    };
    let hour_unit = language::text(lang, Msg::PlanetaryHourUnit);
    let period_line = match lang {
        Language::Turkish => format!("{period_word} / {}. {hour_unit}", cur.hour_number),
        Language::English | Language::Nederlands => {
            format!("{period_word} / {hour_unit} {}", cur.hour_number)
        }
    };
    let day_ruler_line = format!(
        "{} {}",
        language::planet_name(lang, snap.day_ruler),
        language::text(lang, Msg::PlanetaryDayOf)
    );
    let planet_title = language::planet_name(lang, cur.planet);
    let planet_sub = language::planet_subtitle(lang, cur.planet);
    let nature_text = language::planet_nature_label(lang, cur.planet.nature());
    let span_text = format!(
        "{:02}:{:02} - {:02}:{:02}",
        cur.start_hm.0, cur.start_hm.1, cur.end_hm.0, cur.end_hm.1
    );
    let rem_text = format!(
        "~{} {}",
        snap.remaining_minutes,
        language::text(lang, Msg::PlanetaryMinLeft)
    );
    let (start_lbl, end_lbl) = match cur.period {
        Period::Day => (
            language::text(lang, Msg::SunriseLabel),
            language::text(lang, Msg::SunsetLabel),
        ),
        Period::Night => (
            language::text(lang, Msg::SunsetLabel),
            language::text(lang, Msg::SunriseLabel),
        ),
    };
    let period_start_line = format!(
        "{start_lbl} {:02}:{:02}",
        snap.period_start_hm.0, snap.period_start_hm.1
    );
    let period_end_line = format!(
        "{end_lbl} {:02}:{:02}",
        snap.period_end_hm.0, snap.period_end_hm.1
    );

    let fill_w = ((PBAR_W as f32) * snap.progress.clamp(0.0, 1.0)) as u32;

    display.render_screen(crate::col_bg(), |fb| {
        let bb = fb.bounding_box();

        // Header + gear icon + divider
        if framebuf::band_overlaps_y(bb, 0, 30) {
            crate::draw_header_bar(fb, header_str, lang)?;
        }
        if framebuf::band_overlaps_y(bb, 32, 1) {
            Rectangle::new(Point::new(0, 32), Size::new(480, 1))
                .into_styled(PrimitiveStyle::with_fill(crate::col_dim()))
                .draw(fb)
                .map_err(|_| anyhow::anyhow!("draw error"))?;
        }

        // Left hero emblem card (136x146) with 96x96 pixel emblem (16x16 @ 6x)
        if framebuf::band_overlaps_y(bb, HERO_BOX_Y, HERO_BOX_H) {
            let box_style = PrimitiveStyleBuilder::new()
                .fill_color(crate::col_card_bg())
                .stroke_color(accent_col)
                .stroke_width(2)
                .stroke_alignment(StrokeAlignment::Inside)
                .build();
            Rectangle::new(
                Point::new(HERO_BOX_X, HERO_BOX_Y),
                Size::new(HERO_BOX_W, HERO_BOX_H),
            )
            .into_styled(box_style)
            .draw(fb)
            .map_err(|_| anyhow::anyhow!("draw error"))?;

            draw_planet_glyph(
                fb,
                cur.planet,
                HERO_BOX_X + 20,
                HERO_BOX_Y + 14,
                6,
                accent_col,
            )?;

            text::draw_line(
                fb,
                nature_text,
                Point::new(HERO_BOX_X + HERO_BOX_W as i32 / 2, HERO_BOX_Y + 134),
                HAlign::Center,
                accent_col,
                lang,
                text::Size::CardName,
            )?;
        }

        // Right info panel
        if framebuf::band_overlaps_y(bb, 48, 150) {
            text::draw_line(
                fb,
                &period_line,
                Point::new(INFO_X, 64),
                HAlign::Left,
                crate::col_accent(),
                lang,
                text::Size::CardName,
            )?;
            text::draw_line(
                fb,
                &day_ruler_line,
                Point::new(INFO_RIGHT, 64),
                HAlign::Right,
                crate::col_dim(),
                lang,
                text::Size::CardName,
            )?;

            // Planet primary name + optional modern subtitle
            text::draw_line(
                fb,
                planet_title,
                Point::new(INFO_X, 98),
                HAlign::Left,
                crate::col_text(),
                lang,
                text::Size::Medium,
            )?;
            if let Some(sub) = planet_sub {
                text::draw_line(
                    fb,
                    sub,
                    Point::new(INFO_X, 118),
                    HAlign::Left,
                    crate::col_dim(),
                    lang,
                    text::Size::Small,
                )?;
            }

            // Hour time span + approximate remaining minutes
            text::draw_line(
                fb,
                &span_text,
                Point::new(INFO_X, 150),
                HAlign::Left,
                crate::col_accent(),
                lang,
                text::Size::Medium,
            )?;
            text::draw_line(
                fb,
                &rem_text,
                Point::new(INFO_RIGHT, 150),
                HAlign::Right,
                crate::col_dim(),
                lang,
                text::Size::Small,
            )?;

            // Calm progress bar
            if framebuf::band_overlaps_y(bb, PBAR_Y, PBAR_H) {
                Rectangle::new(Point::new(INFO_X, PBAR_Y), Size::new(PBAR_W, PBAR_H))
                    .into_styled(PrimitiveStyle::with_fill(crate::col_track()))
                    .draw(fb)
                    .map_err(|_| anyhow::anyhow!("draw error"))?;
                if fill_w > 0 {
                    Rectangle::new(Point::new(INFO_X, PBAR_Y), Size::new(fill_w, PBAR_H))
                        .into_styled(PrimitiveStyle::with_fill(accent_col))
                        .draw(fb)
                        .map_err(|_| anyhow::anyhow!("draw error"))?;
                }
            }

            // Period sunrise / sunset summary
            text::draw_line(
                fb,
                &period_start_line,
                Point::new(INFO_X, 191),
                HAlign::Left,
                crate::col_dim(),
                lang,
                text::Size::Small,
            )?;
            text::draw_line(
                fb,
                &period_end_line,
                Point::new(INFO_RIGHT, 191),
                HAlign::Right,
                crate::col_dim(),
                lang,
                text::Size::Small,
            )?;
        }

        // Bottom 5-card sliding timeline (reuses exact prayer-card geometry)
        if framebuf::band_overlaps_y(bb, CARD_Y, CARD_H) {
            for (i, hour) in snap.window.iter().enumerate() {
                draw_footer_card(fb, i, hour, snap.window_current_idx, lang)?;
            }
        }

        Ok(())
    })
}

fn draw_footer_card<D>(
    display: &mut D,
    index: usize,
    hour: &namaz_vakti_logic::planetary_hours::PlanetaryHour,
    current_idx: usize,
    lang: Language,
) -> anyhow::Result<()>
where
    D: DrawTarget<Color = Rgb565>,
{
    let x = CARD_MARGIN + index as i32 * (CARD_W as i32 + CARD_GAP);
    let nat_col = nature_color(hour.planet.nature());

    let is_current = index == current_idx;
    let is_next = index == current_idx + 1;
    let is_past = index < current_idx;

    let (border_color, stroke_width, name_color, icon_color, time_color) = if is_current {
        (nat_col, 2, nat_col, nat_col, nat_col)
    } else if is_next {
        let acc = crate::col_accent();
        (acc, 2, acc, acc, acc)
    } else if is_past {
        let dim = crate::col_dim();
        (dim, 1, dim, dim, dim)
    } else {
        let dim = crate::col_dim();
        let txt = crate::col_text();
        (dim, 1, dim, txt, txt)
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

    // Bottom 3px nature bar inside the card
    let bar_col = if is_past { crate::col_dim() } else { nat_col };
    Rectangle::new(
        Point::new(x + 2, CARD_Y + CARD_H as i32 - 5),
        Size::new(CARD_W - 4, 3),
    )
    .into_styled(PrimitiveStyle::with_fill(bar_col))
    .draw(display)
    .map_err(|_| anyhow::anyhow!("draw error"))?;

    let title = format!(
        "{}. {}",
        hour.hour_number,
        language::planet_short_name(lang, hour.planet)
    );
    text::draw_line(
        display,
        &title,
        Point::new(x + CARD_W as i32 / 2, CARD_Y + 18),
        HAlign::Center,
        name_color,
        lang,
        text::Size::CardName,
    )?;

    draw_planet_glyph(display, hour.planet, x + 28, CARD_Y + 26, 2, icon_color)?;

    let time_str = format!("{:02}:{:02}", hour.start_hm.0, hour.start_hm.1);
    let time_style = MonoTextStyle::new(&FONT_9X18_BOLD, time_color);
    Text::with_alignment(
        &time_str,
        Point::new(x + CARD_W as i32 / 2, CARD_Y + 78),
        time_style,
        Alignment::Center,
    )
    .draw(display)
    .map_err(|_| anyhow::anyhow!("draw error"))?;

    Ok(())
}
