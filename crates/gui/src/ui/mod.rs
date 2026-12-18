use crate::{Action::*, App, Parameter::*, SettingsTab};
use ms_core::i18n::{self as t, tr, Msg};
use windows::{
    core::{w, Result},
    Win32::{
        Foundation::RECT,
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::HDC,
        },
    },
};
mod about;
mod mixer;
mod settings;
#[cfg(test)]
mod tests;
mod voice;

#[derive(Clone, Copy)]
struct Palette {
    bg: u32,
    fg: u32,
    sub: u32,
    line: u32,
    accent: u32,
    soft: u32,
    on: u32,
    track: u32,
    red: u32,
    panel: u32,
    green: u32,
    orange: u32,
}
struct Frame<'a> {
    a: &'a App,
    c: &'a Canvas,
    w: f32,
    pad: f32,
    right: f32,
    message: f32,
    colors: Palette,
}
pub type Rect = D2D_RECT_F;

// Both controls use the same dBFS coordinates. Preserve the actual measured
// value in the readout even if it falls outside the slider range.
fn meter_reading(power: f32) -> (f32, String) {
    if power <= 0. {
        return (0., "−∞ dBFS".into());
    }
    let db = 10. * power.log10();
    let (lo, hi) = Threshold.bounds();
    (
        ((db - lo as f32) / (hi - lo) as f32).clamp(0., 1.),
        format!("{db:.1} dBFS").replace('-', "−"),
    )
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}
fn rgb(c: u32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: (c >> 16) as f32 / 255.,
        g: ((c >> 8) & 255) as f32 / 255.,
        b: (c & 255) as f32 / 255.,
        a: 1.,
    }
}
pub struct Canvas {
    dc: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    fonts: Vec<IDWriteTextFormat>,
}
impl Canvas {
    pub unsafe fn new() -> Result<Self> {
        let d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let dc = d.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            ..Default::default()
        })?;
        let brush = dc.CreateSolidColorBrush(&rgb(0), None)?;
        let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let mut fonts = Vec::new();
        for (size, bold, align) in [
            (12., false, 0),
            (14., true, 0),
            (15., true, 0),
            (13., false, 2),
            (13., true, 1),
            (14., true, 2),
            (18., false, 2),
            (12., false, 1),
            (17., true, 0),
            (13., false, 0),
            (16., false, 2),
        ] {
            let family = if fonts.len() == 6 || fonts.len() == 10 {
                w!("Segoe MDL2 Assets")
            } else if t::is_chinese() {
                w!("Microsoft YaHei UI")
            } else {
                w!("Segoe UI")
            };
            let f = dw.CreateTextFormat(
                family,
                None,
                if bold {
                    DWRITE_FONT_WEIGHT_SEMI_BOLD
                } else {
                    DWRITE_FONT_WEIGHT_NORMAL
                },
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                if t::is_chinese() {
                    w!("zh-CN")
                } else {
                    w!("en-US")
                },
            )?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT(align))?;
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            let ell = dw.CreateEllipsisTrimmingSign(&f)?;
            f.SetTrimming(
                &DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    ..Default::default()
                },
                &ell,
            )?;
            fonts.push(f);
        }
        Ok(Self { dc, brush, fonts })
    }
    fn fill(&self, r: Rect, radius: f32, col: u32) {
        unsafe {
            self.brush.SetColor(&rgb(col));
            self.dc.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: r,
                    radiusX: radius,
                    radiusY: radius,
                },
                &self.brush,
            );
        }
    }
    fn text(&self, r: Rect, s: &str, f: usize, col: u32) {
        unsafe {
            self.brush.SetColor(&rgb(col));
            self.dc.DrawText(
                &s.encode_utf16().collect::<Vec<_>>(),
                &self.fonts[f],
                &r,
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
}
pub unsafe fn paint(a: &mut App, hdc: HDC, rc: RECT) -> Result<()> {
    let dpi = a.scale;
    let (w, h) = (rc.right as f32 / dpi, rc.bottom as f32 / dpi);
    if w < 320. || h < 350. {
        return Ok(());
    }
    if a.canvas.is_none() {
        a.canvas = Some(Canvas::new()?);
    }
    let c = a.canvas.as_ref().unwrap();
    c.dc.BindDC(hdc, &rc)?;
    c.dc.SetDpi(96. * dpi, 96. * dpi);
    c.dc.BeginDraw();
    let colors = if a.dark {
        Palette {
            bg: 0x181c20,
            fg: 0xf2f5f7,
            sub: 0xabb6bf,
            line: 0x343b42,
            accent: 0x63dfc4,
            soft: 0x233d3b,
            on: 0x102c27,
            track: 0x3b444b,
            red: 0xff897c,
            panel: 0x20252a,
            green: 0x4bceb0,
            orange: 0xe9b75e,
        }
    } else {
        Palette {
            bg: 0xffffff,
            fg: 0x20292e,
            sub: 0x56616b,
            line: 0xdfe4e8,
            accent: 0x087569,
            soft: 0xe3f1ef,
            on: 0xffffff,
            track: 0xdfe5e9,
            red: 0xbe4432,
            panel: 0xf4f8f7,
            green: 0x15937c,
            orange: 0xcb8822,
        }
    };
    let Palette {
        bg,
        fg,
        sub,
        line,
        accent,
        soft,
        on,
        red,
        panel,
        green,
        orange,
        ..
    } = colors;
    c.dc.Clear(Some(&rgb(bg)));
    let mut regions = std::mem::take(&mut a.regions);
    regions.clear();
    let m = &a.model;
    let mut hit = |action, r: Rect| {
        regions.push((action, r));
        if Some(action) == a.hover {
            c.fill(r, 6., soft);
        }
    };
    let pad = 20.;
    let right = w - pad;
    let foot = h - 64.;
    let message = foot - 32.;
    let mut note = m.hint();
    let frame = Frame {
        a,
        c,
        w,
        pad,
        right,
        message,
        colors,
    };
    if let Some(tab) = a.tab {
        frame.settings(tab, &mut hit, &mut note);
    } else {
        frame.mixer(&mut hit, &mut note);
    }
    let formats = m.formats();
    let can_choose = m.audio_idle();
    let rate_visible = can_choose || formats.is_some();
    let rate_hover = a.hover == Some(ChooseRate) || a.focus == Some(ChooseRate);
    if rate_visible && rate_hover && a.edit.is_none() {
        note = tr(if can_choose {
            Msg::RateHint
        } else {
            Msg::RateLive
        })
        .into();
    }
    let error = m.display_error();
    let has_error = !error.is_empty();
    if has_error {
        note = error;
        hit(Error, rect(pad - 4., message, w - 2. * pad + 8., 32.));
    }
    let badge = a.tab.is_none() && a.updater.package.is_some() && !has_error;
    if badge {
        let r = rect(right - 118., message, 118., 28.);
        hit(Tab(SettingsTab::About), r);
        c.fill(r, 6., soft);
        c.text(rect(r.left + 4., message, 24., 28.), "\u{e896}", 10, accent);
        c.text(
            rect(r.left + 28., message, 86., 28.),
            tr(if a.updater.ready() {
                Msg::ReadyShort
            } else {
                Msg::UpdateShort
            }),
            5,
            accent,
        );
    }
    c.text(
        rect(
            pad,
            message,
            w - pad * 2. - if badge { 126. } else { 0. },
            30.,
        ),
        &note,
        0,
        if has_error { red } else { sub },
    );
    c.fill(rect(0., foot, w, 1.), 0., line);
    c.fill(rect(0., foot + 1., w, 63.), 0., panel);
    let cy = foot + 32.;
    c.fill(
        rect(pad, cy - 4., 8., 8.),
        4.,
        if matches!(m.status, Msg::Streaming | Msg::Testing) {
            green
        } else if m.wanted {
            orange
        } else {
            sub
        },
    );
    let compact = w < 450.;
    let settings = rect(
        right - if compact { 158. } else { 209. },
        cy - 18.,
        if compact { 39. } else { 90. },
        36.,
    );
    let rate = rect(settings.left - 82., cy - 16., 78., 32.);
    let available = if rate_visible {
        hit(ChooseRate, rate);
        c.text(
            rect(rate.left, cy - 14., 58., 28.),
            m.cfg.mix_rate.label(),
            3,
            accent,
        );
        c.text(
            rect(rate.right - 22., cy - 14., 21., 28.),
            if can_choose { "\u{e70d}" } else { "\u{e946}" },
            10,
            sub,
        );
        rate.left
    } else {
        settings.left
    };
    c.text(
        rect(pad + 16., cy - 14., available - pad - 18., 28.),
        tr(m.status),
        1,
        fg,
    );
    hit(Settings, settings);
    c.text(
        rect(settings.left + 6., cy - 15., 23., 30.),
        if a.tab.is_some() {
            "\u{e72b}"
        } else {
            "\u{e713}"
        },
        10,
        sub,
    );
    if !compact {
        c.text(
            rect(settings.left + 27., cy - 15., 59., 30.),
            if a.tab.is_some() {
                tr(Msg::Back)
            } else {
                tr(Msg::Settings)
            },
            3,
            fg,
        );
    }
    let start = rect(right - 110., cy - 20., 110., 40.);
    hit(Start, start);
    c.fill(
        start,
        8.,
        if m.wanted {
            red
        } else if a.hover == Some(Start) {
            green
        } else {
            accent
        },
    );
    c.text(
        rect(start.left + 10., cy - 15., 22., 30.),
        if m.wanted { "\u{e71a}" } else { "\u{e768}" },
        10,
        on,
    );
    c.text(
        rect(start.left + 31., cy - 15., 68., 30.),
        if m.wanted {
            tr(Msg::StreamStop)
        } else {
            tr(Msg::StreamStart)
        },
        5,
        on,
    );
    if a.hover == Some(ChooseRate) && !has_error && a.drag.is_none() && a.edit.is_none() {
        if let Some(f) = formats {
            let rows = f.rows();
            let top = message - rows.len() as f32 * 25. - 16.;
            c.fill(
                rect(pad - 1., top - 1., w - 2. * pad + 2., message - top + 2.),
                9.,
                line,
            );
            c.fill(rect(pad, top, w - 2. * pad, message - top), 8., panel);
            for (i, (label, value)) in rows.iter().enumerate() {
                let y = top + 8. + i as f32 * 25.;
                c.text(rect(pad + 12., y, 112., 25.), label, 0, sub);
                c.text(rect(pad + 126., y, w - 2. * pad - 138., 25.), value, 7, fg);
            }
        }
    }
    a.regions = regions;
    // Draw the keyboard focus last, including on solid buttons and mute icons.
    if let Some(id) = a.focus {
        if let Some((_, r)) = a.regions.iter().find(|(key, _)| *key == id) {
            c.brush.SetColor(&rgb(accent));
            c.dc.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: rect(
                        r.left - 2.,
                        r.top - 2.,
                        r.right - r.left + 4.,
                        r.bottom - r.top + 4.,
                    ),
                    radiusX: 7.,
                    radiusY: 7.,
                },
                &c.brush,
                1.5,
                None,
            );
        } else {
            a.focus = None;
        }
    }
    c.dc.EndDraw(None, None)
}
