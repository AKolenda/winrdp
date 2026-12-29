//! Repainting only what changed.
//!
//! Copying and presenting the whole desktop for every graphics update costs 15 MB per
//! update at 2560x1440 even when only a caret blinked. The window instead copies the
//! changed area into the softbuffer buffer and presents just that, which is only sound
//! while the buffer still holds what was presented before: [`History`] tracks what recent
//! presents changed so an older buffer can be brought up to date, and says when it cannot.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use ironrdp::pdu::geometry::{ExclusiveRectangle, InclusiveRectangle};
use smallvec::{SmallVec, smallvec};
use winit::dpi::PhysicalSize;

/// A rectangle of window pixels, `[x, x + width) x [y, y + height)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    /// The whole of a window of `size`.
    pub fn covering(size: PhysicalSize<u32>) -> Self {
        Self {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        }
    }

    /// The part of `self` inside a window of `size`, if any.
    pub fn clip(self, size: PhysicalSize<u32>) -> Option<Self> {
        let right = self.x.saturating_add(self.width).min(size.width);
        let bottom = self.y.saturating_add(self.height).min(size.height);
        (self.x < right && self.y < bottom).then(|| Self {
            x: self.x,
            y: self.y,
            width: right - self.x,
            height: bottom - self.y,
        })
    }

    /// The smallest rectangle containing both.
    pub fn union(self, other: Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Self {
            x,
            y,
            width: (self.x + self.width).max(other.x + other.width) - x,
            height: (self.y + self.height).max(other.y + other.height) - y,
        }
    }

    fn covers(self, size: PhysicalSize<u32>) -> bool {
        self.x == 0 && self.y == 0 && self.width >= size.width && self.height >= size.height
    }

    pub fn to_softbuffer(self) -> Option<softbuffer::Rect> {
        Some(softbuffer::Rect {
            x: self.x,
            y: self.y,
            width: self.width.try_into().ok()?,
            height: self.height.try_into().ok()?,
        })
    }
}

impl From<&ExclusiveRectangle> for Rect {
    fn from(rect: &ExclusiveRectangle) -> Self {
        Self {
            x: u32::from(rect.left),
            y: u32::from(rect.top),
            width: u32::from(rect.right).saturating_sub(u32::from(rect.left)),
            height: u32::from(rect.bottom).saturating_sub(u32::from(rect.top)),
        }
    }
}

impl From<&InclusiveRectangle> for Rect {
    /// The frame is drawn 1:1 from the window's top-left corner, so frame and window
    /// coordinates are the same.
    fn from(rect: &InclusiveRectangle) -> Self {
        Self {
            x: u32::from(rect.left),
            y: u32::from(rect.top),
            width: (u32::from(rect.right) + 1).saturating_sub(u32::from(rect.left)),
            height: (u32::from(rect.bottom) + 1).saturating_sub(u32::from(rect.top)),
        }
    }
}

/// A handful of rectangles. Presentation plans merge overlaps so effects such as
/// modal dimming visit each pixel only once.
pub type Damage = SmallVec<[Rect; 4]>;

/// Everything a buffer's contents depend on besides the pixels: a buffer drawn for another
/// window size or another desktop size has to be repainted whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub window: PhysicalSize<u32>,
    pub desktop: (u16, u16),
}

/// What one draw copies from the frame into the buffer, and what it presents.
#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub copy: Damage,
    pub present: Damage,
}

/// What the last few presents changed, newest first.
#[derive(Debug, Default)]
pub struct History {
    presents: VecDeque<(Layout, Damage)>,
}

impl History {
    /// Oldest buffer age worth tracking: softbuffer uses one buffer on X11 and two on Wayland.
    const DEPTH: usize = 3;

    /// Plans a draw into a buffer of softbuffer `age` for `layout`.
    ///
    /// `changed` is what differs from the last present: the frame's dirty area and every
    /// overlay painted now or last time. `everything` presents the whole window even so,
    /// for repaints the window system asked for: X11 reports an exposed window only as a
    /// redraw request, indistinguishable from the window's own.
    pub fn plan(&self, age: u8, layout: Layout, changed: &[Rect], everything: bool) -> Plan {
        let whole = Rect::covering(layout.window);
        let Some(stale) = self.stale(age, layout) else {
            return Plan {
                copy: smallvec![whole],
                present: smallvec![whole],
            };
        };
        let copy = stale.into_iter().chain(changed.iter().copied()).collect();
        let present = if everything {
            smallvec![whole]
        } else {
            changed.iter().copied().collect()
        };
        Plan {
            copy: simplify(copy, layout.window),
            present: simplify(present, layout.window),
        }
    }

    /// Remembers what a present changed.
    pub fn record(&mut self, layout: Layout, presented: Damage) {
        self.presents.push_front((layout, presented));
        self.presents.truncate(Self::DEPTH);
    }

    /// The areas a buffer of `age` is missing, or `None` when its contents cannot be used.
    ///
    /// A buffer of age `n` shows what the `n`th most recent present left on screen, so it
    /// lacks what the `n - 1` presents since then changed. Age 0 is a new buffer.
    fn stale(&self, age: u8, layout: Layout) -> Option<Damage> {
        let age = usize::from(age);
        if age == 0 || age > self.presents.len() {
            return None;
        }
        // Softbuffer keeps a Wayland buffer's age when it resizes the buffer, so compare
        // layouts rather than trusting the age alone.
        if self
            .presents
            .iter()
            .take(age)
            .any(|(presented, _)| *presented != layout)
        {
            return None;
        }
        Some(
            self.presents
                .iter()
                .take(age - 1)
                .flat_map(|(_, damage)| damage.iter().copied())
                .collect(),
        )
    }
}

/// Collapse whole-window damage and merge overlaps. Besides avoiding repeated
/// copies, disjoint rectangles let the caller dim freshly copied pixels once.
fn simplify(damage: Damage, window: PhysicalSize<u32>) -> Damage {
    if damage.iter().any(|rect| rect.covers(window)) {
        return smallvec![Rect::covering(window)];
    }
    let mut merged = Damage::new();
    for mut rect in damage {
        while let Some(index) = merged.iter().position(|other| {
            rect.x < other.x + other.width
                && other.x < rect.x + rect.width
                && rect.y < other.y + other.height
                && other.y < rect.y + rect.height
        }) {
            let other = merged.remove(index);
            let right = (rect.x + rect.width).max(other.x + other.width);
            let bottom = (rect.y + rect.height).max(other.y + other.height);
            rect.x = rect.x.min(other.x);
            rect.y = rect.y.min(other.y);
            rect.width = right - rect.x;
            rect.height = bottom - rect.y;
        }
        merged.push(rect);
    }
    merged
}

/// An unscaled UI copy used while software scaling. Only dirty source rows are
/// copied under the shared framebuffer lock; filtering uses this copy after unlock.
#[derive(Default)]
pub struct FrameCache {
    size: (u16, u16),
    pixels: Vec<u32>,
    last_trim: Option<Instant>,
    scaler: Scaler,
}

impl FrameCache {
    pub fn update(&mut self, pixels: &[u32], size: (u16, u16), dirty: &[Rect]) {
        if self.size != size {
            self.pixels.clear();
            self.pixels.extend_from_slice(pixels);
            self.size = size;
        } else {
            let width = usize::from(size.0);
            for &rect in dirty {
                blit(&mut self.pixels, width, pixels, (width, usize::from(size.1)), rect);
            }
        }
    }

    /// Run after unlocking the framebuffer. Keep room for small resizes and
    /// avoid repeatedly freeing and regrowing the buffer as resolutions alternate.
    pub fn trim(&mut self) {
        if self.pixels.len() <= self.pixels.capacity() / 4
            && self
                .last_trim
                .is_none_or(|last| last.elapsed() >= Duration::from_secs(1))
        {
            self.pixels.shrink_to_fit();
            self.last_trim = Some(Instant::now());
        }
    }

    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }

    pub fn blit_scaled(&mut self, buffer: &mut [u32], stride: usize, fit: Fit, rect: Rect) {
        self.scaler.draw(buffer, stride, &self.pixels, fit, rect);
    }
}

/// Copies the `rect` part of a `window_width`-wide buffer from `frame`, which is drawn
/// 1:1 from the top-left corner. Anything beyond the frame is black.
///
/// `rect` must lie within the buffer, and `frame` must hold `frame_size.0 * frame_size.1`
/// pixels.
pub fn blit(buffer: &mut [u32], window_width: usize, frame: &[u32], frame_size: (usize, usize), rect: Rect) {
    let (frame_width, frame_height) = frame_size;
    let (left, right) = (rect.x as usize, rect.x as usize + rect.width as usize);
    // Columns `left..left + from_frame` come from the frame, the rest are black.
    let from_frame = right.min(frame_width).saturating_sub(left);
    for y in rect.y as usize..rect.y as usize + rect.height as usize {
        let row = &mut buffer[y * window_width + left..y * window_width + right];
        if y < frame_height && from_frame != 0 {
            let source = y * frame_width + left;
            row[..from_frame].copy_from_slice(&frame[source..source + from_frame]);
            row[from_frame..].fill(0);
        } else {
            row.fill(0);
        }
    }
}

/// Where a desktop kept at a fixed size is drawn in a window of another size: scaled to fit
/// with its shape kept, centred, black bars on the other sides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fit {
    desktop: (u32, u32),
    /// The picture's place in the window.
    area: Rect,
}

impl Fit {
    /// `None` when either size is empty or [`blit`] can draw the desktop at the origin.
    pub fn new(window: PhysicalSize<u32>, desktop: (u16, u16)) -> Option<Self> {
        let desktop = (u32::from(desktop.0), u32::from(desktop.1));
        if desktop.0 == 0 || desktop.1 == 0 || window.width == 0 || window.height == 0 {
            return None;
        }
        // RDP rounds an odd window width down to an even desktop width.
        // A single spare column falls on the right, where blit already pads with black.
        if window.height == desktop.1 && (window.width == desktop.0 || window.width == desktop.0 + 1) {
            return None;
        }
        // The window's width fits when the desktop is wider than the window in proportion.
        let (width, height) =
            if u64::from(window.width) * u64::from(desktop.1) <= u64::from(window.height) * u64::from(desktop.0) {
                (window.width, scale(desktop.1, window.width, desktop.0).max(1))
            } else {
                (scale(desktop.0, window.height, desktop.1).max(1), window.height)
            };
        Some(Self {
            desktop,
            area: Rect {
                x: (window.width - width) / 2,
                y: (window.height - height) / 2,
                width,
                height,
            },
        })
    }

    /// Where the picture is drawn in the window.
    pub fn area(self) -> Rect {
        self.area
    }

    /// The desktop pixel under a window position, or `None` over the bars.
    pub fn to_desktop(self, position: (f64, f64)) -> Option<(u16, u16)> {
        let x = position.0 - f64::from(self.area.x);
        let y = position.1 - f64::from(self.area.y);
        if !(0.0..f64::from(self.area.width)).contains(&x) || !(0.0..f64::from(self.area.height)).contains(&y) {
            return None;
        }
        Some(self.drag_position(position))
    }

    /// A held drag continues to the edge, even over the bars or outside the window.
    pub fn drag_position(self, position: (f64, f64)) -> (u16, u16) {
        #[expect(clippy::as_conversions, reason = "bounded above by the desktop size")]
        let axis = |value: f64, start: u32, pixels: u32, remote: u32| {
            let offset = (value - f64::from(start)).clamp(0.0, f64::from(pixels - 1));
            sample_pointer(offset as u32, remote, pixels) as u16
        };
        (
            axis(position.0, self.area.x, self.area.width, self.desktop.0),
            axis(position.1, self.area.y, self.area.height, self.desktop.1),
        )
    }

    /// A server-initiated cursor move in physical window pixels. Round up so
    /// that on an enlarged desktop the pixel maps back to the same coordinate.
    pub fn pointer(self, x: u16, y: u16) -> (u32, u32) {
        let area = self.area;
        let axis = |coordinate: u16, pixels: u32, remote: u32| {
            let coordinate = u32::from(coordinate).min(remote - 1);
            if pixels < remote {
                nearest_endpoint(coordinate, pixels, remote)
            } else {
                scale_up(coordinate, pixels, remote)
            }
        };
        (
            area.x + axis(x, area.width, self.desktop.0),
            area.y + axis(y, area.height, self.desktop.1),
        )
    }

    /// The window area a change to `rect` of the desktop repaints. Expand in source
    /// pixels before scaling: a neighbouring source pixel can span several output
    /// pixels when the desktop is enlarged.
    pub fn to_window(self, rect: Rect) -> Rect {
        let (area, desktop) = (self.area, self.desktop);
        let left = scale(rect.x.saturating_sub(1), area.width, desktop.0);
        let top = scale(rect.y.saturating_sub(1), area.height, desktop.1);
        let right = scale_up((rect.x + rect.width + 1).min(desktop.0), area.width, desktop.0);
        let bottom = scale_up((rect.y + rect.height + 1).min(desktop.1), area.height, desktop.1);
        Rect {
            x: area.x + left,
            y: area.y + top,
            width: right.min(area.width) - left,
            height: bottom.min(area.height) - top,
        }
    }
}

/// Align the first and last pixels when shrinking. Mapping by the ratio of
/// sizes alone makes the last row and column unreachable with integer input.
fn sample_pointer(value: u32, remote: u32, pixels: u32) -> u32 {
    if 1 < pixels && pixels < remote {
        nearest_endpoint(value, remote, pixels)
    } else {
        scale(value, remote, pixels)
    }
}

fn nearest_endpoint(value: u32, to: u32, from: u32) -> u32 {
    let span = u64::from(from - 1);
    u32::try_from((u64::from(value) * u64::from(to - 1) + span / 2) / span).unwrap_or(to - 1)
}

/// `value * to / from`, rounded down.
fn scale(value: u32, to: u32, from: u32) -> u32 {
    u32::try_from(u64::from(value) * u64::from(to) / u64::from(from)).unwrap_or(u32::MAX)
}
/// `value * to / from`, rounded up.
fn scale_up(value: u32, to: u32, from: u32) -> u32 {
    u32::try_from((u64::from(value) * u64::from(to)).div_ceil(u64::from(from))).unwrap_or(u32::MAX)
}

/// Scales a temporary drag preview. Compute the column map once per rectangle,
/// keeping division out of the pixel loop. Only the private UI copy is sampled.
pub fn blit_preview(buffer: &mut [u32], window_width: usize, frame: &[u32], fit: Fit, rect: Rect) {
    let area = fit.area;
    let left = rect.x.max(area.x);
    let right = (rect.x + rect.width).min(area.x + area.width);
    let columns: Vec<usize> = (left..right)
        .map(|x| sample_pointer(x - area.x, fit.desktop.0, area.width) as usize)
        .collect();
    let mut previous = None;
    for y in rect.y..rect.y + rect.height {
        let start = y as usize * window_width + rect.x as usize;
        let end = start + rect.width as usize;
        if y < area.y || y >= area.y + area.height || columns.is_empty() {
            buffer[start..end].fill(0);
            continue;
        }
        let source = sample_pointer(y - area.y, fit.desktop.1, area.height) as usize * fit.desktop.0 as usize;
        // Enlarging a desktop often maps several consecutive rows to the
        // same pixels. Reuse only a span painted in this damage rectangle.
        if previous.replace(source) == Some(source) {
            buffer.copy_within(start - window_width..end - window_width, start);
            continue;
        }
        let row = &mut buffer[start..end];
        let source = &frame[source..source + fit.desktop.0 as usize];
        let (bar, rest) = row.split_at_mut((left - rect.x) as usize);
        let (picture, trailing) = rest.split_at_mut(columns.len());
        bar.fill(0);
        trailing.fill(0);
        for (pixel, column) in picture.iter_mut().zip(&columns) {
            *pixel = source[*column];
        }
    }
}

/// Horizontal weights depend only on the two picture widths. The row
/// storage is reusable too, but its contents are valid for one draw only.
#[derive(Default)]
struct Scaler {
    widths: (u32, u32),
    columns: Vec<(u16, u16, u32)>,
    top: FilteredRow,
    bottom: FilteredRow,
}

#[derive(Default)]
struct FilteredRow {
    source: Option<usize>,
    pixels: Vec<u32>,
}

impl FilteredRow {
    fn load(&mut self, index: usize, width: usize, frame: &[u32], columns: &[(u16, u16, u32)]) {
        if self.source == Some(index) {
            return;
        }
        self.source = Some(index);
        let row = &frame[index * width..(index + 1) * width];
        self.pixels.resize(columns.len(), 0);
        blend_columns(row, columns, &mut self.pixels);
    }
}

impl Scaler {
    /// Draw a fitted rectangle with bilinear filtering. Adjacent output
    /// lines often use the same source row, especially when enlarging.
    fn draw(&mut self, buffer: &mut [u32], stride: usize, frame: &[u32], fit: Fit, rect: Rect) {
        let area = fit.area;
        let (width, height) = fit.desktop;
        if self.widths != (area.width, width) {
            self.columns.clear();
            self.columns.extend((0..area.width).map(|x| {
                let (left, right, weight) = sample(x, area.width, width);
                // Both indices are bounded by the u16 desktop width.
                (left as u16, right as u16, weight)
            }));
            self.widths = (area.width, width);
        }
        self.top.source = None;
        self.bottom.source = None;
        let left = rect.x.max(area.x);
        let right = (rect.x + rect.width).min(area.x + area.width);
        for y in rect.y..rect.y + rect.height {
            let start = y as usize * stride + rect.x as usize;
            let row = &mut buffer[start..start + rect.width as usize];
            if y < area.y || y >= area.y + area.height || right <= left {
                row.fill(0);
                continue;
            }
            let columns = &self.columns[(left - area.x) as usize..(right - area.x) as usize];
            let (bar, rest) = row.split_at_mut((left - rect.x) as usize);
            let (picture, trailing) = rest.split_at_mut(columns.len());
            bar.fill(0);
            trailing.fill(0);
            if (area.width, area.height) == fit.desktop {
                // Only letterboxing is needed. Keep the 0RGB layout of blend.
                let start = (y - area.y) as usize * width as usize + (left - area.x) as usize;
                for (pixel, source) in picture.iter_mut().zip(&frame[start..]) {
                    *pixel = source & 0x00ff_ffff;
                }
                continue;
            }
            let (top, bottom, down) = sample(y - area.y, area.height, height);
            if self.bottom.source == Some(top) {
                std::mem::swap(&mut self.top, &mut self.bottom);
            }
            self.top.load(top, width as usize, frame, columns);
            if down == 0 {
                picture.copy_from_slice(&self.top.pixels);
                continue;
            }
            self.bottom.load(bottom, width as usize, frame, columns);
            blend_rows(&self.top.pixels, &self.bottom.pixels, down, picture);
        }
    }
}

/// The source pixels either side of the centre of output pixel `index` of `output`, when
/// `source` pixels are stretched over `output`, and the weight of the second (0-256).
fn sample(index: u32, output: u32, source: u32) -> (usize, usize, u32) {
    // Centre of the output pixel, in source pixels, in 1/256ths.
    let centre = (i64::from(index) * 2 + 1) * i64::from(source) * 128 / i64::from(output) - 128;
    let centre = centre.clamp(0, (i64::from(source) - 1) * 256);
    #[expect(clippy::as_conversions, reason = "clamped to the source size above")]
    let (first, weight) = ((centre >> 8) as usize, (centre & 0xFF) as u32);
    (first, (first + 1).min(source as usize - 1), weight)
}

/// Pixels [`blend_columns`] mixes at a time.
const LANES: usize = 8;

/// [`blend`] for a row of output pixels, each between two pixels of `row`.
///
/// The compiler turns the loop over single channels into vector instructions once the
/// scattered source pixels are gathered, which is about twice as fast as pixel by pixel.
fn blend_columns(row: &[u32], columns: &[(u16, u16, u32)], output: &mut [u32]) {
    let (groups, rest) = output.as_chunks_mut::<LANES>();
    let (group_columns, rest_columns) = columns.as_chunks::<LANES>();
    for (group, columns) in groups.iter_mut().zip(group_columns) {
        let mut a = [0; LANES];
        let mut b = [0; LANES];
        let mut weights = [[0; 4]; LANES];
        for (index, &(left, right, weight)) in columns.iter().enumerate() {
            a[index] = row[usize::from(left)] & 0x00FF_FFFF;
            b[index] = row[usize::from(right)] & 0x00FF_FFFF;
            // At most 256.
            weights[index] = [weight as u16; 4];
        }
        let (a, b): ([u8; 4 * LANES], [u8; 4 * LANES]) = (bytemuck::cast(a), bytemuck::cast(b));
        let weights: [u16; 4 * LANES] = bytemuck::cast(weights);
        let mut mixed = [0; 4 * LANES];
        for index in 0..mixed.len() {
            mixed[index] = blend_channel(a[index], b[index], weights[index]);
        }
        *group = bytemuck::cast(mixed);
    }
    for (pixel, &(left, right, weight)) in rest.iter_mut().zip(rest_columns) {
        *pixel = blend(row[usize::from(left)], row[usize::from(right)], weight);
    }
}

/// [`blend`] for two rows of `0x00RRGGBB` pixels with one weight. Vectorized like [`blend_columns`].
fn blend_rows(a: &[u32], b: &[u32], weight: u32, output: &mut [u32]) {
    let (a, b): (&[u8], &[u8]) = (bytemuck::cast_slice(a), bytemuck::cast_slice(b));
    let output: &mut [u8] = bytemuck::cast_slice_mut(output);
    for ((mixed, &a), &b) in output.iter_mut().zip(a).zip(b) {
        *mixed = blend_channel(a, b, weight as u16);
    }
}

fn blend_channel(a: u8, b: u8, weight: u16) -> u8 {
    // 255 * 256 fits in 16 bits.
    ((u16::from(a) * (256 - weight) + u16::from(b) * weight) >> 8) as u8
}

/// `a` and `b` mixed channel by channel, `weight` 256ths of the way to `b`.
fn blend(a: u32, b: u32, weight: u32) -> u32 {
    // Each weighted channel sum fits in 16 bits, so red and blue can be mixed
    // together without a carry crossing between their lanes.
    let inverse = 256 - weight;
    let red_blue = (((a & 0x00FF_00FF) * inverse + (b & 0x00FF_00FF) * weight) >> 8) & 0x00FF_00FF;
    let green = (((a & 0x0000_FF00) * inverse + (b & 0x0000_FF00) * weight) >> 8) & 0x0000_FF00;
    red_blue | green
}

#[cfg(test)]
mod tests {
    use winit::dpi::PhysicalSize;

    use super::{Damage, History, Layout, Plan, Rect, blit, blit_preview};

    fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
        Rect { x, y, width, height }
    }

    #[test]
    fn downscaling_keeps_every_edge_reachable_and_dragging_crosses_bars() {
        let fit = super::Fit::new(PhysicalSize::new(1280, 800), (1920, 1080)).expect("different dimensions");
        assert_eq!(fit.to_desktop((0.0, 40.0)), Some((0, 0)));
        assert_eq!(fit.to_desktop((1279.0, 759.0)), Some((1919, 1079)));
        assert_eq!(fit.to_desktop((1279.0, 760.0)), None);
        assert_eq!(fit.drag_position((-100.0, 900.0)), (0, 1079));
        assert_eq!(fit.drag_position((1400.0, 0.0)), (1919, 0));
        assert_eq!(fit.pointer(1919, 1079), (1279, 759));
        assert_eq!(fit.pointer(u16::MAX, u16::MAX), (1279, 759));
        for x in 0..1280 {
            let (rx, ry) = fit.to_desktop((f64::from(x), 400.0)).expect("inside the desktop");
            assert_eq!(fit.pointer(rx, ry), (x, 400));
        }
        let tiny = super::Fit::new(PhysicalSize::new(1, 1), (1920, 1080)).expect("different dimensions");
        assert_eq!(tiny.to_desktop((0.0, 0.0)), Some((0, 0)));
        assert_eq!(tiny.pointer(1919, 1079), (0, 0));
    }

    #[test]
    fn server_cursor_positions_use_the_same_scaled_pixels_as_local_input() {
        let fit = super::Fit::new(PhysicalSize::new(1500, 1200), (1024, 768)).expect("scaled");
        for (x, y) in [(0, 0), (456, 301), (1023, 767)] {
            let (px, py) = fit.pointer(x, y);
            assert_eq!(fit.to_desktop((f64::from(px), f64::from(py))), Some((x, y)));
        }
    }

    fn layout(width: u32, height: u32) -> Layout {
        Layout {
            window: PhysicalSize::new(width, height),
            desktop: (1280, 720),
        }
    }

    fn damage(rects: &[Rect]) -> Damage {
        rects.iter().copied().collect()
    }

    #[test]
    fn a_new_buffer_is_repainted_and_presented_whole() {
        let history = History::default();
        let plan = history.plan(0, layout(1280, 720), &[rect(10, 10, 5, 5)], false);
        assert_eq!(plan.copy.as_slice(), &[rect(0, 0, 1280, 720)]);
        assert_eq!(plan.present.as_slice(), &[rect(0, 0, 1280, 720)]);
    }

    #[test]
    fn the_buffer_just_presented_needs_only_what_changed() {
        let mut history = History::default();
        history.record(layout(1280, 720), damage(&[rect(0, 0, 1280, 720)]));
        let plan = history.plan(1, layout(1280, 720), &[rect(10, 10, 5, 5)], false);
        assert_eq!(
            plan,
            Plan {
                copy: damage(&[rect(10, 10, 5, 5)]),
                present: damage(&[rect(10, 10, 5, 5)]),
            }
        );
    }

    #[test]
    fn a_double_buffered_surface_also_catches_up_on_what_the_other_buffer_showed() {
        let mut history = History::default();
        history.record(layout(1280, 720), damage(&[rect(0, 0, 1280, 720)]));
        history.record(layout(1280, 720), damage(&[rect(100, 100, 10, 10)]));
        let plan = history.plan(2, layout(1280, 720), &[rect(10, 10, 5, 5)], false);
        assert_eq!(plan.copy.as_slice(), &[rect(100, 100, 10, 10), rect(10, 10, 5, 5)]);
        assert_eq!(plan.present.as_slice(), &[rect(10, 10, 5, 5)]);
    }

    #[test]
    fn a_buffer_older_than_the_history_is_repainted_whole() {
        let mut history = History::default();
        history.record(layout(1280, 720), damage(&[rect(0, 0, 1280, 720)]));
        let plan = history.plan(2, layout(1280, 720), &[rect(10, 10, 5, 5)], false);
        assert_eq!(plan.copy.as_slice(), &[rect(0, 0, 1280, 720)]);
    }

    #[test]
    fn a_buffer_last_presented_at_another_size_is_repainted_whole_whatever_its_age() {
        let mut history = History::default();
        history.record(layout(1280, 720), damage(&[rect(0, 0, 1280, 720)]));
        history.record(layout(1600, 900), damage(&[rect(0, 0, 1600, 900)]));
        let plan = history.plan(2, layout(1600, 900), &[], false);
        assert_eq!(plan.copy.as_slice(), &[rect(0, 0, 1600, 900)]);

        // The desktop changing size under an unchanged window counts too.
        let mut history = History::default();
        history.record(layout(1280, 720), damage(&[rect(0, 0, 1280, 720)]));
        let resized = Layout {
            desktop: (1024, 768),
            ..layout(1280, 720)
        };
        assert_eq!(
            history.plan(1, resized, &[], false).copy.as_slice(),
            &[rect(0, 0, 1280, 720)]
        );
    }

    #[test]
    fn a_coalesced_frame_callback_still_presents_local_changes_without_remote_damage() {
        let mut history = History::default();
        let screen = layout(1280, 720);
        history.record(screen, damage(&[rect(0, 0, 1280, 720)]));
        assert!(history.plan(1, screen, &[], false).present.is_empty());
        let bar = rect(430, 0, 420, 32);
        assert_eq!(history.plan(1, screen, &[bar], false).present.as_slice(), &[bar]);
        let moved = Layout {
            window: PhysicalSize::new(1440, 840),
            ..screen
        };
        assert_eq!(
            history.plan(1, moved, &[], false).present.as_slice(),
            &[rect(0, 0, 1440, 840)]
        );
        // Changing the filter invalidates the history without changing the dimensions.
        assert_eq!(
            History::default().plan(1, screen, &[], false).present.as_slice(),
            &[rect(0, 0, 1280, 720)]
        );
    }

    #[test]
    fn a_requested_repaint_presents_everything_but_copies_only_what_changed() {
        let mut history = History::default();
        history.record(layout(1280, 720), damage(&[rect(0, 0, 1280, 720)]));
        let plan = history.plan(1, layout(1280, 720), &[rect(500, 0, 300, 32)], true);
        assert_eq!(plan.copy.as_slice(), &[rect(500, 0, 300, 32)]);
        assert_eq!(plan.present.as_slice(), &[rect(0, 0, 1280, 720)]);
    }

    #[test]
    fn a_list_containing_the_whole_window_collapses_to_it() {
        let mut history = History::default();
        history.record(layout(1280, 720), damage(&[rect(0, 0, 1280, 720)]));
        let plan = history.plan(
            1,
            layout(1280, 720),
            &[rect(10, 10, 5, 5), rect(0, 0, 1280, 720)],
            false,
        );
        assert_eq!(plan.copy.as_slice(), &[rect(0, 0, 1280, 720)]);
        assert_eq!(plan.present.as_slice(), &[rect(0, 0, 1280, 720)]);
    }

    #[test]
    fn rectangles_are_clipped_to_the_window() {
        let window = PhysicalSize::new(100, 50);
        assert_eq!(rect(90, 40, 20, 20).clip(window), Some(rect(90, 40, 10, 10)));
        assert_eq!(rect(100, 0, 5, 5).clip(window), None);
        assert_eq!(rect(0, 0, 0, 5).clip(window), None);
        let inclusive = ironrdp::pdu::geometry::InclusiveRectangle {
            left: 3,
            top: 4,
            right: 3,
            bottom: 9,
        };
        assert_eq!(Rect::from(&inclusive), rect(3, 4, 1, 6));
    }

    #[test]
    fn blit_copies_the_rectangle_and_blacks_out_what_lies_beyond_the_frame() {
        // A 3x2 frame in a 4x3 window.
        let frame = [1, 2, 3, 4, 5, 6];
        let mut buffer = [9; 12];
        blit(&mut buffer, 4, &frame, (3, 2), rect(1, 0, 3, 3));
        assert_eq!(buffer, [9, 2, 3, 0, 9, 5, 6, 0, 9, 0, 0, 0]);

        // Only the rectangle is touched.
        let mut buffer = [9; 12];
        blit(&mut buffer, 4, &frame, (3, 2), rect(0, 1, 2, 1));
        assert_eq!(buffer, [9, 9, 9, 9, 4, 5, 9, 9, 9, 9, 9, 9]);

        // A window smaller than the frame clips it.
        let mut buffer = [9; 2];
        blit(&mut buffer, 2, &frame, (3, 2), rect(0, 0, 2, 1));
        assert_eq!(buffer, [1, 2]);
    }

    #[test]
    fn blit_clears_damage_entirely_inside_the_right_padding() {
        let frame = [1, 2, 3, 4, 5, 6];
        let mut buffer = [9; 15];
        blit(&mut buffer, 5, &frame, (3, 2), rect(4, 0, 1, 3));
        assert_eq!(buffer, [9, 9, 9, 9, 0, 9, 9, 9, 9, 0, 9, 9, 9, 9, 0]);
    }

    #[test]
    fn an_old_overlay_is_removed_when_a_buffer_returns() {
        let layout = Layout {
            window: PhysicalSize::new(4, 1),
            desktop: (4, 1),
        };
        let desktop = [1, 2, 3, 4];
        let overlay = rect(1, 0, 2, 1);
        let mut history = History::default();
        history.record(layout, damage(&[Rect::covering(layout.window)]));

        // The first buffer still contains the overlay; the second removed it.
        let mut first_buffer = [1, 9, 9, 4];
        history.record(layout, damage(&[overlay]));
        let plan = history.plan(2, layout, &[], false);
        for rect in plan.copy {
            blit(&mut first_buffer, 4, &desktop, (4, 1), rect);
        }
        assert_eq!(first_buffer, desktop);
        assert!(plan.present.is_empty());
    }
    use super::{Fit, Scaler, blend, sample};

    fn blit_scaled(buffer: &mut [u32], window_width: usize, frame: &[u32], fit: Fit, rect: Rect) {
        Scaler::default().draw(buffer, window_width, frame, fit, rect);
    }

    // Direct four-sample implementation, without any retained state.
    fn reference_scaled(buffer: &mut [u32], window_width: usize, frame: &[u32], fit: Fit, rect: Rect) {
        let (frame_width, frame_height) = fit.desktop;
        let area = fit.area;
        // Where each column samples the frame: the two neighbouring source columns and the
        // weight (0-256) of the right one; `None` over the bars.
        let columns: Vec<Option<(usize, usize, u32)>> = (rect.x..rect.x + rect.width)
            .map(|x| (x >= area.x && x < area.x + area.width).then(|| sample(x - area.x, area.width, frame_width)))
            .collect();
        for y in rect.y..rect.y + rect.height {
            let start = y as usize * window_width + rect.x as usize;
            let row = &mut buffer[start..start + rect.width as usize];
            if y < area.y || y >= area.y + area.height {
                row.fill(0);
                continue;
            }
            let (top, bottom, down) = sample(y - area.y, area.height, frame_height);
            let (top, bottom) = (
                &frame[top * frame_width as usize..],
                &frame[bottom * frame_width as usize..],
            );
            for (pixel, column) in row.iter_mut().zip(&columns) {
                *pixel = match *column {
                    Some((left, right, across)) => blend(
                        blend(top[left], top[right], across),
                        blend(bottom[left], bottom[right], across),
                        down,
                    ),
                    None => 0,
                };
            }
        }
    }

    #[test]
    fn cached_filter_matches_direct_samples_across_damage_and_resizes() {
        let mut scaler = Scaler::default();
        for desktop in [(9u16, 5u16), (1, 1), (1, 13), (21, 7), (11, 13)] {
            let mut frame = (0..u32::from(desktop.0) * u32::from(desktop.1))
                .map(|i| i.wrapping_mul(0x8a33_77d5))
                .collect::<Vec<_>>();
            for (width, height) in [
                (23, 33),
                (131, 29),
                (3, 7),
                (11, 9),
                (1, 2),
                (13, 19),
                (u32::from(desktop.0), u32::from(desktop.1) + 4),
                (u32::from(desktop.0) + 4, u32::from(desktop.1)),
            ] {
                let size = PhysicalSize::new(width, height);
                let Some(fit) = Fit::new(size, desktop) else { continue };
                let mut actual = vec![0x1f7f; (width * height) as usize];
                let mut expected = actual.clone();
                for damage in [
                    Rect::covering(size),
                    rect(0, 0, 1, height),
                    rect(0, 1, width, height - 1),
                    rect(width / 2, height / 2, width - width / 2, height - height / 2),
                    rect(width - 1, height - 1, 1, 1),
                ] {
                    for pixel in &mut frame {
                        *pixel = pixel.rotate_left(3) ^ 0x77_a2_03;
                    }
                    reference_scaled(&mut expected, width as usize, &frame, fit, damage);
                    scaler.draw(&mut actual, width as usize, &frame, fit, damage);
                    assert_eq!(actual, expected, "{size:?}, {desktop:?}, {damage:?}");
                }
            }
        }
    }

    #[test]
    fn grouped_filtering_matches_direct_samples_for_every_width() {
        let mut scaler = Scaler::default();
        let mut seed = 1u32;
        for desktop_width in 1..=40u16 {
            let desktop = (desktop_width, 6);
            let frame: Vec<u32> = (0..u32::from(desktop_width) * 6)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    seed
                })
                .collect();
            for width in 1..=60 {
                // Shorter and taller than the desktop, whichever side the bars end up on.
                for height in [4, 11] {
                    let size = PhysicalSize::new(width, height);
                    let Some(fit) = Fit::new(size, desktop) else { continue };
                    let mut actual = vec![0x1f7f; (width * height) as usize];
                    let mut expected = actual.clone();
                    for damage in [
                        Rect::covering(size),
                        rect(width / 3, 1, width - width / 3, 2),
                        rect(0, 1, width.div_ceil(2), 3),
                    ] {
                        reference_scaled(&mut expected, width as usize, &frame, fit, damage);
                        scaler.draw(&mut actual, width as usize, &frame, fit, damage);
                        assert_eq!(actual, expected, "{size:?}, {desktop:?}, {damage:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn one_padding_column_uses_the_direct_copy_and_keeps_rows_aligned() {
        let desktop = (4, 2);
        let size = PhysicalSize::new(5, 2);
        assert_eq!(Fit::new(size, desktop), None);
        let mut buffer = [u32::MAX; 10];
        blit(&mut buffer, 5, &[1, 2, 3, 4, 5, 6, 7, 8], (4, 2), Rect::covering(size));
        assert_eq!(buffer, [1, 2, 3, 4, 0, 5, 6, 7, 8, 0]);
        blit(&mut buffer, 5, &[0, 0, 0, 0, 0, 0, 0, 9], (4, 2), rect(3, 1, 2, 1));
        assert_eq!(buffer, [1, 2, 3, 4, 0, 5, 6, 7, 9, 0]);

        // Two extra columns centre the picture. A shorter window has to shrink it.
        let centred = Fit::new(PhysicalSize::new(6, 2), desktop).expect("left padding");
        assert_eq!(centred.area, rect(1, 0, 4, 2));
        let smaller = Fit::new(PhysicalSize::new(5, 1), desktop).expect("scaled down");
        assert_eq!(smaller.area, rect(1, 0, 2, 1));
    }

    #[test]
    fn a_wide_desktop_in_a_squarer_window_gets_bars_above_and_below() {
        let fit = Fit::new(PhysicalSize::new(1600, 1200), (1920, 1080)).expect("the sizes differ");
        assert_eq!(fit.area, rect(0, 150, 1600, 900));
        let fit = Fit::new(PhysicalSize::new(3000, 1080), (1920, 1080)).expect("the sizes differ");
        assert_eq!(fit.area, rect(540, 0, 1920, 1080));
        assert_eq!(
            Fit::new(PhysicalSize::new(1920, 1080), (1920, 1080)),
            None,
            "1:1 needs no scaling"
        );
    }

    #[test]
    fn pointer_positions_map_back_onto_the_desktop_and_not_from_the_bars() {
        let fit = Fit::new(PhysicalSize::new(1600, 1200), (1920, 1080)).expect("the sizes differ");
        assert_eq!(fit.to_desktop((0.0, 150.0)), Some((0, 0)));
        assert_eq!(fit.to_desktop((800.0, 600.0)), Some((960, 540)));
        assert_eq!(fit.to_desktop((1599.9, 1049.9)), Some((1919, 1079)));
        assert_eq!(fit.to_desktop((800.0, 100.0)), None);
        assert_eq!(fit.to_desktop((800.0, 1100.0)), None);
    }

    #[test]
    fn a_desktop_change_repaints_the_window_area_it_scales_to() {
        let fit = Fit::new(PhysicalSize::new(960, 540), (1920, 1080)).expect("the sizes differ");
        assert_eq!(fit.to_window(rect(100, 100, 10, 10)), rect(49, 49, 7, 7));
        // Never past the picture.
        assert_eq!(fit.to_window(rect(1910, 1070, 10, 10)), rect(954, 534, 6, 6));
    }

    #[test]
    fn drag_preview_and_pointer_agree_in_both_directions_including_bars_and_partial_damage() {
        let frame: Vec<u32> = (1..=24).collect();
        for size in [
            PhysicalSize::new(13, 9),
            PhysicalSize::new(3, 8),
            PhysicalSize::new(10, 3),
        ] {
            let fit = Fit::new(size, (6, 4)).expect("resized");
            let mut buffer = vec![u32::MAX; (size.width * size.height) as usize];
            for x in 0..size.width {
                blit_preview(
                    &mut buffer,
                    size.width as usize,
                    &frame,
                    fit,
                    rect(x, 0, 1, size.height),
                );
                for y in 0..size.height {
                    let expected = fit
                        .to_desktop((f64::from(x), f64::from(y)))
                        .map_or(0, |(x, y)| frame[usize::from(y) * 6 + usize::from(x)]);
                    assert_eq!(buffer[(y * size.width + x) as usize], expected);
                }
            }
        }
    }

    #[test]
    fn repeated_preview_rows_never_copy_stale_pixels_above_or_outside_damage() {
        let size = PhysicalSize::new(16, 12);
        let fit = Fit::new(size, (2, 2)).expect("enlarged desktop");
        let frame = [1, 2, 3, 4];
        let mut buffer = [99; 16 * 12];
        blit_preview(&mut buffer, 16, &frame, fit, rect(1, 2, 11, 7));
        for (i, pixel) in buffer.iter().enumerate() {
            let (x, y) = (i % 16, i / 16);
            let want = if (1..12).contains(&x) && (2..9).contains(&y) {
                fit.to_desktop((x as f64, y as f64))
                    .map_or(0, |(u, v)| frame[usize::from(v) * 2 + usize::from(u)])
            } else {
                99
            };
            assert_eq!(*pixel, want, "pixel at {x}, {y}");
        }
    }

    #[test]
    fn scaling_draws_the_picture_blended_inside_its_bars() {
        // A 2x1 desktop, black and white, drawn into a 4x4 window: bars of one row above
        // and below, and a blend between the two columns.
        let fit = Fit::new(PhysicalSize::new(4, 4), (2, 1)).expect("the sizes differ");
        assert_eq!(fit.area, rect(0, 1, 4, 2));
        let frame = [0x00_00_00, 0xFF_FF_FF];
        let mut buffer = vec![0x12_34_56; 16];
        blit_scaled(&mut buffer, 4, &frame, fit, rect(0, 0, 4, 4));
        assert_eq!(&buffer[0..4], &[0; 4], "top bar");
        assert_eq!(&buffer[12..16], &[0; 4], "bottom bar");
        let row = &buffer[4..8];
        assert_eq!(row[0], 0, "the left edge is the black pixel");
        assert_eq!(row[3], 0xFF_FF_FF, "the right edge is the white one");
        assert!(row[1] > 0 && row[1] < row[2] && row[2] < 0xFF_FF_FF, "blended between");
        assert_eq!(&buffer[8..12], row, "both picture rows alike");
    }

    #[test]
    fn partial_upscaled_repaints_match_a_complete_repaint() {
        let desktop = (5, 3);
        for size in [
            PhysicalSize::new(8, 5),
            PhysicalSize::new(20, 12),
            PhysicalSize::new(31, 19),
        ] {
            let fit = Fit::new(size, desktop).expect("the desktop is scaled");
            let whole = Rect::covering(size);
            let mut frame = vec![0; 15];
            for index in 0..frame.len() {
                let mut partial = vec![0; (size.width * size.height) as usize];
                blit_scaled(&mut partial, size.width as usize, &frame, fit, whole);
                frame[index] = 0xFF_FF_FF;
                let dirty = rect(index as u32 % 5, index as u32 / 5, 1, 1);
                blit_scaled(&mut partial, size.width as usize, &frame, fit, fit.to_window(dirty));
                let mut complete = vec![0; partial.len()];
                blit_scaled(&mut complete, size.width as usize, &frame, fit, whole);
                assert_eq!(partial, complete, "source pixel {index}, window {size:?}");
                frame[index] = 0;
            }
        }
    }

    #[test]
    fn packed_color_blending_matches_each_independent_channel() {
        let colors = [0, 0xFF_FF_FF, 0xFF_00_FF, 0x00_FF_00, 0x12_34_56, 0xAB_CD_EF];
        for a in colors {
            for b in colors {
                for weight in 0..=256 {
                    let channel = |shift: u32| {
                        ((((a >> shift) & 0xFF) * (256 - weight) + ((b >> shift) & 0xFF) * weight) >> 8) << shift
                    };
                    assert_eq!(super::blend(a, b, weight), channel(16) | channel(8) | channel(0));
                }
            }
        }
    }

    #[test]
    fn scale_cache_tracks_dirty_pixels_and_rebuilds_after_resize() {
        let mut cache = super::FrameCache::default();
        cache.update(&[1, 2, 3, 4], (2, 2), &[]);
        cache.update(&[1, 8, 3, 9], (2, 2), &[rect(1, 0, 1, 2)]);
        assert_eq!(cache.pixels(), &[1, 8, 3, 9]);
        cache.update(&[10, 11, 12], (3, 1), &[]);
        assert_eq!(cache.pixels(), &[10, 11, 12]);
    }

    #[test]
    fn overlapping_damage_is_copied_and_dimmed_once() {
        let size = PhysicalSize::new(8, 4);
        let layout = Layout {
            window: size,
            desktop: (8, 4),
        };
        let mut history = History::default();
        history.record(layout, damage(&[Rect::covering(size)]));
        let plan = history.plan(
            1,
            layout,
            &[rect(1, 1, 4, 2), rect(3, 1, 4, 2), rect(1, 1, 4, 2)],
            false,
        );
        let mut pixels = vec![0xFF_FF_FF; 32];
        for rect in plan.copy {
            crate::drawing::dim_rect(&mut pixels, 8, rect);
        }
        for y in 0..4 {
            for x in 0..8 {
                let expected = if (1..3).contains(&y) && (1..7).contains(&x) {
                    0x94_94_94
                } else {
                    0xFF_FF_FF
                };
                assert_eq!(pixels[y * 8 + x], expected);
            }
        }
    }
}
