//! Reusable strip-buffered `Rgb565` compositing (`FrameBuf` and `BufferedDisplay`).
//!
//! Full-screen and partial UI redraws render into a single reusable horizontal
//! band buffer in RAM (e.g. `480 x 20` pixels = 19,200 bytes) instead of issuing
//! per-primitive SPI address-window + pixel writes directly to the ST7796S panel.
//! Each band is then pushed in one [`DrawTarget::fill_contiguous`] DMA transfer.
//!
//! Implementing [`Dimensions`] with the active strip's screen-space
//! [`Rectangle`] lets every screen draw in ordinary screen coordinates while
//! out-of-band primitives and text are clipped/skipped per strip.

use core::convert::Infallible;

use embedded_graphics::{pixelcolor::Rgb565, prelude::*, primitives::Rectangle};

/// Panel logical width in landscape orientation.
pub const DISPLAY_W: u32 = 480;
/// Panel logical height in landscape orientation.
pub const DISPLAY_H: u32 = 320;
/// Strip height in pixels (`480 x 20` RGB565 = 19,200 bytes, 16 bands full-screen).
pub const STRIP_H: u32 = 20;
/// Shared strip buffer capacity in pixels.
pub const STRIP_CAPACITY_PIXELS: usize = (DISPLAY_W * STRIP_H) as usize;

/// Returns `true` if the vertical span `[y0, y0 + h)` overlaps `bb`.
///
/// Screens use this to skip widgets outside the currently active strip in O(1).
#[inline]
pub fn band_overlaps_y(bb: Rectangle, y0: i32, h: u32) -> bool {
    y0 + h as i32 > bb.top_left.y && y0 < bb.top_left.y + bb.size.height as i32
}

/// A reusable RAM-backed `Rgb565` strip framebuffer.
pub struct FrameBuf {
    buf: Vec<Rgb565>,
    origin: Point,
    width: u32,
    height: u32,
}

impl FrameBuf {
    /// Allocates a single reusable strip buffer with `capacity_pixels` capacity.
    pub fn with_capacity(capacity_pixels: usize) -> Self {
        Self {
            buf: vec![Rgb565::BLACK; capacity_pixels],
            origin: Point::zero(),
            width: 0,
            height: 0,
        }
    }

    /// Renders `region` strip-by-strip into `self`, clearing each strip to `bg`,
    /// invoking `draw`, and flushing each strip to `display` in one contiguous
    /// transfer.
    pub fn render_region<D, F>(
        &mut self,
        display: &mut D,
        region: Rectangle,
        bg: Rgb565,
        mut draw: F,
    ) -> anyhow::Result<()>
    where
        D: DrawTarget<Color = Rgb565>,
        F: FnMut(&mut Self) -> anyhow::Result<()>,
    {
        if region.size.width == 0 || region.size.height == 0 {
            return Ok(());
        }

        let max_band_h = (self.buf.len() as u32) / region.size.width;
        if max_band_h == 0 {
            return Err(anyhow::anyhow!(
                "region width {} exceeds strip buffer capacity {}",
                region.size.width,
                self.buf.len()
            ));
        }

        let mut y_off = 0u32;
        while y_off < region.size.height {
            let band_h = (region.size.height - y_off).min(max_band_h);
            self.origin = Point::new(region.top_left.x, region.top_left.y + y_off as i32);
            self.width = region.size.width;
            self.height = band_h;

            let active_len = (self.width * self.height) as usize;
            self.buf[..active_len].fill(bg);
            draw(self)?;

            let band_rect = Rectangle::new(self.origin, Size::new(self.width, self.height));
            display
                .fill_contiguous(&band_rect, self.buf[..active_len].iter().copied())
                .map_err(|_| anyhow::anyhow!("draw error"))?;

            y_off += band_h;
        }

        Ok(())
    }

    /// Renders the full `480x320` screen strip-by-strip onto `display`.
    pub fn render_screen<D, F>(
        &mut self,
        display: &mut D,
        bg: Rgb565,
        draw: F,
    ) -> anyhow::Result<()>
    where
        D: DrawTarget<Color = Rgb565>,
        F: FnMut(&mut Self) -> anyhow::Result<()>,
    {
        self.render_region(
            display,
            Rectangle::new(Point::zero(), Size::new(DISPLAY_W, DISPLAY_H)),
            bg,
            draw,
        )
    }

    #[inline]
    fn active_len(&self) -> usize {
        (self.width * self.height) as usize
    }
}

impl Dimensions for FrameBuf {
    fn bounding_box(&self) -> Rectangle {
        Rectangle::new(self.origin, Size::new(self.width, self.height))
    }
}

impl DrawTarget for FrameBuf {
    type Color = Rgb565;
    type Error = Infallible;

    fn clear(&mut self, color: Self::Color) -> Result<(), Self::Error> {
        let len = self.active_len();
        self.buf[..len].fill(color);
        Ok(())
    }

    fn fill_solid(&mut self, area: &Rectangle, color: Self::Color) -> Result<(), Self::Error> {
        let inter = area.intersection(&self.bounding_box());
        if inter.is_zero_sized() {
            return Ok(());
        }

        let start_x = (inter.top_left.x - self.origin.x) as usize;
        let start_y = (inter.top_left.y - self.origin.y) as usize;
        let w = inter.size.width as usize;
        let h = inter.size.height as usize;
        let stride = self.width as usize;

        for row in 0..h {
            let row_start = (start_y + row) * stride + start_x;
            self.buf[row_start..row_start + w].fill(color);
        }
        Ok(())
    }

    fn fill_contiguous<I>(&mut self, area: &Rectangle, colors: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Self::Color>,
    {
        let inter = area.intersection(&self.bounding_box());
        if inter.is_zero_sized() {
            return Ok(());
        }

        let mut iter = colors.into_iter();
        let skip_top = (inter.top_left.y - area.top_left.y) as usize;
        let skip_left = (inter.top_left.x - area.top_left.x) as usize;
        let area_w = area.size.width as usize;
        let vis_w = inter.size.width as usize;
        let skip_right = area_w - skip_left - vis_w;

        let initial_skip = skip_top * area_w;
        if initial_skip > 0 {
            iter.nth(initial_skip - 1);
        }

        let dst_x0 = (inter.top_left.x - self.origin.x) as usize;
        let dst_y0 = (inter.top_left.y - self.origin.y) as usize;
        let stride = self.width as usize;

        for row in 0..inter.size.height as usize {
            if skip_left > 0 {
                iter.nth(skip_left - 1);
            }
            let dst_start = (dst_y0 + row) * stride + dst_x0;
            for col in 0..vis_w {
                let Some(color) = iter.next() else {
                    return Ok(());
                };
                self.buf[dst_start + col] = color;
            }
            if skip_right > 0 {
                iter.nth(skip_right - 1);
            }
        }
        Ok(())
    }

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        let ox = self.origin.x;
        let oy = self.origin.y;
        let w = self.width as i32;
        let h = self.height as i32;
        let stride = self.width as usize;

        for Pixel(coord, color) in pixels {
            let lx = coord.x - ox;
            let ly = coord.y - oy;
            if lx >= 0 && ly >= 0 && lx < w && ly < h {
                self.buf[ly as usize * stride + lx as usize] = color;
            }
        }
        Ok(())
    }
}

/// Display wrapper pairing a panel `DrawTarget` with one shared [`FrameBuf`].
pub struct BufferedDisplay<D> {
    display: D,
    fb: FrameBuf,
}

impl<D> BufferedDisplay<D> {
    /// Creates a new [`BufferedDisplay`] with a reusable strip buffer of
    /// `capacity_pixels` pixels.
    pub fn new(display: D, capacity_pixels: usize) -> Self {
        Self {
            display,
            fb: FrameBuf::with_capacity(capacity_pixels),
        }
    }

    /// Returns a mutable reference to the wrapped panel display for direct
    /// non-clearing overlay draws.
    pub fn inner_mut(&mut self) -> &mut D {
        &mut self.display
    }
}

impl<D> BufferedDisplay<D>
where
    D: DrawTarget<Color = Rgb565>,
{
    /// Renders the full `480x320` screen strip-by-strip, clearing each band to
    /// `bg` before invoking `draw`.
    pub fn render_screen<F>(&mut self, bg: Rgb565, draw: F) -> anyhow::Result<()>
    where
        F: FnMut(&mut FrameBuf) -> anyhow::Result<()>,
    {
        self.fb.render_screen(&mut self.display, bg, draw)
    }

    /// Renders `region` strip-by-strip, clearing each band to `bg` before
    /// invoking `draw`.
    pub fn render_region<F>(&mut self, region: Rectangle, bg: Rgb565, draw: F) -> anyhow::Result<()>
    where
        F: FnMut(&mut FrameBuf) -> anyhow::Result<()>,
    {
        self.fb.render_region(&mut self.display, region, bg, draw)
    }
}
