//! Transient floating Windows 11 Input Mode HUD (`あ` / `A` / `Live ON` / `Live OFF`).
//!
//! Briefly appears near the text caret when switching input or live-conversion modes,
//! then smoothly fades out without ever stealing keyboard focus.

use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWCP_ROUND, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateCompatibleBitmap,
    CreateCompatibleDC, CreateFontW, CreatePen, CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_PITCH,
    DeleteDC, DeleteObject, DrawTextW, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    EndPaint, FF_SWISS, FillRect, GetMonitorInfoW, GetStockObject, HFONT, InvalidateRect,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect, NULL_BRUSH, NULL_PEN,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, Rectangle, RoundRect, SRCCOPY, SelectObject,
    SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA,
    GetClientRect, GetWindowLongPtrW, KillTimer, LWA_ALPHA, RegisterClassW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOZORDER, SetLayeredWindowAttributes, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_ERASEBKGND, WM_PAINT, WM_TIMER, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows_core::PCWSTR;

use crate::ui_config::UiAppearance;

const HUD_CLASS_NAME: &str = "KotohaModeIndicatorHUD";
const TIMER_FADE: usize = 1;
const TICK_MS: u32 = 30;
const HOLD_TICKS: u32 = 22; // ~660 ms solid
const FADE_TICKS: u32 = 8; // ~240 ms smooth fade

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeBadge {
    Hiragana,
    Direct,
    LiveOn,
    LiveOff,
}

struct HudInner {
    badge: ModeBadge,
    appearance: UiAppearance,
    ticks: u32,
}

pub struct ModeIndicatorWindow {
    hwnd: HWND,
    state: Rc<RefCell<HudInner>>,
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn ensure_hud_class(hinst: HINSTANCE) {
    let class_w = to_wide_nul(HUD_CLASS_NAME);
    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(hud_wnd_proc),
        hInstance: hinst,
        lpszClassName: PCWSTR(class_w.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&wc);
    }
}

impl ModeIndicatorWindow {
    pub fn create(hinst: HINSTANCE) -> Option<Self> {
        ensure_hud_class(hinst);
        let class_w = to_wide_nul(HUD_CLASS_NAME);
        let title_w = to_wide_nul("Kotoha Mode");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT,
                PCWSTR(class_w.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                WS_POPUP,
                0,
                0,
                84,
                56,
                None,
                None,
                hinst,
                None,
            )
            .ok()?
        };

        let corner = DWMWCP_ROUND;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const corner).cast::<c_void>(),
                std::mem::size_of_val(&corner) as u32,
            );
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 245, LWA_ALPHA);
        }

        let state = Rc::new(RefCell::new(HudInner {
            badge: ModeBadge::Hiragana,
            appearance: UiAppearance::default(),
            ticks: 0,
        }));

        let raw = Rc::into_raw(Rc::clone(&state));
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
        }

        Some(Self { hwnd, state })
    }

    pub fn show(&self, badge: ModeBadge, anchor: RECT, appearance: UiAppearance) {
        if !appearance.show_mode_indicator {
            self.hide();
            return;
        }
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        let scale = if dpi >= 96 { dpi as f32 / 96.0 } else { 1.0 };

        let (base_w, base_h) = match badge {
            ModeBadge::Hiragana | ModeBadge::Direct => (72.0, 58.0),
            ModeBadge::LiveOn | ModeBadge::LiveOff => (118.0, 44.0),
        };
        let width = (base_w * scale).round() as i32;
        let height = (base_h * scale).round() as i32;

        {
            let mut inner = self.state.borrow_mut();
            inner.badge = badge;
            inner.appearance = appearance;
            inner.ticks = 0;
        }

        let dark = appearance.is_dark();
        let border = if dark { rgb(66, 78, 86) } else { rgb(206, 218, 222) };
        let (x, y) = compute_hud_position(anchor, width, height);

        unsafe {
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_BORDER_COLOR,
                (&raw const border).cast::<c_void>(),
                std::mem::size_of_val(&border) as u32,
            );
            let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), 245, LWA_ALPHA);
            let _ = SetWindowPos(
                self.hwnd,
                None,
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(self.hwnd, None, false);
            let _ = SetTimer(self.hwnd, TIMER_FADE, TICK_MS, None);
        }
    }

    pub fn hide(&self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_FADE);
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }
}

impl Drop for ModeIndicatorWindow {
    fn drop(&mut self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_FADE);
                let ptr = SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                if ptr != 0 {
                    drop(Rc::from_raw(ptr as *const RefCell<HudInner>));
                }
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND::default();
        }
    }
}

fn compute_hud_position(anchor: RECT, width: i32, height: i32) -> (i32, i32) {
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let work = unsafe {
        let hmon = MonitorFromRect(&anchor, MONITOR_DEFAULTTONEAREST);
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            mi.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        }
    };

    let gap = 8;
    let mut x = anchor.left;
    let mut y = anchor.top - height - gap;
    if y < work.top {
        y = anchor.bottom + gap;
    }
    if y + height > work.bottom {
        y = (work.bottom - height - gap).max(work.top);
    }
    if x + width > work.right {
        x = (work.right - width - gap).max(work.left);
    }
    if x < work.left {
        x = work.left + gap;
    }
    (x, y)
}

unsafe fn paint_hud(hwnd: HWND, inner: &HudInner) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    if hdc.is_invalid() {
        return;
    }

    let mut rc = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut rc) };
    let w = (rc.right - rc.left).max(1);
    let h = (rc.bottom - rc.top).max(1);

    let mem_dc = unsafe { CreateCompatibleDC(hdc) };
    let mem_bmp = unsafe { CreateCompatibleBitmap(hdc, w, h) };
    let old_bmp = unsafe { SelectObject(mem_dc, mem_bmp) };

    let dark = inner.appearance.is_dark();
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let scale = if dpi >= 96 { dpi as f32 / 96.0 } else { 1.0 };

    let (bg, border, primary, muted, pill_bg) = if dark {
        (
            rgb(30, 34, 38),
            rgb(66, 78, 86),
            rgb(244, 248, 250),
            rgb(154, 168, 176),
            match inner.badge {
                ModeBadge::Hiragana | ModeBadge::LiveOn => rgb(15, 94, 110),
                ModeBadge::Direct | ModeBadge::LiveOff => rgb(52, 58, 66),
            },
        )
    } else {
        (
            rgb(252, 253, 254),
            rgb(206, 218, 222),
            rgb(20, 28, 34),
            rgb(96, 112, 122),
            match inner.badge {
                ModeBadge::Hiragana | ModeBadge::LiveOn => rgb(224, 245, 241),
                ModeBadge::Direct | ModeBadge::LiveOff => rgb(236, 240, 244),
            },
        )
    };
    let glyph_fg = match (dark, inner.badge) {
        (true, ModeBadge::Hiragana | ModeBadge::LiveOn) => rgb(167, 243, 208),
        (false, ModeBadge::Hiragana | ModeBadge::LiveOn) => rgb(15, 118, 110),
        _ => primary,
    };

    unsafe {
        let bg_br = CreateSolidBrush(COLORREF(bg));
        FillRect(mem_dc, &rc, bg_br);
        let _ = DeleteObject(bg_br);

        let pen = CreatePen(PS_SOLID, 1, COLORREF(border));
        let null_br = GetStockObject(NULL_BRUSH);
        let op = SelectObject(mem_dc, pen);
        let ob = SelectObject(mem_dc, null_br);
        let _ = Rectangle(mem_dc, 0, 0, w, h);
        SelectObject(mem_dc, op);
        SelectObject(mem_dc, ob);
        let _ = DeleteObject(pen);

        // Inner accent pill
        let pad = (4.0 * scale).round() as i32;
        let rad = (8.0 * scale).round() as i32;
        let pill_br = CreateSolidBrush(COLORREF(pill_bg));
        let null_p = GetStockObject(NULL_PEN);
        let ob2 = SelectObject(mem_dc, pill_br);
        let op2 = SelectObject(mem_dc, null_p);
        let _ = RoundRect(mem_dc, pad, pad, w - pad, h - pad, rad, rad);
        SelectObject(mem_dc, ob2);
        SelectObject(mem_dc, op2);
        let _ = DeleteObject(pill_br);

        SetBkMode(mem_dc, TRANSPARENT);
        let face = to_wide_nul("Yu Gothic UI");

        match inner.badge {
            ModeBadge::Hiragana | ModeBadge::Direct => {
                let big_font: HFONT = CreateFontW(
                    -((24.0 * scale).round() as i32),
                    0,
                    0,
                    0,
                    700,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET.0 as u32,
                    OUT_DEFAULT_PRECIS.0 as u32,
                    CLIP_DEFAULT_PRECIS.0 as u32,
                    CLEARTYPE_QUALITY.0 as u32,
                    (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                    PCWSTR(face.as_ptr()),
                );
                let sub_font: HFONT = CreateFontW(
                    -((10.5 * scale).round() as i32),
                    0,
                    0,
                    0,
                    500,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET.0 as u32,
                    OUT_DEFAULT_PRECIS.0 as u32,
                    CLIP_DEFAULT_PRECIS.0 as u32,
                    CLEARTYPE_QUALITY.0 as u32,
                    (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                    PCWSTR(face.as_ptr()),
                );
                let (glyph_txt, sub_txt) = match inner.badge {
                    ModeBadge::Hiragana => ("あ", "ひらがな"),
                    ModeBadge::Direct => ("A", "直接入力"),
                    _ => unreachable!(),
                };

                let of = SelectObject(mem_dc, big_font);
                SetTextColor(mem_dc, COLORREF(glyph_fg));
                let mut g_w: Vec<u16> = glyph_txt.encode_utf16().collect();
                let mut g_rc = RECT {
                    left: pad,
                    top: pad + (2.0 * scale).round() as i32,
                    right: w - pad,
                    bottom: h - (18.0 * scale).round() as i32,
                };
                DrawTextW(
                    mem_dc,
                    &mut g_w,
                    &mut g_rc,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );

                SelectObject(mem_dc, sub_font);
                SetTextColor(mem_dc, COLORREF(muted));
                let mut s_w: Vec<u16> = sub_txt.encode_utf16().collect();
                let mut s_rc = RECT {
                    left: pad,
                    top: h - (20.0 * scale).round() as i32,
                    right: w - pad,
                    bottom: h - pad - (1.0 * scale).round() as i32,
                };
                DrawTextW(
                    mem_dc,
                    &mut s_w,
                    &mut s_rc,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );

                SelectObject(mem_dc, of);
                let _ = DeleteObject(big_font);
                let _ = DeleteObject(sub_font);
            }
            ModeBadge::LiveOn | ModeBadge::LiveOff => {
                let main_font: HFONT = CreateFontW(
                    -((13.5 * scale).round() as i32),
                    0,
                    0,
                    0,
                    600,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET.0 as u32,
                    OUT_DEFAULT_PRECIS.0 as u32,
                    CLIP_DEFAULT_PRECIS.0 as u32,
                    CLEARTYPE_QUALITY.0 as u32,
                    (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                    PCWSTR(face.as_ptr()),
                );
                let txt = if inner.badge == ModeBadge::LiveOn {
                    "ライブ変換 ON"
                } else {
                    "ライブ変換 OFF"
                };
                let of = SelectObject(mem_dc, main_font);
                SetTextColor(mem_dc, COLORREF(glyph_fg));
                let mut t_w: Vec<u16> = txt.encode_utf16().collect();
                let mut t_rc = RECT {
                    left: pad,
                    top: pad,
                    right: w - pad,
                    bottom: h - pad,
                };
                DrawTextW(
                    mem_dc,
                    &mut t_w,
                    &mut t_rc,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                SelectObject(mem_dc, of);
                let _ = DeleteObject(main_font);
            }
        }

        let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
        SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(mem_bmp);
        let _ = DeleteDC(mem_dc);
        let _ = EndPaint(hwnd, &ps);
    }
}

unsafe extern "system" fn hud_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    if ptr == 0 {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let state_ref = unsafe { &*(ptr as *const RefCell<HudInner>) };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            if let Ok(inner) = state_ref.try_borrow() {
                unsafe { paint_hud(hwnd, &inner) };
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_FADE {
                let mut should_hide = false;
                let mut next_alpha: Option<u8> = None;
                if let Ok(mut inner) = state_ref.try_borrow_mut() {
                    inner.ticks = inner.ticks.saturating_add(1);
                    if inner.ticks >= HOLD_TICKS + FADE_TICKS {
                        should_hide = true;
                    } else if inner.ticks > HOLD_TICKS {
                        let step = inner.ticks - HOLD_TICKS;
                        let rem = FADE_TICKS.saturating_sub(step);
                        next_alpha = Some(((245 * rem) / FADE_TICKS) as u8);
                    }
                }
                unsafe {
                    if should_hide {
                        let _ = KillTimer(hwnd, TIMER_FADE);
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    } else if let Some(a) = next_alpha {
                        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), a, LWA_ALPHA);
                    }
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
