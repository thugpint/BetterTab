//! Works out where everything goes and paints it. Nothing here outlives one repaint.

use std::{ffi::c_void, ptr, slice};

use windows::{
    Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*},
    core::{HSTRING, Result, w},
};

use crate::session::{Selection, Session};

type Rgb = u32;
const PANEL: Rgb = 0x20242D;
const HIGHLIGHT: Rgb = 0x31425A;
const ACCENT: Rgb = 0x7FB0FF;
const BADGE: Rgb = 0x3F6FD8;
const TEXT: Rgb = 0xF4F6FA;
const DIVIDER: Rgb = 0x3A404C;

// Sizes for a 100% scale monitor.
const TILE_W: f32 = 112.0;
const TILE_H: f32 = 108.0;
const TILE_GAP: f32 = 6.0;
const PAD: f32 = 20.0;
const ICON: f32 = 52.0;
const FOOTER_H: f32 = 46.0;
const LIST_W: f32 = 440.0;
const LIST_GAP: f32 = 8.0;
const LIST_PAD: f32 = 8.0;
const ROW_H: f32 = 44.0;
const SHADOW: f32 = 24.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    fn inset(&self, by: f32) -> Self {
        Self { x: self.x + by, y: self.y + by, w: self.w - 2.0 * by, h: self.h - 2.0 * by }
    }

    /// Distance from the edge of this rectangle with rounded corners, negative inside.
    fn distance(&self, radius: f32, x: f32, y: f32) -> f32 {
        let dx = (x - self.x - self.w / 2.0).abs() - self.w / 2.0 + radius;
        let dy = (y - self.y - self.h / 2.0).abs() - self.h / 2.0 + radius;
        dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius
    }
}

/// What the mouse is over. `window` is `None` on an icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    pub app: usize,
    pub window: Option<usize>,
}

/// Positions in pixels, relative to the top left of the overlay window.
pub struct Layout {
    origin: POINT,
    size: SIZE,
    scale: f32,
    panel: Rect,
    tiles: Vec<Rect>,
    /// The title line, shown when the highlighted app has a single window.
    footer: Option<Rect>,
    /// The window list, shown when it has several.
    list: Option<List>,
}

struct List {
    app: usize,
    panel: Rect,
    first: usize,
    rows: Vec<Rect>,
}

impl Layout {
    /// `counts` is the number of windows of each app, `first_row` where the list was scrolled to,
    /// and `area` the monitor's work area.
    pub fn new(counts: &[usize], selected: Selection, first_row: usize, area: RECT, dpi: u32) -> Self {
        let (area_w, area_h) = ((area.right - area.left) as f32, (area.bottom - area.top) as f32);
        let apps = counts.len() as f32;
        let full = apps * (TILE_W + TILE_GAP) - TILE_GAP + 2.0 * PAD;
        // ponytail: one row that shrinks to fit. Wrap to a second row if 25+ apps gets hard to read.
        let scale = (dpi as f32 / 96.0).min(area_w * 0.94 / full);
        let s = |v: f32| v * scale;

        let panel_w = s(full).max(s(LIST_W + 2.0 * PAD)).round();
        let single = counts[selected.app] == 1;
        let row_h = s(TILE_H + 2.0 * PAD).round();
        let screen_x = ((area_w - panel_w) / 2.0).floor();
        let screen_y = (area_h * 0.32).floor();
        let margin = s(SHADOW).ceil();

        let panel = Rect {
            x: margin,
            y: margin,
            w: panel_w,
            h: if single { row_h + s(FOOTER_H).round() } else { row_h },
        };
        let first_x = panel.x + (panel_w - s(full)) / 2.0 + s(PAD);
        let tiles: Vec<Rect> = (0..counts.len())
            .map(|i| Rect {
                x: (first_x + i as f32 * s(TILE_W + TILE_GAP)).round(),
                y: panel.y + s(PAD).round(),
                w: s(TILE_W).round(),
                h: s(TILE_H).round(),
            })
            .collect();
        let footer = single.then(|| Rect {
            x: panel.x + s(PAD),
            y: panel.y + row_h,
            w: panel.w - 2.0 * s(PAD),
            h: panel.h - row_h,
        });
        let list = (!single).then(|| {
            let tile = tiles[selected.app];
            let y = panel.y + panel.h + s(LIST_GAP).round();
            let room = area_h - screen_y - (y - margin) - 2.0 * s(LIST_PAD) - margin;
            let fit = ((room / s(ROW_H)) as usize).clamp(1, counts[selected.app]);
            // Scroll only as far as needed, so rows stay put under the mouse.
            let first = first_row
                .clamp((selected.window + 1).saturating_sub(fit), selected.window)
                .min(counts[selected.app] - fit);
            let w = s(LIST_W).round();
            let x = (tile.x + (tile.w - w) / 2.0).clamp(panel.x, panel.x + panel.w - w).round();
            let rows = (0..fit)
                .map(|i| Rect {
                    x: x + s(LIST_PAD).round(),
                    y: (y + s(LIST_PAD) + i as f32 * s(ROW_H)).round(),
                    w: w - 2.0 * s(LIST_PAD).round(),
                    h: s(ROW_H).round(),
                })
                .collect();
            let h = (fit as f32 * s(ROW_H) + 2.0 * s(LIST_PAD)).round();
            List { app: selected.app, panel: Rect { x, y, w, h }, first, rows }
        });

        let bottom = list.as_ref().map_or(panel.y + panel.h, |l| l.panel.y + l.panel.h);
        Self {
            origin: POINT {
                x: area.left + (screen_x - margin) as i32,
                y: area.top + (screen_y - margin) as i32,
            },
            size: SIZE { cx: (panel_w + 2.0 * margin) as i32, cy: (bottom + margin) as i32 },
            scale,
            panel,
            tiles,
            footer,
            list,
        }
    }

    /// Where the list of `app` is scrolled to, if it is the one showing.
    pub fn first_row(&self, app: usize) -> usize {
        self.list.as_ref().filter(|list| list.app == app).map_or(0, |list| list.first)
    }

    pub fn icon_size(&self) -> i32 {
        (ICON * self.scale).round() as i32
    }

    pub fn hit(&self, x: i32, y: i32) -> Option<Hit> {
        let on = |r: &Rect| r.contains(x as f32, y as f32);
        let row = self.list.as_ref().and_then(|l| {
            l.rows.iter().position(on).map(|i| Hit { app: l.app, window: Some(l.first + i) })
        });
        row.or_else(|| self.tiles.iter().position(on).map(|app| Hit { app, window: None }))
    }
}

/// A block of whole pixels. Empty when `right <= left` or `bottom <= top`.
#[derive(Clone, Copy, Default)]
struct Span {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl Span {
    /// Every pixel `area` touches that exists on `surface`.
    fn around(area: Rect, surface: &Surface) -> Self {
        Self {
            left: (area.x.floor() as i32).max(0),
            top: (area.y.floor() as i32).max(0),
            right: ((area.x + area.w).ceil() as i32).min(surface.width),
            bottom: ((area.y + area.h).ceil() as i32).min(surface.height),
        }
    }

    /// The pixels between the corners of a rounded rectangle, all fully covered by it.
    fn inside(rect: Rect, radius: f32) -> Self {
        let left = (rect.x + radius).ceil() as i32 + 1;
        let top = rect.y.ceil() as i32 + 1;
        Self {
            left,
            top,
            right: ((rect.x + rect.w - radius).floor() as i32 - 1).max(left),
            bottom: ((rect.y + rect.h).floor() as i32 - 1).max(top),
        }
    }
}

/// A memory DC with a 32 bit bitmap whose pixels can be written directly.
struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    pixels: *mut u32,
    width: i32,
    height: i32,
}

impl Surface {
    fn new(width: i32, height: i32) -> Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = ptr::null_mut();
        unsafe {
            let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let dc = CreateCompatibleDC(None);
            SelectObject(dc, bitmap.into());
            Ok(Self { dc, bitmap, pixels: bits.cast(), width, height })
        }
    }

    fn pixels(&mut self) -> &mut [u32] {
        // SAFETY: the bitmap is width * height pixels of 32 bits and lives as long as self.
        unsafe { slice::from_raw_parts_mut(self.pixels, (self.width * self.height) as usize) }
    }

    /// Blends `color` into `area`, except inside `hole`, by the `coverage` of each pixel center.
    fn blend(&mut self, area: Rect, hole: Span, color: Rgb, coverage: impl Fn(f32, f32) -> f32) {
        let width = self.width;
        let all = Span::around(area, self);
        let pixels = self.pixels();
        for y in all.top..all.bottom {
            let skip = if (hole.top..hole.bottom).contains(&y) { hole.left..hole.right } else { 0..0 };
            let mut x = all.left;
            while x < all.right {
                if skip.contains(&x) {
                    x = skip.end;
                    continue;
                }
                let alpha = (coverage(x as f32 + 0.5, y as f32 + 0.5).clamp(0.0, 1.0) * 255.0) as u32;
                if alpha > 0 {
                    let pixel = &mut pixels[(y * width + x) as usize];
                    *pixel = over(premultiply(color, alpha), *pixel);
                }
                x += 1;
            }
        }
    }

    /// Only the edges need the rounded corner math, so the flat middle is written directly.
    fn fill(&mut self, rect: Rect, radius: f32, color: Rgb) {
        let middle = Span::inside(rect, radius);
        self.blend(rect, middle, color, |x, y| 0.5 - rect.distance(radius, x, y));
        let width = self.width;
        let pixels = self.pixels();
        for y in middle.top..middle.bottom {
            let row = (y * width) as usize;
            pixels[row + middle.left as usize..row + middle.right as usize].fill(0xFF << 24 | color);
        }
    }

    fn panel(&mut self, rect: Rect, radius: f32, shadow: f32) {
        self.blend(rect.inset(-shadow), Span::inside(rect, radius), 0, |x, y| {
            let fade = 1.0 - rect.distance(radius, x, y).max(0.0) / shadow;
            0.35 * fade.max(0.0).powi(2)
        });
        self.fill(rect, radius, DIVIDER);
        self.fill(rect.inset(1.0), radius - 1.0, PANEL);
    }

    fn highlight(&mut self, rect: Rect, radius: f32, scale: f32) {
        let border = (1.5 * scale).max(1.0);
        self.fill(rect, radius, ACCENT);
        self.fill(rect.inset(border), radius - border, HIGHLIGHT);
    }

    fn icon(&mut self, x: i32, y: i32, size: i32, icon: &[u32]) {
        let width = self.width;
        let pixels = self.pixels();
        for (row, line) in icon.chunks_exact(size as usize).enumerate() {
            let start = ((y + row as i32) * width + x) as usize;
            for (pixel, &source) in pixels[start..start + size as usize].iter_mut().zip(line) {
                *pixel = over(source, *pixel);
            }
        }
    }

    /// GDI draws text without alpha, so it draws on `mask` and the result is used as coverage.
    fn text(
        &mut self,
        mask: &mut Surface,
        text: &str,
        rect: Rect,
        font: HFONT,
        align: DRAW_TEXT_FORMAT,
    ) {
        let (w, h) = ((rect.w as i32).min(mask.width), (rect.h as i32).min(mask.height));
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut bounds = RECT { left: 0, top: 0, right: w, bottom: h };
        mask.pixels().fill(0);
        unsafe {
            let old = SelectObject(mask.dc, font.into());
            SetBkMode(mask.dc, TRANSPARENT);
            SetTextColor(mask.dc, COLORREF(0xFFFFFF));
            let format = align | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX;
            DrawTextW(mask.dc, &mut wide, &mut bounds, format);
            let _ = GdiFlush();
            SelectObject(mask.dc, old);
        }
        let (left, top, mask_width) = (rect.x.floor(), rect.y.floor(), mask.width);
        let coverage = mask.pixels();
        let area = Rect { x: left, y: top, w: w as f32, h: h as f32 };
        self.blend(area, Span::default(), TEXT, |x, y| {
            let index = (y - top) as i32 * mask_width + (x - left) as i32;
            (coverage[index as usize] >> 8 & 0xFF) as f32 / 255.0
        });
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bitmap.into());
        }
    }
}

struct Font(HFONT);

impl Font {
    fn new(px: f32, weight: FONT_WEIGHT) -> Self {
        Self(unsafe {
            CreateFontW(
                -px.round() as i32,
                0,
                0,
                0,
                weight.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                0,
                w!("Segoe UI"),
            )
        })
    }
}

impl Drop for Font {
    fn drop(&mut self) {
        let _ = unsafe { DeleteObject(self.0.into()) };
    }
}

pub fn premultiply(color: Rgb, alpha: u32) -> u32 {
    let channel = |shift: u32| ((color >> shift & 0xFF) * alpha / 255) << shift;
    alpha << 24 | channel(16) | channel(8) | channel(0)
}

/// Draws one premultiplied pixel over another.
fn over(source: u32, target: u32) -> u32 {
    let keep = 255 - (source >> 24);
    let channel = |shift: u32| {
        ((source >> shift & 0xFF) + (target >> shift & 0xFF) * keep / 255).min(255) << shift
    };
    channel(24) | channel(16) | channel(8) | channel(0)
}

pub fn paint(hwnd: HWND, session: &Session, layout: &Layout) -> Result<()> {
    let s = |v: f32| v * layout.scale;
    let mut canvas = Surface::new(layout.size.cx, layout.size.cy)?;
    let mask =
        &mut Surface::new(layout.panel.w.max(s(LIST_W)) as i32, s(ROW_H).max(s(FOOTER_H)) as i32)?;
    let label = Font::new(s(14.0), FW_NORMAL);
    let small = Font::new(s(11.5), FW_SEMIBOLD);

    canvas.panel(layout.panel, s(20.0), s(SHADOW));
    let selected = session.selected;
    canvas.highlight(layout.tiles[selected.app], s(14.0), layout.scale);
    for (app, tile) in session.apps.iter().zip(&layout.tiles) {
        let size = layout.icon_size();
        let icon = app.info.icon(size);
        let (x, y) = ((tile.x + (tile.w - size as f32) / 2.0) as i32, (tile.y + s(14.0)) as i32);
        canvas.icon(x, y, size, &icon.pixels);
        let name = Rect { x: tile.x + s(6.0), y: tile.y + s(72.0), w: tile.w - s(12.0), h: s(26.0) };
        canvas.text(mask, &app.name, name, label.0, DT_CENTER);
        if app.windows.len() > 1 {
            let d = s(21.0).round();
            let badge = Rect { x: (x + size) as f32 - d * 0.6, y: y as f32 - d * 0.35, w: d, h: d };
            canvas.fill(badge, d / 2.0, BADGE);
            canvas.text(mask, &app.windows.len().to_string(), badge, small.0, DT_CENTER);
        }
    }
    if let Some(footer) = layout.footer {
        canvas.fill(Rect { y: footer.y.floor(), h: 1.0, ..footer }, 0.0, DIVIDER);
        canvas.text(mask, &session.window().title, footer, label.0, DT_CENTER);
    }
    if let Some(list) = &layout.list {
        canvas.panel(list.panel, s(16.0), s(SHADOW));
        let windows = session.apps[list.app].windows.iter().enumerate().skip(list.first);
        for ((index, window), row) in windows.zip(&list.rows) {
            if index == selected.window {
                canvas.highlight(*row, s(11.0), layout.scale);
            }
            let line = Rect { x: row.x + s(16.0), w: row.w - s(32.0), ..*row };
            canvas.text(mask, &window.title, line, label.0, DT_LEFT);
        }
    }
    present(hwnd, Some(layout.origin), &canvas)
}

/// Replaces the overlay with one clear pixel, which also frees the copy Windows keeps.
pub fn clear(hwnd: HWND) -> Result<()> {
    present(hwnd, None, &Surface::new(1, 1)?)
}

fn present(hwnd: HWND, origin: Option<POINT>, canvas: &Surface) -> Result<()> {
    let size = SIZE { cx: canvas.width, cy: canvas.height };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
        ..Default::default()
    };
    let origin = origin.as_ref().map(ptr::from_ref);
    let (dc, start) = (Some(canvas.dc), POINT::default());
    unsafe {
        UpdateLayeredWindow(
            hwnd,
            None,
            origin,
            Some(&size),
            dc,
            Some(&start),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        )
    }
}

/// What a screen reader should say for the current highlight.
pub fn spoken(session: &Session) -> HSTRING {
    let app = &session.apps[session.selected.app];
    HSTRING::from(format!("{}, {}", app.name, session.window().title))
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: RECT = RECT { left: 1920, top: -630, right: 1920 + 2560, bottom: -630 + 1400 };

    fn layout(counts: &[usize], app: usize, window: usize) -> Layout {
        Layout::new(counts, Selection { app, window }, 0, AREA, 96)
    }

    #[test]
    fn mouse_finds_icons_and_only_the_open_list() {
        let l = layout(&[1, 4, 1], 1, 0);
        let middle = |r: Rect| ((r.x + r.w / 2.0) as i32, (r.y + r.h / 2.0) as i32);
        let (x, y) = middle(l.tiles[2]);
        assert_eq!(l.hit(x, y), Some(Hit { app: 2, window: None }));
        let (x, y) = middle(l.list.as_ref().unwrap().rows[3]);
        assert_eq!(l.hit(x, y), Some(Hit { app: 1, window: Some(3) }));
        assert_eq!(layout(&[1, 4, 1], 0, 0).hit(x, y), None);
        assert_eq!(l.hit(0, 0), None);
    }

    #[test]
    fn icons_do_not_move_when_the_highlight_does() {
        assert_eq!(layout(&[1, 4, 1], 0, 0).tiles, layout(&[1, 4, 1], 1, 2).tiles);
    }

    #[test]
    fn everything_fits_the_monitor() {
        for (counts, app, window) in [(vec![1], 0, 0), (vec![1; 40], 39, 0), (vec![60, 1], 0, 59)] {
            let l = layout(&counts, app, window);
            assert!(l.origin.x >= AREA.left && l.origin.x + l.size.cx <= AREA.right, "{counts:?}");
            assert!(l.origin.y >= AREA.top && l.origin.y + l.size.cy <= AREA.bottom, "{counts:?}");
        }
    }

    #[test]
    fn a_long_list_scrolls_to_the_highlight() {
        let l = layout(&[60], 0, 59).list.unwrap();
        assert_eq!(l.first + l.rows.len(), 60);
    }

    #[test]
    fn a_scrolled_list_stays_put_while_the_highlight_is_in_view() {
        let first = |window, first_row| {
            Layout::new(&[60], Selection { app: 0, window }, first_row, AREA, 96).first_row(0)
        };
        assert_eq!(first(30, 30), 30);
        assert_eq!(first(31, 30), 30);
        assert_eq!(first(29, 30), 29);
    }
}
