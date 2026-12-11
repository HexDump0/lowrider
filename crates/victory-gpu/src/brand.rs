//! Lowrider look shared by the overlay (`host::panel`) and the loading
//! screen (`loading`): the palette, the Oswald faces (SIL OFL, embedded and
//! added to this process only), the baked badge and loading background, and
//! GDI text helpers that place text by the middle of its capitals.
//!
//! Art sources: `docs/art/lowrider/` (`hud.css`, `loading.html`); the
//! embedded files and their licences: `assets/lowrider/README.md`.

use std::sync::OnceLock;

use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::core::PCWSTR;

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}

/// Panel background, `rgba(11,11,15,.84)` in the art.
pub(crate) const BG: (u8, u8, u8) = (11, 11, 15);
pub(crate) const BG_ALPHA: f32 = 0.84;
pub(crate) const COL_BG: COLORREF = rgb(BG.0, BG.1, BG.2);
/// Text and values.
pub(crate) const INK: COLORREF = rgb(0xf4, 0xf1, 0xea);
/// Labels.
pub(crate) const DIM: COLORREF = rgb(0xa3, 0x9d, 0x93);
/// Hints (the keys).
pub(crate) const FAINT: COLORREF = rgb(0x6f, 0x6a, 0x63);
/// Hairlines between groups.
pub(crate) const RULE: COLORREF = rgb(0x2c, 0x29, 0x30);
/// Empty part of a meter.
pub(crate) const TRACK: COLORREF = rgb(0x24, 0x21, 0x2a);
/// The real (rendered) frame rate.
pub(crate) const REAL: COLORREF = rgb(0xff, 0xe1, 0x4d);
/// Frame generation, the graph's bars.
pub(crate) const FG: COLORREF = rgb(0xff, 0x7a, 0x4f);
pub(crate) const WARN: COLORREF = rgb(0xff, 0xb3, 0x47);
pub(crate) const BAD: COLORREF = rgb(0xff, 0x3f, 0x7a);
/// The loading screen's progress text and bar track.
pub(crate) const SOFT: COLORREF = rgb(0xc9, 0xc4, 0xba);
pub(crate) const BAR_TRACK: COLORREF = rgb(0x2a, 0x27, 0x30);

/// The colour `t` (0 to 1) of the way from `a` to `b`.
pub(crate) fn mix(a: COLORREF, b: COLORREF, t: f32) -> COLORREF {
    let t = t.clamp(0.0, 1.0);
    let ch = |c: COLORREF, s: u32| ((c.0 >> s) & 0xff) as f32;
    let at = |s: u32| (ch(a, s) + (ch(b, s) - ch(a, s)) * t).round() as u8;
    rgb(at(0), at(8), at(16))
}

static OSWALD: [&[u8]; 3] = [
    include_bytes!("../assets/lowrider/oswald-400.ttf"),
    include_bytes!("../assets/lowrider/oswald-500.ttf"),
    include_bytes!("../assets/lowrider/oswald-600.ttf"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Weight {
    Regular,
    Medium,
    Semi,
}

/// Adds the Oswald faces to this process once (`AddFontMemResourceEx`: no
/// file, nothing installed). Without them GDI picks a stand-in.
fn fonts() {
    static ADDED: OnceLock<()> = OnceLock::new();
    ADDED.get_or_init(|| {
        for face in OSWALD {
            let mut n = 0u32;
            // SAFETY: the bytes are static; GDI copies them.
            let h = unsafe {
                AddFontMemResourceEx(face.as_ptr().cast(), face.len() as u32, None, &mut n)
            };
            if h.is_invalid() || n == 0 {
                tracing::warn!("overlay font not added; text falls back to another face");
            }
        }
    });
}

/// Oswald at `px` pixels to the em, in `weight`.
pub(crate) fn font(px: i32, weight: Weight) -> HFONT {
    fonts();
    let (face, w) = match weight {
        Weight::Regular => (windows::core::w!("Oswald"), 400),
        Weight::Medium => (windows::core::w!("Oswald Medium"), 500),
        Weight::Semi => (windows::core::w!("Oswald SemiBold"), 600),
    };
    // SAFETY: plain GDI TrueType font creation.
    unsafe {
        CreateFontW(
            -px.max(4),
            0,
            0,
            0,
            w,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_TT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            (VARIABLE_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(face.as_ptr()),
        )
    }
}

/// A decoded picture, top-down BGRA.
pub(crate) struct Image {
    pub w: u32,
    pub h: u32,
    pub bgra: Vec<u8>,
}

fn decode(bytes: &[u8]) -> Option<Image> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width, info.height);
    let px = (w * h) as usize;
    let mut bgra = Vec::with_capacity(px * 4);
    match info.color_type {
        png::ColorType::Rgb => {
            for p in buf[..px * 3].chunks_exact(3) {
                bgra.extend([p[2], p[1], p[0], 255]);
            }
        }
        png::ColorType::Rgba => {
            for p in buf[..px * 4].chunks_exact(4) {
                bgra.extend([p[2], p[1], p[0], p[3]]);
            }
        }
        _ => return None,
    }
    Some(Image { w, h, bgra })
}

/// The overlay badge (the logo on the sunset gradient), 360x72.
pub(crate) fn badge() -> Option<&'static Image> {
    static IT: OnceLock<Option<Image>> = OnceLock::new();
    IT.get_or_init(|| decode(include_bytes!("../assets/lowrider/hud-badge.png")))
        .as_ref()
}

/// The loading screen without its text, 1280x720.
pub(crate) fn loading_bg() -> Option<&'static Image> {
    static IT: OnceLock<Option<Image>> = OnceLock::new();
    IT.get_or_init(|| decode(include_bytes!("../assets/lowrider/loading-bg.png")))
        .as_ref()
}

/// Draws `img` scaled into `(x, y, w, h)` of `dc`, smoothed.
pub(crate) fn draw_image(dc: HDC, img: &Image, x: i32, y: i32, w: i32, h: i32) {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: img.w as i32,
            biHeight: -(img.h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: `img.bgra` is `w * h * 4` bytes, top-down, as `bmi` says.
    unsafe {
        let old = SetStretchBltMode(dc, HALFTONE);
        let _ = SetBrushOrgEx(dc, 0, 0, None);
        StretchDIBits(
            dc,
            x,
            y,
            w,
            h,
            0,
            0,
            img.w as i32,
            img.h as i32,
            Some(img.bgra.as_ptr().cast()),
            &bmi,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
        SetStretchBltMode(dc, STRETCH_BLT_MODE(old));
    }
}

pub(crate) fn fill(dc: HDC, x0: i32, y0: i32, x1: i32, y1: i32, col: COLORREF) {
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    // SAFETY: valid DC; the brush is ours and freed here.
    unsafe {
        let brush = CreateSolidBrush(col);
        FillRect(
            dc,
            &RECT {
                left: x0,
                top: y0,
                right: x1,
                bottom: y1,
            },
            brush,
        );
        let _ = DeleteObject(brush.into());
    }
}

/// The loading bar's fill: pink to orange across `x0..x1`.
pub(crate) fn sunset_bar(dc: HDC, x0: i32, y0: i32, x1: i32, y1: i32, full_w: i32) {
    let full = full_w.max(1) as f32;
    let mut x = x0;
    while x < x1 {
        let step = (x1 - x).min(3);
        fill(dc, x, y0, x + step, y1, mix(BAD, WARN, (x - x0) as f32 / full));
        x += step;
    }
}

/// `s` in `font` with `spacing` extra pixels after each character: its width.
pub(crate) fn width(dc: HDC, font: HFONT, s: &str, spacing: i32) -> i32 {
    let wide: Vec<u16> = s.encode_utf16().collect();
    if wide.is_empty() {
        return 0;
    }
    let mut size = windows::Win32::Foundation::SIZE::default();
    // SAFETY: valid DC and font.
    unsafe {
        let _ = SelectObject(dc, font.into());
        let _ = GetTextExtentPoint32W(dc, &wide, &mut size);
    }
    size.cx + spacing * (wide.len() as i32 - 1).max(0)
}

/// Draws `s` with its capitals centred on `mid` (pixels), starting at `x`,
/// within `max_w` (squeezed a little, then cut with "..." past that).
/// Returns the width drawn.
#[allow(clippy::too_many_arguments)]
pub(crate) fn text(
    dc: HDC,
    font: HFONT,
    x: i32,
    mid: i32,
    max_w: i32,
    s: &str,
    col: COLORREF,
    spacing: i32,
) -> i32 {
    let mut wide: Vec<u16> = s.encode_utf16().collect();
    if wide.is_empty() || max_w <= 0 {
        return 0;
    }
    let n = wide.len() as i32;
    let need = width(dc, font, s, spacing);
    let squeeze = if need > max_w {
        ((need - max_w + n - 1) / n).min(2)
    } else {
        0
    };
    // SAFETY: valid DC and font.
    unsafe {
        let _ = SelectObject(dc, font.into());
        let mut tm = TEXTMETRICW::default();
        let _ = GetTextMetricsW(dc, &mut tm);
        // Oswald's capitals are 0.81 em; tmHeight - tmInternalLeading is the em.
        let em = (tm.tmHeight - tm.tmInternalLeading).max(1);
        let top = mid - tm.tmAscent + (em * 81 + 100) / 200;
        let _ = SetTextColor(dc, col);
        let _ = SetBkMode(dc, TRANSPARENT);
        SetTextCharacterExtra(dc, spacing - squeeze);
        let mut r = RECT {
            left: x,
            top,
            right: x + max_w,
            bottom: top + tm.tmHeight + 2,
        };
        DrawTextW(
            dc,
            &mut wide,
            &mut r,
            DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        SetTextCharacterExtra(dc, 0);
    }
    (need - squeeze * n).min(max_w)
}

/// [`text`] ending at `right`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn text_right(
    dc: HDC,
    font: HFONT,
    right: i32,
    mid: i32,
    s: &str,
    col: COLORREF,
    spacing: i32,
) -> i32 {
    let w = width(dc, font, s, spacing);
    text(dc, font, right - w, mid, w + 1, s, col, spacing)
}
