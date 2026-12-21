//! Modern Windows 11 floating candidate popup window (GDI double-buffered + DWM rounded corners).
//!
//! - Uses `WS_POPUP | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` so it never steals focus.
//! - Adapts to user theme preference (`Auto` / `Light` / `Dark`), font size, page size, footer toggle,
//!   and per-monitor DPI.
//! - Supports mouse hover tracking (`WM_MOUSELEAVE`), click selection, and mouse wheel scrolling.

use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWCP_ROUND, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateCompatibleBitmap,
    CreateCompatibleDC, CreateFontW, CreatePen, CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_PITCH,
    DeleteDC, DeleteObject, DrawTextW, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    EndPaint, FF_SWISS, FillRect, GetMonitorInfoW, GetStockObject, HBRUSH, HFONT, InvalidateRect,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect, NULL_BRUSH, NULL_PEN,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, Rectangle, RoundRect, SRCCOPY, SelectObject,
    SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA,
    GetClientRect, GetWindowLongPtrW, IDC_ARROW, LoadCursorW, RegisterClassW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    WM_ERASEBKGND, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows_core::PCWSTR;

use crate::ui_config::{UiAppearance, is_windows_apps_dark_theme};

const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const CLASS_NAME: &str = "KotohaCandidateWindow";

pub type CandidateSelectCallback = Rc<dyn Fn(usize)>;
pub type CandidateScrollCallback = Rc<dyn Fn(i32)>;

struct Inner {
    candidates: Vec<String>,
    selected: usize,
    hovered: Option<usize>,
    tracking_mouse: bool,
    live_mode: bool,
    appearance: UiAppearance,
    row_height: i32,
    pad: i32,
    footer_height: i32,
    on_select: Option<CandidateSelectCallback>,
    on_scroll: Option<CandidateScrollCallback>,
}

pub struct CandidateWindow {
    hwnd: HWND,
    state: Rc<RefCell<Inner>>,
}

struct ThemePalette {
    bg: u32,
    border: u32,
    divider: u32,
    text: u32,
    muted: u32,
    sel_bg: u32,
    hover_bg: u32,
    accent: u32,
    footer_bg: u32,
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

pub fn is_windows_dark_theme() -> bool {
    is_windows_apps_dark_theme()
}

fn palette(appearance: UiAppearance) -> ThemePalette {
    if appearance.is_dark() {
        ThemePalette {
            bg: rgb(30, 32, 36),
            border: rgb(62, 70, 78),
            divider: rgb(48, 54, 60),
            text: rgb(244, 246, 248),
            muted: rgb(150, 160, 170),
            sel_bg: rgb(24, 64, 72),
            hover_bg: rgb(42, 46, 54),
            accent: rgb(52, 211, 153),
            footer_bg: rgb(24, 26, 30),
        }
    } else {
        ThemePalette {
            bg: rgb(252, 253, 254),
            border: rgb(206, 214, 222),
            divider: rgb(228, 234, 240),
            text: rgb(22, 26, 30),
            muted: rgb(104, 114, 126),
            sel_bg: rgb(226, 244, 241),
            hover_bg: rgb(241, 246, 248),
            accent: rgb(15, 118, 110),
            footer_bg: rgb(245, 247, 250),
        }
    }
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn ensure_window_class(hinst: HINSTANCE) {
    let class_w = to_wide_nul(CLASS_NAME);
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };
    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinst,
        hCursor: cursor,
        lpszClassName: PCWSTR(class_w.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&wc);
    }
}

impl CandidateWindow {
    pub fn create(
        hinst: HINSTANCE,
        on_select: CandidateSelectCallback,
        on_scroll: CandidateScrollCallback,
    ) -> Option<Self> {
        ensure_window_class(hinst);
        let class_w = to_wide_nul(CLASS_NAME);
        let title_w = to_wide_nul("Kotoha Candidates");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                PCWSTR(class_w.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                WS_POPUP,
                0,
                0,
                260,
                220,
                None,
                None,
                hinst,
                None,
            )
            .ok()?
        };

        // Enable Windows 11 rounded corners when available.
        let corner = DWMWCP_ROUND;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const corner).cast::<c_void>(),
                std::mem::size_of_val(&corner) as u32,
            );
        }

        let state = Rc::new(RefCell::new(Inner {
            candidates: Vec::new(),
            selected: 0,
            hovered: None,
            tracking_mouse: false,
            live_mode: true,
            appearance: UiAppearance::default(),
            row_height: 30,
            pad: 6,
            footer_height: 24,
            on_select: Some(on_select),
            on_scroll: Some(on_scroll),
        }));

        let raw = Rc::into_raw(Rc::clone(&state));
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
        }

        Some(Self { hwnd, state })
    }

    pub fn update_and_show(
        &self,
        candidates: &[String],
        selected: usize,
        live_mode: bool,
        anchor: RECT,
        appearance: UiAppearance,
    ) {
        if candidates.is_empty() {
            self.hide();
            return;
        }

        let page_size = appearance.page_size.clamp(5, 9);
        let font_pt = appearance.font_size.clamp(11, 22) as f32;

        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        let scale = if dpi >= 96 { dpi as f32 / 96.0 } else { 1.0 };
        let row_h = ((font_pt * 2.0 + 2.0) * scale).round() as i32;
        let pad = (6.0 * scale).round() as i32;
        let footer_h = if appearance.show_footer {
            (25.0 * scale).round() as i32
        } else {
            0
        };

        let page_start = (selected / page_size) * page_size;
        let page_count = candidates.len().saturating_sub(page_start).min(page_size);

        let max_chars = candidates[page_start..page_start + page_count]
            .iter()
            .map(|c| {
                c.chars()
                    .map(|ch| if ch.is_ascii() { 1usize } else { 2usize })
                    .sum::<usize>()
            })
            .max()
            .unwrap_or(8);

        let char_px = font_pt * 0.66;
        let width = ((max_chars as f32 * char_px + 84.0) * scale)
            .clamp(220.0 * scale, 560.0 * scale)
            .round() as i32;
        let height = pad * 2 + (page_count as i32) * row_h + footer_h;

        {
            let mut inner = self.state.borrow_mut();
            inner.candidates = candidates.to_vec();
            inner.selected = selected.min(candidates.len().saturating_sub(1));
            inner.hovered = None;
            inner.tracking_mouse = false;
            inner.live_mode = live_mode;
            inner.appearance = appearance;
            inner.row_height = row_h;
            inner.pad = pad;
            inner.footer_height = footer_h;
        }

        // Update DWM border color for current theme.
        let pal = palette(appearance);
        unsafe {
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_BORDER_COLOR,
                (&raw const pal.border).cast::<c_void>(),
                std::mem::size_of_val(&pal.border) as u32,
            );
        }

        // Position cleanly near caret without clipping off-screen.
        let (x, y) = compute_popup_position(anchor, width, height);
        unsafe {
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
        }
    }

    pub fn hide(&self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }
}

impl Drop for CandidateWindow {
    fn drop(&mut self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let ptr = SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                if ptr != 0 {
                    drop(Rc::from_raw(ptr as *const RefCell<Inner>));
                }
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND::default();
        }
    }
}

fn compute_popup_position(anchor: RECT, width: i32, height: i32) -> (i32, i32) {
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

    let gap = 4;
    let mut x = anchor.left;
    let mut y = anchor.bottom + gap;

    if y + height > work.bottom {
        let above = anchor.top - height - gap;
        if above >= work.top {
            y = above;
        } else {
            y = (work.bottom - height).max(work.top);
        }
    }
    if x + width > work.right {
        x = (work.right - width).max(work.left);
    }
    if x < work.left {
        x = work.left;
    }
    (x, y)
}

fn hit_test_row(inner: &Inner, y: i32) -> Option<usize> {
    if y < inner.pad {
        return None;
    }
    let page_size = inner.appearance.page_size.clamp(5, 9);
    let rel = (y - inner.pad) / inner.row_height.max(1);
    if rel < 0 {
        return None;
    }
    let page_start = (inner.selected / page_size) * page_size;
    let idx = page_start + rel as usize;
    if rel < page_size as i32 && idx < inner.candidates.len() {
        Some(idx)
    } else {
        None
    }
}

unsafe fn paint_window(hwnd: HWND, inner: &Inner) {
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

    let pal = palette(inner.appearance);
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let scale = if dpi >= 96 { dpi as f32 / 96.0 } else { 1.0 };
    let font_pt = inner.appearance.font_size.clamp(11, 22) as f32;
    let page_size = inner.appearance.page_size.clamp(5, 9);

    // Background + border
    let bg_brush = unsafe { CreateSolidBrush(COLORREF(pal.bg)) };
    unsafe {
        FillRect(mem_dc, &rc, bg_brush);
        let _ = DeleteObject(bg_brush);
    }

    let border_pen = unsafe { CreatePen(PS_SOLID, 1, COLORREF(pal.border)) };
    let null_brush = unsafe { GetStockObject(NULL_BRUSH) };
    let old_pen = unsafe { SelectObject(mem_dc, border_pen) };
    let old_brush = unsafe { SelectObject(mem_dc, null_brush) };
    unsafe {
        let _ = Rectangle(mem_dc, 0, 0, w, h);
        SelectObject(mem_dc, old_pen);
        SelectObject(mem_dc, old_brush);
        let _ = DeleteObject(border_pen);
    }

    let font_face = to_wide_nul("Yu Gothic UI");
    let main_font: HFONT = unsafe {
        CreateFontW(
            -((font_pt * scale).round() as i32),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(font_face.as_ptr()),
        )
    };
    let small_font: HFONT = unsafe {
        CreateFontW(
            -((11.5 * scale).round() as i32),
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
            PCWSTR(font_face.as_ptr()),
        )
    };

    unsafe {
        SetBkMode(mem_dc, TRANSPARENT);
    }

    let page_start = (inner.selected / page_size) * page_size;
    let page_end = (page_start + page_size).min(inner.candidates.len());
    let num_col_w = (26.0 * scale).round() as i32;
    let radius = (6.0 * scale).round() as i32;

    for (row_idx, cand_idx) in (page_start..page_end).enumerate() {
        let top = inner.pad + (row_idx as i32) * inner.row_height;
        let bottom = top + inner.row_height;
        let is_sel = cand_idx == inner.selected;
        let is_hover = inner.hovered == Some(cand_idx);

        if is_sel || is_hover {
            let row_brush: HBRUSH = unsafe {
                CreateSolidBrush(COLORREF(if is_sel { pal.sel_bg } else { pal.hover_bg }))
            };
            let null_p = unsafe { GetStockObject(NULL_PEN) };
            let ob = unsafe { SelectObject(mem_dc, row_brush) };
            let op = unsafe { SelectObject(mem_dc, null_p) };
            unsafe {
                let _ = RoundRect(
                    mem_dc,
                    inner.pad,
                    top + 1,
                    w - inner.pad,
                    bottom - 1,
                    radius,
                    radius,
                );
                SelectObject(mem_dc, ob);
                SelectObject(mem_dc, op);
                let _ = DeleteObject(row_brush);
            }
            if is_sel {
                let acc_brush = unsafe { CreateSolidBrush(COLORREF(pal.accent)) };
                let bar_w = (3.0 * scale).round() as i32;
                let bar = RECT {
                    left: inner.pad + 2,
                    top: top + (6.0 * scale).round() as i32,
                    right: inner.pad + 2 + bar_w,
                    bottom: bottom - (6.0 * scale).round() as i32,
                };
                unsafe {
                    FillRect(mem_dc, &bar, acc_brush);
                    let _ = DeleteObject(acc_brush);
                }
            }
        }

        // Row number 1..page_size
        let old_f = unsafe { SelectObject(mem_dc, small_font) };
        unsafe {
            SetTextColor(mem_dc, COLORREF(if is_sel { pal.accent } else { pal.muted }));
        }
        let mut num_w: Vec<u16> = format!("{}", row_idx + 1).encode_utf16().collect();
        let mut num_rc = RECT {
            left: inner.pad + (10.0 * scale).round() as i32,
            top,
            right: inner.pad + num_col_w + (2.0 * scale).round() as i32,
            bottom,
        };
        unsafe {
            DrawTextW(
                mem_dc,
                &mut num_w,
                &mut num_rc,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }

        // Candidate surface text
        unsafe {
            SelectObject(mem_dc, main_font);
            SetTextColor(mem_dc, COLORREF(pal.text));
        }
        let mut cand_w: Vec<u16> = inner.candidates[cand_idx].encode_utf16().collect();
        let mut text_rc = RECT {
            left: inner.pad + num_col_w + (6.0 * scale).round() as i32,
            top,
            right: w - inner.pad - (6.0 * scale).round() as i32,
            bottom,
        };
        unsafe {
            DrawTextW(
                mem_dc,
                &mut cand_w,
                &mut text_rc,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            SelectObject(mem_dc, old_f);
        }
    }

    // Optional footer bar
    if inner.footer_height > 0 {
        let footer_rc = RECT {
            left: 1,
            top: h - inner.footer_height,
            right: w - 1,
            bottom: h - 1,
        };
        let footer_brush = unsafe { CreateSolidBrush(COLORREF(pal.footer_bg)) };
        let div_brush = unsafe { CreateSolidBrush(COLORREF(pal.divider)) };
        let div_rc = RECT {
            left: 1,
            top: footer_rc.top,
            right: w - 1,
            bottom: footer_rc.top + 1,
        };
        unsafe {
            FillRect(mem_dc, &footer_rc, footer_brush);
            FillRect(mem_dc, &div_rc, div_brush);
            let _ = DeleteObject(footer_brush);
            let _ = DeleteObject(div_brush);
        }

        let old_f = unsafe { SelectObject(mem_dc, small_font) };
        unsafe {
            SetTextColor(mem_dc, COLORREF(pal.muted));
        }
        let live_tag = if inner.live_mode {
            "Kotoha  •  Live"
        } else {
            "Kotoha"
        };
        let mut left_w: Vec<u16> = live_tag.encode_utf16().collect();
        let mut left_rc = RECT {
            left: inner.pad + 4,
            top: footer_rc.top + 1,
            right: w / 2 + 28,
            bottom: footer_rc.bottom,
        };
        unsafe {
            DrawTextW(
                mem_dc,
                &mut left_w,
                &mut left_rc,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }

        let total = inner.candidates.len();
        let pages = total.div_ceil(page_size);
        let right_txt = if pages > 1 {
            format!("{} / {}  ↕", inner.selected + 1, total)
        } else {
            format!("{} / {}", inner.selected + 1, total)
        };
        let mut right_w: Vec<u16> = right_txt.encode_utf16().collect();
        let mut right_rc = RECT {
            left: w / 2,
            top: footer_rc.top + 1,
            right: w - inner.pad - 4,
            bottom: footer_rc.bottom,
        };
        unsafe {
            DrawTextW(
                mem_dc,
                &mut right_w,
                &mut right_rc,
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            SelectObject(mem_dc, old_f);
        }
    }

    unsafe {
        let _ = DeleteObject(main_font);
        let _ = DeleteObject(small_font);
        let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
        SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(mem_bmp);
        let _ = DeleteDC(mem_dc);
        let _ = EndPaint(hwnd, &ps);
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    if ptr == 0 {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let state_ref = unsafe { &*(ptr as *const RefCell<Inner>) };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            if let Ok(inner) = state_ref.try_borrow() {
                unsafe { paint_window(hwnd, &inner) };
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut changed = false;
            let mut start_track = false;
            if let Ok(mut inner) = state_ref.try_borrow_mut() {
                if !inner.tracking_mouse {
                    inner.tracking_mouse = true;
                    start_track = true;
                }
                let hit = hit_test_row(&inner, y);
                if hit != inner.hovered {
                    inner.hovered = hit;
                    changed = true;
                }
            }
            if start_track {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut tme);
                }
            }
            if changed {
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            let mut changed = false;
            if let Ok(mut inner) = state_ref.try_borrow_mut() {
                inner.tracking_mouse = false;
                if inner.hovered.is_some() {
                    inner.hovered = None;
                    changed = true;
                }
            }
            if changed {
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let pt = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            let _ = pt.x;
            let action = state_ref.try_borrow().ok().and_then(|inner| {
                let idx = hit_test_row(&inner, pt.y)?;
                let cb = inner.on_select.as_ref().map(Rc::clone)?;
                Some((cb, idx))
            });
            if let Some((cb, idx)) = action {
                cb(idx);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let cb = state_ref
                .try_borrow()
                .ok()
                .and_then(|inner| inner.on_scroll.as_ref().map(Rc::clone));
            if let Some(cb) = cb {
                cb(if delta < 0 { 1 } else { -1 });
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
