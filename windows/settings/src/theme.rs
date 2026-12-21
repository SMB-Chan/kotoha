//! Windows 11 Fluent Design palette, DPI-scaled typography, and GDI double-buffered widget primitives.

use std::ffi::c_void;

use kotoha_tsf::ui_config::{UiAppearance, is_windows_apps_dark_theme};
use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWCP_ROUND, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateCompatibleBitmap, CreateCompatibleDC,
    CreateFontW, CreatePen, CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_PITCH, DeleteDC,
    DeleteObject, DrawTextW, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT,
    DT_SINGLELINE, DT_VCENTER, Ellipse, FF_SWISS, FillRect, GetStockObject, HBITMAP, HBRUSH, HDC,
    HFONT, HGDIOBJ, NULL_BRUSH, NULL_PEN, OUT_DEFAULT_PRECIS, PS_SOLID, RoundRect, SRCCOPY,
    SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows_core::PCWSTR;

use crate::data::to_wide_nul;

pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub window_bg: u32,
    pub sidebar_bg: u32,
    pub card_bg: u32,
    pub card_hover: u32,
    pub input_bg: u32,
    pub border: u32,
    pub divider: u32,
    pub text: u32,
    pub muted: u32,
    pub accent: u32,
    pub accent_hover: u32,
    pub accent_soft: u32,
    pub accent_text: u32,
    pub btn_bg: u32,
    pub btn_hover: u32,
    pub danger: u32,
    pub danger_soft: u32,
    pub success: u32,
    pub success_soft: u32,
    pub warn: u32,
    pub warn_soft: u32,
    pub toggle_off: u32,
    pub toggle_thumb: u32,
    pub row_sel: u32,
    pub row_hover: u32,
    pub scroll_track: u32,
    pub scroll_thumb: u32,
}

impl Palette {
    pub fn current() -> Self {
        Self::for_dark(is_windows_apps_dark_theme())
    }

    pub fn for_dark(dark: bool) -> Self {
        if dark {
            Self {
                dark: true,
                window_bg: rgb(25, 27, 31),
                sidebar_bg: rgb(20, 22, 26),
                card_bg: rgb(33, 36, 42),
                card_hover: rgb(40, 44, 52),
                input_bg: rgb(24, 26, 31),
                border: rgb(56, 62, 72),
                divider: rgb(45, 50, 58),
                text: rgb(242, 245, 248),
                muted: rgb(150, 160, 174),
                accent: rgb(20, 148, 138),
                accent_hover: rgb(26, 168, 156),
                accent_soft: rgb(20, 62, 66),
                accent_text: rgb(110, 231, 183),
                btn_bg: rgb(44, 48, 56),
                btn_hover: rgb(56, 62, 72),
                danger: rgb(248, 113, 113),
                danger_soft: rgb(72, 30, 34),
                success: rgb(52, 211, 153),
                success_soft: rgb(20, 60, 48),
                warn: rgb(251, 191, 36),
                warn_soft: rgb(66, 52, 22),
                toggle_off: rgb(68, 74, 84),
                toggle_thumb: rgb(248, 250, 252),
                row_sel: rgb(22, 66, 70),
                row_hover: rgb(40, 45, 53),
                scroll_track: rgb(28, 30, 35),
                scroll_thumb: rgb(74, 82, 94),
            }
        } else {
            Self {
                dark: false,
                window_bg: rgb(244, 247, 249),
                sidebar_bg: rgb(236, 241, 244),
                card_bg: rgb(255, 255, 255),
                card_hover: rgb(247, 250, 252),
                input_bg: rgb(255, 255, 255),
                border: rgb(216, 224, 230),
                divider: rgb(230, 236, 240),
                text: rgb(22, 28, 34),
                muted: rgb(96, 108, 120),
                accent: rgb(15, 118, 110),
                accent_hover: rgb(17, 138, 128),
                accent_soft: rgb(224, 245, 241),
                accent_text: rgb(15, 118, 110),
                btn_bg: rgb(246, 249, 251),
                btn_hover: rgb(234, 240, 245),
                danger: rgb(198, 40, 40),
                danger_soft: rgb(254, 236, 236),
                success: rgb(15, 134, 92),
                success_soft: rgb(224, 248, 238),
                warn: rgb(180, 108, 12),
                warn_soft: rgb(254, 245, 222),
                toggle_off: rgb(188, 198, 208),
                toggle_thumb: rgb(255, 255, 255),
                row_sel: rgb(224, 245, 241),
                row_hover: rgb(242, 247, 250),
                scroll_track: rgb(236, 240, 244),
                scroll_thumb: rgb(184, 194, 204),
            }
        }
    }
}

pub fn apply_window_chrome(hwnd: HWND, dark: bool) {
    let dark_flag: u32 = u32::from(dark);
    let corner = DWMWCP_ROUND;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark_flag).cast::<c_void>(),
            std::mem::size_of_val(&dark_flag) as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast::<c_void>(),
            std::mem::size_of_val(&corner) as u32,
        );
    }
}

pub struct FontSet {
    pub title: HFONT,
    pub heading: HFONT,
    pub body: HFONT,
    pub body_bold: HFONT,
    pub small: HFONT,
    pub small_bold: HFONT,
    pub mono: HFONT,
    pub brand: HFONT,
}

impl FontSet {
    pub fn new(scale: f32) -> Self {
        Self {
            title: make_font("Yu Gothic UI", 21.0 * scale, 700),
            heading: make_font("Yu Gothic UI", 14.5 * scale, 600),
            body: make_font("Yu Gothic UI", 13.5 * scale, 400),
            body_bold: make_font("Yu Gothic UI", 13.5 * scale, 600),
            small: make_font("Yu Gothic UI", 11.5 * scale, 400),
            small_bold: make_font("Yu Gothic UI", 11.5 * scale, 600),
            mono: make_font("Consolas", 12.0 * scale, 400),
            brand: make_font("Yu Gothic UI", 17.0 * scale, 700),
        }
    }
}

impl Drop for FontSet {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.title);
            let _ = DeleteObject(self.heading);
            let _ = DeleteObject(self.body);
            let _ = DeleteObject(self.body_bold);
            let _ = DeleteObject(self.small);
            let _ = DeleteObject(self.small_bold);
            let _ = DeleteObject(self.mono);
            let _ = DeleteObject(self.brand);
        }
    }
}

pub fn make_font(face: &str, px: f32, weight: i32) -> HFONT {
    let face_w = to_wide_nul(face);
    unsafe {
        CreateFontW(
            -(px.round() as i32).max(9),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(face_w.as_ptr()),
        )
    }
}

pub struct DoubleBuffer {
    pub hdc: HDC,
    src_dc: HDC,
    bmp: HBITMAP,
    old_bmp: HGDIOBJ,
    w: i32,
    h: i32,
}

impl DoubleBuffer {
    pub unsafe fn new(src_dc: HDC, w: i32, h: i32) -> Self {
        let mem = unsafe { CreateCompatibleDC(src_dc) };
        let bmp = unsafe { CreateCompatibleBitmap(src_dc, w.max(1), h.max(1)) };
        let old = unsafe { SelectObject(mem, bmp) };
        unsafe {
            SetBkMode(mem, TRANSPARENT);
        }
        Self {
            hdc: mem,
            src_dc,
            bmp,
            old_bmp: old,
            w: w.max(1),
            h: h.max(1),
        }
    }

    pub unsafe fn flush(self) {
        unsafe {
            let _ = BitBlt(self.src_dc, 0, 0, self.w, self.h, self.hdc, 0, 0, SRCCOPY);
            SelectObject(self.hdc, self.old_bmp);
            let _ = DeleteObject(self.bmp);
            let _ = DeleteDC(self.hdc);
        }
    }
}

pub fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

pub fn pt_in_rect(rc: RECT, x: i32, y: i32) -> bool {
    x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom
}

pub unsafe fn fill_solid(hdc: HDC, rc: RECT, color: u32) {
    unsafe {
        let br: HBRUSH = CreateSolidBrush(COLORREF(color));
        FillRect(hdc, &rc, br);
        let _ = DeleteObject(br);
    }
}

pub unsafe fn draw_round_box(
    hdc: HDC,
    rc: RECT,
    radius: i32,
    fill: Option<u32>,
    border: Option<u32>,
) {
    unsafe {
        let br = fill.map(|c| CreateSolidBrush(COLORREF(c)));
        let pen = border.map(|c| CreatePen(PS_SOLID, 1, COLORREF(c)));
        let old_br = match br {
            Some(b) => SelectObject(hdc, b),
            None => SelectObject(hdc, GetStockObject(NULL_BRUSH)),
        };
        let old_pen = match pen {
            Some(p) => SelectObject(hdc, p),
            None => SelectObject(hdc, GetStockObject(NULL_PEN)),
        };
        let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, radius, radius);
        SelectObject(hdc, old_br);
        SelectObject(hdc, old_pen);
        if let Some(b) = br {
            let _ = DeleteObject(b);
        }
        if let Some(p) = pen {
            let _ = DeleteObject(p);
        }
    }
}

pub unsafe fn draw_circle(hdc: HDC, cx: i32, cy: i32, r: i32, fill: u32) {
    unsafe {
        let br = CreateSolidBrush(COLORREF(fill));
        let old_br = SelectObject(hdc, br);
        let old_pen = SelectObject(hdc, GetStockObject(NULL_PEN));
        let _ = Ellipse(hdc, cx - r, cy - r, cx + r, cy + r);
        SelectObject(hdc, old_br);
        SelectObject(hdc, old_pen);
        let _ = DeleteObject(br);
    }
}

pub unsafe fn draw_text(
    hdc: HDC,
    text: &str,
    rc: RECT,
    font: HFONT,
    color: u32,
    align: u32,
) {
    let mut w: Vec<u16> = text.encode_utf16().collect();
    let mut r = rc;
    unsafe {
        let old_f = SelectObject(hdc, font);
        SetTextColor(hdc, COLORREF(color));
        DrawTextW(
            hdc,
            &mut w,
            &mut r,
            windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT(
                align | DT_VCENTER.0 | DT_SINGLELINE.0 | DT_NOPREFIX.0 | DT_END_ELLIPSIS.0,
            ),
        );
        SelectObject(hdc, old_f);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonStyle {
    Primary,
    Secondary,
    Danger,
    Ghost,
}

pub unsafe fn draw_button(
    hdc: HDC,
    rc: RECT,
    label: &str,
    style: ButtonStyle,
    hovered: bool,
    pal: &Palette,
    font: HFONT,
    scale: f32,
) {
    let rad = (8.0 * scale).round() as i32;
    let (fill, border, fg) = match style {
        ButtonStyle::Primary => (
            Some(if hovered { pal.accent_hover } else { pal.accent }),
            None,
            rgb(250, 253, 252),
        ),
        ButtonStyle::Secondary => (
            Some(if hovered { pal.btn_hover } else { pal.btn_bg }),
            Some(pal.border),
            pal.text,
        ),
        ButtonStyle::Danger => (
            Some(if hovered { pal.danger } else { pal.danger_soft }),
            Some(pal.danger),
            if hovered { rgb(255, 255, 255) } else { pal.danger },
        ),
        ButtonStyle::Ghost => (
            if hovered { Some(pal.btn_hover) } else { None },
            None,
            pal.muted,
        ),
    };
    unsafe {
        draw_round_box(hdc, rc, rad, fill, border);
        draw_text(hdc, label, rc, font, fg, DT_CENTER.0);
    }
}

pub unsafe fn draw_toggle(
    hdc: HDC,
    rc: RECT,
    on: bool,
    hovered: bool,
    pal: &Palette,
    scale: f32,
) {
    let h = rc.bottom - rc.top;
    let track_col = if on {
        if hovered { pal.accent_hover } else { pal.accent }
    } else if hovered {
        pal.border
    } else {
        pal.toggle_off
    };
    unsafe {
        draw_round_box(hdc, rc, h, Some(track_col), None);
        let pad = (3.0 * scale).round() as i32;
        let thumb_r = ((h - pad * 2) / 2).max(4);
        let cx = if on {
            rc.right - pad - thumb_r
        } else {
            rc.left + pad + thumb_r
        };
        let cy = (rc.top + rc.bottom) / 2;
        draw_circle(hdc, cx, cy, thumb_r, pal.toggle_thumb);
    }
}

pub unsafe fn draw_badge(
    hdc: HDC,
    rc: RECT,
    text: &str,
    bg: u32,
    fg: u32,
    font: HFONT,
    scale: f32,
) {
    let rad = (10.0 * scale).round() as i32;
    unsafe {
        draw_round_box(hdc, rc, rad, Some(bg), None);
        draw_text(hdc, text, rc, font, fg, DT_CENTER.0);
    }
}

/// Render an authentic live preview of Kotoha's floating candidate popup and mode HUD
/// right inside the Appearance settings page.
pub unsafe fn draw_candidate_preview(
    hdc: HDC,
    area: RECT,
    appearance: UiAppearance,
    live_mode: bool,
    scale: f32,
) {
    let is_dark = appearance.is_dark();
    let stage_bg = if is_dark { rgb(18, 20, 24) } else { rgb(232, 238, 244) };
    let stage_border = if is_dark { rgb(52, 58, 66) } else { rgb(202, 212, 222) };
    unsafe {
        draw_round_box(
            hdc,
            area,
            (10.0 * scale).round() as i32,
            Some(stage_bg),
            Some(stage_border),
        );
    }

    let (bg, border, divider, text, muted, sel_bg, accent, footer_bg) = if is_dark {
        (
            rgb(30, 32, 36),
            rgb(62, 70, 78),
            rgb(48, 54, 60),
            rgb(244, 246, 248),
            rgb(150, 160, 170),
            rgb(24, 64, 72),
            rgb(52, 211, 153),
            rgb(24, 26, 30),
        )
    } else {
        (
            rgb(252, 253, 254),
            rgb(206, 214, 222),
            rgb(228, 234, 240),
            rgb(22, 26, 30),
            rgb(104, 114, 126),
            rgb(226, 244, 241),
            rgb(15, 118, 110),
            rgb(245, 247, 250),
        )
    };

    let sample_cands = [
        "橋を渡る",
        "箸を渡る",
        "端を渡る",
        "はしを渡る",
        "ハシを渡る",
        "橋をわたる",
        "端をわたる",
        "はしをわたる",
        "ハシヲワタル",
    ];
    let show_count = appearance.page_size.clamp(5, 9).min(sample_cands.len());
    let font_pt = appearance.font_size.clamp(11, 22) as f32;

    let main_f = make_font("Yu Gothic UI", font_pt * scale * 0.92, 400);
    let small_f = make_font("Yu Gothic UI", 11.0 * scale, 500);
    let preedit_f = make_font("Yu Gothic UI", 14.0 * scale, 400);

    // Simulated editor preedit line above popup
    let pad = (16.0 * scale).round() as i32;
    let preedit_rc = rect(
        area.left + pad,
        area.top + (10.0 * scale).round() as i32,
        (260.0 * scale).round() as i32,
        (22.0 * scale).round() as i32,
    );
    unsafe {
        draw_text(hdc, "川沿いの 橋を渡る", preedit_rc, preedit_f, text, DT_LEFT.0);
        // Thick focus underline under "橋を渡る"
        let ul_rc = rect(
            area.left + pad + (58.0 * scale).round() as i32,
            preedit_rc.bottom - 1,
            (58.0 * scale).round() as i32,
            (2.0 * scale).round().max(2.0) as i32,
        );
        fill_solid(hdc, ul_rc, accent);
    }

    // Popup box
    let row_h = ((font_pt * 1.7 + 2.0) * scale).round() as i32;
    let pop_pad = (5.0 * scale).round() as i32;
    let footer_h = if appearance.show_footer {
        (22.0 * scale).round() as i32
    } else {
        0
    };
    let max_h = (area.bottom - preedit_rc.bottom - (18.0 * scale).round() as i32).max(80);
    let desired_h = pop_pad * 2 + (show_count as i32) * row_h + footer_h;
    let visible_rows = if desired_h <= max_h {
        show_count
    } else {
        (((max_h - pop_pad * 2 - footer_h) / row_h.max(1)).max(3) as usize).min(show_count)
    };
    let pop_h = pop_pad * 2 + (visible_rows as i32) * row_h + footer_h;
    let pop_w = (230.0 * scale).round() as i32;
    let pop_x = area.left + pad + (54.0 * scale).round() as i32;
    let pop_y = preedit_rc.bottom + (6.0 * scale).round() as i32;
    let pop_rc = rect(pop_x, pop_y, pop_w, pop_h);

    unsafe {
        draw_round_box(
            hdc,
            pop_rc,
            (8.0 * scale).round() as i32,
            Some(bg),
            Some(border),
        );

        let num_w = (24.0 * scale).round() as i32;
        for (i, cand) in sample_cands.iter().take(visible_rows).enumerate() {
            let top = pop_y + pop_pad + (i as i32) * row_h;
            let is_sel = i == 0;
            if is_sel {
                let r_rc = rect(pop_x + pop_pad, top + 1, pop_w - pop_pad * 2, row_h - 2);
                draw_round_box(hdc, r_rc, (6.0 * scale).round() as i32, Some(sel_bg), None);
                let bar = rect(
                    pop_x + pop_pad + 2,
                    top + (5.0 * scale).round() as i32,
                    (3.0 * scale).round().max(2.0) as i32,
                    row_h - (10.0 * scale).round() as i32,
                );
                fill_solid(hdc, bar, accent);
            }
            let num_rc = rect(pop_x + pop_pad + (10.0 * scale).round() as i32, top, num_w, row_h);
            draw_text(
                hdc,
                &format!("{}", i + 1),
                num_rc,
                small_f,
                if is_sel { accent } else { muted },
                DT_LEFT.0,
            );
            let txt_rc = rect(
                pop_x + pop_pad + num_w + (6.0 * scale).round() as i32,
                top,
                pop_w - pop_pad * 2 - num_w - (10.0 * scale).round() as i32,
                row_h,
            );
            draw_text(hdc, cand, txt_rc, main_f, text, DT_LEFT.0);
        }

        if footer_h > 0 {
            let f_rc = rect(pop_x + 1, pop_rc.bottom - footer_h, pop_w - 2, footer_h - 1);
            fill_solid(hdc, f_rc, footer_bg);
            fill_solid(hdc, rect(f_rc.left, f_rc.top, f_rc.right - f_rc.left, 1), divider);
            let tag = if live_mode { "Kotoha • Live" } else { "Kotoha" };
            draw_text(
                hdc,
                tag,
                rect(f_rc.left + (8.0 * scale).round() as i32, f_rc.top, pop_w / 2 + 20, footer_h),
                small_f,
                muted,
                DT_LEFT.0,
            );
            draw_text(
                hdc,
                &format!("1 / {} ↕", sample_cands.len()),
                rect(pop_x + pop_w / 2, f_rc.top, pop_w / 2 - (8.0 * scale).round() as i32, footer_h),
                small_f,
                muted,
                DT_RIGHT.0,
            );
        }

        // Mode indicator HUD preview card on the right side of the preview stage!
        let hud_w = (76.0 * scale).round() as i32;
        let hud_h = (60.0 * scale).round() as i32;
        let hud_x = area.right - hud_w - (26.0 * scale).round() as i32;
        let hud_y = area.top + (26.0 * scale).round() as i32;
        if hud_x > pop_rc.right + (16.0 * scale).round() as i32 {
            let label_rc = rect(
                hud_x - (24.0 * scale).round() as i32,
                hud_y - (18.0 * scale).round() as i32,
                hud_w + (48.0 * scale).round() as i32,
                (16.0 * scale).round() as i32,
            );
            draw_text(
                hdc,
                if appearance.show_mode_indicator {
                    "モード切替 HUD"
                } else {
                    "モード HUD (OFF)"
                },
                label_rc,
                small_f,
                muted,
                DT_CENTER.0,
            );
            let hud_rc = rect(hud_x, hud_y, hud_w, hud_h);
            let hud_pill = if appearance.show_mode_indicator {
                if is_dark { rgb(15, 94, 110) } else { rgb(224, 245, 241) }
            } else if is_dark {
                rgb(42, 46, 52)
            } else {
                rgb(236, 240, 244)
            };
            draw_round_box(hdc, hud_rc, (10.0 * scale).round() as i32, Some(bg), Some(border));
            let in_pad = (4.0 * scale).round() as i32;
            draw_round_box(
                hdc,
                rect(hud_x + in_pad, hud_y + in_pad, hud_w - in_pad * 2, hud_h - in_pad * 2),
                (7.0 * scale).round() as i32,
                Some(hud_pill),
                None,
            );
            let big_f = make_font("Yu Gothic UI", 22.0 * scale, 700);
            draw_text(
                hdc,
                "あ",
                rect(hud_x, hud_y + in_pad, hud_w, hud_h - (20.0 * scale).round() as i32),
                big_f,
                if appearance.show_mode_indicator { accent } else { muted },
                DT_CENTER.0,
            );
            draw_text(
                hdc,
                "ひらがな",
                rect(hud_x, hud_y + hud_h - (20.0 * scale).round() as i32, hud_w, (16.0 * scale).round() as i32),
                small_f,
                muted,
                DT_CENTER.0,
            );
            let _ = DeleteObject(big_f);
        }

        let _ = DeleteObject(main_f);
        let _ = DeleteObject(small_f);
        let _ = DeleteObject(preedit_f);
    }
}
