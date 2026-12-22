//! Works out where everything goes and paints it. The pixels are kept only while the switcher is
//! open, so that moving the highlight redraws two icons or rows and not the whole panel.

use std::{ffi::c_void, ptr, slice};

use windows::{
    Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*},
    core::{HSTRING, PCWSTR, Result, w},
};

use crate::session::{Selection, Session};

type Rgb = u32;
const PANEL: Rgb = 0x20242D;
const HIGHLIGHT: Rgb = 0x31425A;
const ACCENT: Rgb = 0x7FB0FF;
const BADGE: Rgb = 0x3F6FD8;
const TEXT: Rgb = 0xF4F6FA;
const DIVIDER: Rgb = 0x3A404C;
const FAINT: Rgb = 0x7D8698;
const DANGER: Rgb = 0xC93C3C;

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
const CLOSE: f32 = 20.0;
/// From a close button to the corner of its icon tile, and to the edges of its list row.
const TILE_CLOSE_INSET: f32 = 3.0;
const ROW_CLOSE_INSET: f32 = (ROW_H - CLOSE) / 2.0;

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

    /// How far a point is past the straight part of each side, given corners of `radius`.
    fn past_straight(&self, radius: f32, x: f32, y: f32) -> (f32, f32) {
        (
            (x - self.x - self.w / 2.0).abs() - self.w / 2.0 + radius,
            (y - self.y - self.h / 2.0).abs() - self.h / 2.0 + radius,
        )
    }

    /// Distance from the edge of this rectangle with rounded corners, negative inside.
    fn distance(&self, radius: f32, x: f32, y: f32) -> f32 {
        let (dx, dy) = self.past_straight(radius, x, y);
        // `hypot` guards against overflow that pixel positions cannot cause, and is far slower.
        let (out_x, out_y) = (dx.max(0.0), dy.max(0.0));
        (out_x * out_x + out_y * out_y).sqrt() + dx.max(dy).min(0.0) - radius
    }
}

/// What the mouse is over. `window` is `None` on an icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    pub app: usize,
    pub window: Option<usize>,
    /// On the close button of that icon or window.
    pub close: bool,
}

/// Positions in pixels, relative to the top left of the overlay window. Two equal layouts of one
/// session differ on screen only in what is highlighted.
#[derive(PartialEq)]
pub struct Layout {
    counts: Vec<usize>,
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

#[derive(PartialEq)]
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
            counts: counts.to_vec(),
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
            let i = l.rows.iter().position(on)?;
            let close = on(&self.close_button(l.rows[i], ROW_CLOSE_INSET));
            Some(Hit { app: l.app, window: Some(l.first + i), close })
        });
        row.or_else(|| {
            let app = self.tiles.iter().position(on)?;
            let close = on(&self.close_button(self.tiles[app], TILE_CLOSE_INSET));
            Some(Hit { app, window: None, close })
        })
    }

    /// The close button at `mouse`, in screen pixels, if it belongs to what is highlighted.
    pub fn hot(&self, selected: Selection, mouse: POINT) -> Option<Hit> {
        self.hit(mouse.x - self.origin.x, mouse.y - self.origin.y).filter(|hit| {
            hit.close && hit.app == selected.app && hit.window.is_none_or(|w| w == selected.window)
        })
    }

    fn close_button(&self, area: Rect, inset: f32) -> Rect {
        let (size, inset) = ((CLOSE * self.scale).round(), (inset * self.scale).round());
        Rect { x: area.x + area.w - inset - size, y: area.y + inset, w: size, h: size }
    }
}

/// A block of whole pixels.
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

    /// Blends a rounded rectangle in `color`. `coverage` turns the distance from its edge into
    /// opacity, up to `reach` pixels outside, and must be constant from one pixel inside.
    fn shape(&mut self, rect: Rect, radius: f32, reach: f32, color: Rgb, coverage: impl Fn(f32) -> f32) {
        let area = Span::around(rect.inset(-reach), self);
        let source = |x: i32, y: i32| {
            let distance = rect.distance(radius, x as f32 + 0.5, y as f32 + 0.5);
            premultiply(color, (coverage(distance).clamp(0.0, 1.0) * 255.0) as u32)
        };
        // Between the corners every pixel of a row is the same, so it is worked out once.
        let left = ((rect.x + radius).ceil() as i32 + 1).clamp(area.left, area.right);
        let right = ((rect.x + rect.w - radius).floor() as i32 - 1).clamp(left, area.right);
        let mut sides: Vec<(i32, u32)> = Vec::new();
        let mut middle = 0;
        // The same goes for whole rows between the corners.
        let mut reusable = false;
        let width = self.width;
        let pixels = self.pixels();
        for y in area.top..area.bottom {
            let straight = rect.past_straight(radius, 0.0, y as f32 + 0.5).1 <= -1.0;
            if !(straight && reusable) {
                sides.clear();
                let columns = (area.left..left).chain(right..area.right);
                sides.extend(columns.map(|x| (x, source(x, y))).filter(|(_, pixel)| pixel >> 24 > 0));
                middle = if left < right { source((left + right) / 2, y) } else { 0 };
                reusable = straight;
            }
            let start = (y * width) as usize;
            let row = &mut pixels[start..start + width as usize];
            for &(x, source) in &sides {
                row[x as usize] = over(source, row[x as usize]);
            }
            let run = &mut row[left as usize..right as usize];
            match middle >> 24 {
                0 => {}
                255 => run.fill(middle),
                _ => run.iter_mut().for_each(|pixel| *pixel = over(middle, *pixel)),
            }
        }
    }

    fn fill(&mut self, rect: Rect, radius: f32, color: Rgb) {
        self.shape(rect, radius, 0.0, color, |distance| 0.5 - distance);
    }

    fn panel(&mut self, rect: Rect, radius: f32, shadow: f32) {
        self.shape(rect, radius, shadow, 0, |distance| {
            // The panel covers its own shadow.
            if distance < -1.0 {
                return 0.0;
            }
            let fade = (1.0 - distance.max(0.0) / shadow).max(0.0);
            0.35 * fade * fade
        });
        self.fill(rect, radius, DIVIDER);
        self.fill(rect.inset(1.0), radius - 1.0, PANEL);
    }

    fn highlight(&mut self, rect: Rect, radius: f32, scale: f32) {
        let border = (1.5 * scale).max(1.0);
        self.fill(rect, radius, ACCENT);
        self.fill(rect.inset(border), radius - border, HIGHLIGHT);
    }

    /// Takes `area`, which must be on the flat part of a panel, back to the bare panel.
    fn wipe(&mut self, area: Rect) {
        let area = Span::around(area, self);
        let width = self.width;
        let pixels = self.pixels();
        for y in area.top..area.bottom {
            let row = (y * width) as usize;
            pixels[row + area.left as usize..row + area.right as usize].fill(0xFF << 24 | PANEL);
        }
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
        color: Rgb,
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
        let (left, top) = (rect.x.floor() as i32, rect.y.floor() as i32);
        let (width, mask_width) = (self.width, mask.width);
        let coverage = mask.pixels();
        let pixels = self.pixels();
        for y in 0..h {
            let from = (y * mask_width) as usize;
            let to = ((top + y) * width + left) as usize;
            let line = &coverage[from..from + w as usize];
            for (pixel, mask) in pixels[to..to + w as usize].iter_mut().zip(line) {
                let alpha = mask >> 8 & 0xFF;
                if alpha > 0 {
                    *pixel = over(premultiply(color, alpha), *pixel);
                }
            }
        }
    }

    fn close_button(&mut self, mask: &mut Surface, button: Rect, hot: bool, glyphs: &Font) {
        if hot {
            self.fill(button, button.w / 2.0, DANGER);
        }
        let color = if hot { TEXT } else { FAINT };
        // The X that Windows draws on its own title bars.
        self.text(mask, "\u{E8BB}", button, glyphs.0, DT_CENTER, color);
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
    fn new(face: PCWSTR, px: f32, weight: FONT_WEIGHT) -> Self {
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
                face,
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

/// What is on screen now.
pub struct Drawn {
    pub layout: Layout,
    canvas: Surface,
    selected: Selection,
    pub hot: Option<Hit>,
}

/// Shows `session` laid out by `layout`, reusing what is on screen where it still holds. `hot` is
/// the close button under the mouse.
pub fn paint(
    hwnd: HWND,
    session: &Session,
    layout: Layout,
    hot: Option<Hit>,
    old: Option<Drawn>,
) -> Result<Drawn> {
    let drawn = draw(session, layout, hot, old)?;
    present(hwnd, Some(drawn.layout.origin), &drawn.canvas)?;
    Ok(drawn)
}

fn draw(session: &Session, layout: Layout, hot: Option<Hit>, old: Option<Drawn>) -> Result<Drawn> {
    let s = |v: f32| v * layout.scale;
    let new = session.selected;
    let old = old.filter(|old| old.layout == layout);
    let before = old.as_ref().map(|old| old.selected);
    // Whether the mouse is on the close button of the highlighted icon, and of the highlighted row.
    let hot_parts = |hot: Option<Hit>| {
        (hot.is_some_and(|hit| hit.window.is_none()), hot.is_some_and(|hit| hit.window.is_some()))
    };
    let (hot_tile, hot_row) = hot_parts(hot);
    let (was_hot_tile, was_hot_row) = hot_parts(old.as_ref().and_then(|old| old.hot));
    // The highlight goes last, because rounding can make neighbouring rows overlap by a pixel.
    let changed = |all: usize, old: Option<usize>, new: usize, hot_changed: bool| match old {
        None => (0..all).filter(|&index| index != new).chain([new]).collect(),
        Some(old) if old == new && !hot_changed => vec![],
        Some(old) if old == new => vec![new],
        Some(old) => vec![old, new],
    };

    let mut canvas = match old {
        Some(old) => old.canvas,
        None => {
            let mut canvas = Surface::new(layout.size.cx, layout.size.cy)?;
            canvas.panel(layout.panel, s(20.0), s(SHADOW));
            if let Some(footer) = layout.footer {
                canvas.fill(Rect { y: footer.y.floor(), h: 1.0, ..footer }, 0.0, DIVIDER);
            }
            if let Some(list) = &layout.list {
                canvas.panel(list.panel, s(16.0), s(SHADOW));
            }
            canvas
        }
    };
    let mask =
        &mut Surface::new(layout.panel.w.max(s(LIST_W)) as i32, s(ROW_H).max(s(FOOTER_H)) as i32)?;
    let label = Font::new(w!("Segoe UI"), s(14.0), FW_NORMAL);
    let small = Font::new(w!("Segoe UI"), s(11.5), FW_SEMIBOLD);
    let glyphs = Font::new(w!("Segoe Fluent Icons"), s(9.0), FW_NORMAL);

    let tiles = changed(session.apps.len(), before.map(|b| b.app), new.app, hot_tile != was_hot_tile);
    for index in tiles {
        let (app, tile) = (&session.apps[index], layout.tiles[index]);
        canvas.wipe(tile);
        if index == new.app {
            canvas.highlight(tile, s(14.0), layout.scale);
        }
        let size = layout.icon_size();
        let icon = app.info.icon(size);
        let (x, y) = ((tile.x + (tile.w - size as f32) / 2.0) as i32, (tile.y + s(14.0)) as i32);
        canvas.icon(x, y, size, &icon.pixels);
        let name = Rect { x: tile.x + s(6.0), y: tile.y + s(72.0), w: tile.w - s(12.0), h: s(26.0) };
        canvas.text(mask, &app.name, name, label.0, DT_CENTER, TEXT);
        if app.windows.len() > 1 {
            let d = s(21.0).round();
            let badge = Rect { x: (x + size) as f32 - d * 0.6, y: y as f32 - d * 0.35, w: d, h: d };
            canvas.fill(badge, d / 2.0, BADGE);
            canvas.text(mask, &app.windows.len().to_string(), badge, small.0, DT_CENTER, TEXT);
        }
        let close = layout.close_button(tile, TILE_CLOSE_INSET);
        canvas.close_button(mask, close, hot_tile && index == new.app, &glyphs);
    }
    if let Some(footer) = layout.footer
        && before != Some(new)
    {
        // Stays clear of the line above and the panel's border below.
        canvas.wipe(Rect { y: footer.y + 2.0, h: footer.h - 4.0, ..footer });
        canvas.text(mask, &session.window().title, footer, label.0, DT_CENTER, TEXT);
    }
    if let Some(list) = &layout.list {
        let row = |window: usize| window - list.first;
        let old_row = before.map(|b| row(b.window));
        for index in changed(list.rows.len(), old_row, row(new.window), hot_row != was_hot_row) {
            let area = list.rows[index];
            canvas.wipe(area);
            if index == row(new.window) {
                canvas.highlight(area, s(11.0), layout.scale);
            }
            let line = Rect { x: area.x + s(16.0), w: area.w - s(60.0), ..area };
            let title = &session.apps[list.app].windows[list.first + index].title;
            canvas.text(mask, title, line, label.0, DT_LEFT, TEXT);
            let close = layout.close_button(area, ROW_CLOSE_INSET);
            canvas.close_button(mask, close, hot_row && index == row(new.window), &glyphs);
        }
    }
    Ok(Drawn { layout, canvas, selected: new, hot })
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
    use std::rc::Rc;

    use super::*;
    use crate::session::{App, Move, Window};

    /// An app with a long list among `others` that have one window each.
    fn session(others: usize) -> Session {
        let app = |name: &str, windows: isize| App {
            info: Rc::default(),
            name: name.to_owned(),
            windows: (0..windows)
                .map(|n| Window { hwnd: windows * 100 + n, title: format!("{name}, window {n}") })
                .collect(),
            recent: 0,
        };
        let mut apps: Vec<App> = (0..others).map(|_| app("Discord", 1)).collect();
        apps.insert(1, app("Terminal", 30));
        Session::new(apps, &[], 100).unwrap()
    }

    #[test]
    fn redrawing_only_the_changes_gives_the_same_picture() {
        // The odd scales make positions round differently from one row to the next.
        let cases = [(3, 96), (3, 111), (3, 120), (3, 144), (3, 157), (3, 192), (40, 96)];
        std::thread::scope(|scope| {
            for (others, dpi) in cases {
                scope.spawn(move || compare_redraws(others, dpi));
            }
        });
    }

    fn compare_redraws(others: usize, dpi: u32) {
        let mut session = session(others);
        let mut old: Option<Drawn> = None;
        let steps = [
            (Move::NextWindow, 40),
            (Move::PreviousWindow, 40),
            (Move::NextApp, 6),
            (Move::PreviousApp, 6),
        ];
        let steps = steps.into_iter().flat_map(|(by, times)| vec![by; times]);
        // Every highlight is drawn with the mouse off, on and off its two close buttons.
        for (by, hot) in steps.flat_map(|by| [(Some(by), 0), (None, 1), (None, 2), (None, 0)]) {
            if let Some(by) = by {
                session.step(by);
            }
            let Selection { app, window } = session.selected;
            let hot = match hot {
                0 => None,
                1 => Some(Hit { app, window: None, close: true }),
                _ => Some(Hit { app, window: Some(window), close: true }),
            };
            let plan = |old: Option<&Drawn>| {
                let counts: Vec<usize> = session.apps.iter().map(|a| a.windows.len()).collect();
                let first = old.map_or(0, |d| d.layout.first_row(session.selected.app));
                Layout::new(&counts, session.selected, first, AREA, dpi)
            };
            let mut fresh = draw(&session, plan(old.as_ref()), hot, None).unwrap();
            let layout = plan(old.as_ref());
            let mut reused = draw(&session, layout, hot, old).unwrap();
            assert!(fresh.canvas.pixels() == reused.canvas.pixels(), "{dpi} {:?}", session.selected);
            old = Some(reused);
        }
    }

    const AREA: RECT = RECT { left: 1920, top: -630, right: 1920 + 2560, bottom: -630 + 1400 };

    fn layout(counts: &[usize], app: usize, window: usize) -> Layout {
        Layout::new(counts, Selection { app, window }, 0, AREA, 96)
    }

    #[test]
    fn mouse_finds_icons_and_only_the_open_list() {
        let l = layout(&[1, 4, 1], 1, 0);
        let middle = |r: Rect| ((r.x + r.w / 2.0) as i32, (r.y + r.h / 2.0) as i32);
        let (x, y) = middle(l.tiles[2]);
        assert_eq!(l.hit(x, y), Some(Hit { app: 2, window: None, close: false }));
        let (x, y) = middle(l.list.as_ref().unwrap().rows[3]);
        assert_eq!(l.hit(x, y), Some(Hit { app: 1, window: Some(3), close: false }));
        assert_eq!(layout(&[1, 4, 1], 0, 0).hit(x, y), None);
        assert_eq!(l.hit(0, 0), None);
    }

    #[test]
    fn a_close_button_lights_up_only_on_what_is_highlighted() {
        let l = layout(&[1, 4, 1], 1, 2);
        let on_screen = |r: Rect| POINT {
            x: l.origin.x + (r.x + r.w / 2.0) as i32,
            y: l.origin.y + (r.y + r.h / 2.0) as i32,
        };
        let hot = |r: Rect| l.hot(Selection { app: 1, window: 2 }, on_screen(r));
        let tile = |app: usize| l.close_button(l.tiles[app], TILE_CLOSE_INSET);
        let row = |i: usize| l.close_button(l.list.as_ref().unwrap().rows[i], ROW_CLOSE_INSET);
        assert_eq!(hot(tile(1)), Some(Hit { app: 1, window: None, close: true }));
        assert_eq!(hot(row(2)), Some(Hit { app: 1, window: Some(2), close: true }));
        assert_eq!(hot(tile(0)), None);
        assert_eq!(hot(row(1)), None);
        assert_eq!(hot(l.tiles[1]), None);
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
