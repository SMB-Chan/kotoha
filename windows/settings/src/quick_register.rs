//! Compact standalone Windows 11 Fluent dialog for Quick Word Registration (`--register`).
//!
//! Accessible from the Windows taskbar language bar (`あ`/`A` -> 単語登録...),
//! the system tray menu, or `.\kotoha.cmd register`.

use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, Ordering};

use kotoha_tsf::client::DaemonClient;
use kotoha_tsf::ui_config::create_kotoha_brand_icon;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, DT_CENTER, DT_LEFT, EndPaint, HBRUSH, HDC, HFONT,
    InvalidateRect, PAINTSTRUCT, SetBkColor, SetTextColor,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE, VK_RETURN, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow,
    DispatchMessageW, ES_AUTOHSCROLL, GWLP_USERDATA, GWLP_WNDPROC, GetClientRect, GetMessageW,
    GetSystemMetrics, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, HICON, HMENU,
    ICON_BIG, ICON_SMALL, IDC_ARROW, LoadCursorW, MoveWindow, PostMessageW, PostQuitMessage,
    RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, SendMessageW, SetWindowLongPtrW,
    SetWindowTextW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
    WM_CTLCOLOREDIT, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE,
    WM_PAINT, WM_SETFONT, WM_SETICON, WM_SETTINGCHANGE, WM_SIZE, WM_TIMER, WNDCLASSW, WS_CAPTION,
    WS_CHILD, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, CallWindowProcW,
};
use windows_core::PCWSTR;

use crate::data::{
    POS_OPTIONS, add_user_word_live, read_short_clipboard_text, to_wide_nul,
};
use crate::theme::{
    ButtonStyle, DoubleBuffer, FontSet, Palette, apply_window_chrome, draw_button, draw_round_box,
    draw_text, draw_toggle, fill_solid, make_font, pt_in_rect, rect,
};

const QUICK_CLASS: &str = "KotohaQuickRegisterWindow";
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const WM_QUICK_SUBMIT: u32 = WM_APP + 20;
const WM_QUICK_CANCEL: u32 = WM_APP + 21;
const WM_QUICK_NEXT_FIELD: u32 = WM_APP + 22;
const TIMER_TOAST: usize = 1;

const ID_EDIT_READING: isize = 101;
const ID_EDIT_SURFACE: isize = 102;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuickAction {
    Pos(usize),
    ToggleKeepOpen,
    PasteClipboard,
    OpenDictTool,
    Submit,
    Cancel,
}

struct HitBox {
    rc: RECT,
    action: QuickAction,
}

struct QuickState {
    hwnd: HWND,
    edit_reading: HWND,
    edit_surface: HWND,
    edit_font: HFONT,
    edit_brush: HBRUSH,
    icon: HICON,
    pal: Palette,
    scale: f32,
    pos_idx: usize,
    keep_open: bool,
    hovered: Option<QuickAction>,
    tracking_mouse: bool,
    hits: Vec<HitBox>,
    status_msg: Option<(String, bool)>,
    client: DaemonClient,
    open_dict_after: bool,
}

static ORIG_EDIT_PROC: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_KEYDOWN {
        let vk = (wparam.0 & 0xFFFF) as u16;
        let parent = unsafe { windows::Win32::UI::WindowsAndMessaging::GetParent(hwnd) };
        if let Ok(p) = parent {
            if vk == VK_RETURN.0 {
                unsafe {
                    let _ = PostMessageW(p, WM_QUICK_SUBMIT, WPARAM(0), LPARAM(0));
                }
                return LRESULT(0);
            } else if vk == VK_ESCAPE.0 {
                unsafe {
                    let _ = PostMessageW(p, WM_QUICK_CANCEL, WPARAM(0), LPARAM(0));
                }
                return LRESULT(0);
            } else if vk == VK_TAB.0 {
                unsafe {
                    let _ = PostMessageW(p, WM_QUICK_NEXT_FIELD, WPARAM(hwnd.0 as usize), LPARAM(0));
                }
                return LRESULT(0);
            }
        }
    }
    let orig = ORIG_EDIT_PROC.load(Ordering::Relaxed);
    unsafe {
        if orig != 0 {
            let proc_fn: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT =
                std::mem::transmute(orig);
            CallWindowProcW(Some(proc_fn), hwnd, msg, wparam, lparam)
        } else {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

fn get_edit_text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let got = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..got as usize])
    }
}

fn set_edit_text(hwnd: HWND, s: &str) {
    let w = to_wide_nul(s);
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(w.as_ptr()));
    }
}

fn layout_edits(st: &QuickState, w: i32) {
    let s = st.scale;
    let pad = (22.0 * s).round() as i32;
    let field_w = w - pad * 2;
    let box_h = (34.0 * s).round() as i32;
    let inset_x = (10.0 * s).round() as i32;
    let inset_y = (7.0 * s).round() as i32;

    let y1 = (88.0 * s).round() as i32;
    let y2 = (156.0 * s).round() as i32;
    unsafe {
        let _ = MoveWindow(
            st.edit_reading,
            pad + inset_x,
            y1 + inset_y,
            field_w - inset_x * 2,
            box_h - inset_y * 2,
            true,
        );
        let _ = MoveWindow(
            st.edit_surface,
            pad + inset_x,
            y2 + inset_y,
            field_w - inset_x * 2,
            box_h - inset_y * 2,
            true,
        );
    }
}

fn paint_quick(hwnd: HWND, st: &mut QuickState) {
    let mut ps = PAINTSTRUCT::default();
    let hdc_win = unsafe { BeginPaint(hwnd, &mut ps) };
    if hdc_win.is_invalid() {
        return;
    }

    let mut rc = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut rc) };
    let w = (rc.right - rc.left).max(1);
    let h = (rc.bottom - rc.top).max(1);
    let s = st.scale;
    let pal = st.pal;
    let fonts = FontSet::new(s);

    st.hits.clear();

    let db = unsafe { DoubleBuffer::new(hdc_win, w, h) };
    let hdc = db.hdc;

    unsafe {
        fill_solid(hdc, rc, pal.window_bg);

        let pad = (22.0 * s).round() as i32;
        let field_w = w - pad * 2;
        let box_h = (34.0 * s).round() as i32;

        // Title + subtitle
        draw_text(
            hdc,
            "単語登録",
            rect(pad, (16.0 * s).round() as i32, field_w, (28.0 * s).round() as i32),
            fonts.title,
            pal.text,
            DT_LEFT.0,
        );
        draw_text(
            hdc,
            "Kotoha ユーザー辞書へ登録し、変換に優先反映します",
            rect(pad, (44.0 * s).round() as i32, field_w, (18.0 * s).round() as i32),
            fonts.small,
            pal.muted,
            DT_LEFT.0,
        );

        // Reading field label & rounded border
        let y1 = (88.0 * s).round() as i32;
        draw_text(
            hdc,
            "よみ（ひらがな）",
            rect(pad, y1 - (21.0 * s).round() as i32, field_w, (18.0 * s).round() as i32),
            fonts.small_bold,
            pal.text,
            DT_LEFT.0,
        );
        draw_round_box(
            hdc,
            rect(pad, y1, field_w, box_h),
            (8.0 * s).round() as i32,
            Some(pal.input_bg),
            Some(pal.border),
        );

        // Surface field label + clipboard paste link & rounded border
        let y2 = (156.0 * s).round() as i32;
        draw_text(
            hdc,
            "表記（変換後の単語）",
            rect(pad, y2 - (21.0 * s).round() as i32, field_w - (130.0 * s).round() as i32, (18.0 * s).round() as i32),
            fonts.small_bold,
            pal.text,
            DT_LEFT.0,
        );
        let clip_rc = rect(
            w - pad - (124.0 * s).round() as i32,
            y2 - (24.0 * s).round() as i32,
            (124.0 * s).round() as i32,
            (22.0 * s).round() as i32,
        );
        draw_button(
            hdc,
            clip_rc,
            "クリップボード貼付",
            ButtonStyle::Ghost,
            st.hovered == Some(QuickAction::PasteClipboard),
            &pal,
            fonts.small,
            s,
        );
        st.hits.push(HitBox {
            rc: clip_rc,
            action: QuickAction::PasteClipboard,
        });

        draw_round_box(
            hdc,
            rect(pad, y2, field_w, box_h),
            (8.0 * s).round() as i32,
            Some(pal.input_bg),
            Some(pal.border),
        );

        // POS selector pills (2 rows x 4)
        let y_pos = (206.0 * s).round() as i32;
        draw_text(
            hdc,
            "品詞",
            rect(pad, y_pos, field_w, (18.0 * s).round() as i32),
            fonts.small_bold,
            pal.text,
            DT_LEFT.0,
        );
        let gap = (6.0 * s).round() as i32;
        let pill_w = (field_w - gap * 3) / 4;
        let pill_h = (28.0 * s).round() as i32;
        for (i, &(_, ja)) in POS_OPTIONS.iter().enumerate() {
            let row = (i / 4) as i32;
            let col = (i % 4) as i32;
            let prc = rect(
                pad + col * (pill_w + gap),
                y_pos + (22.0 * s).round() as i32 + row * (pill_h + gap),
                pill_w,
                pill_h,
            );
            let active = st.pos_idx == i;
            let hovered = st.hovered == Some(QuickAction::Pos(i));
            let fill = if active {
                Some(pal.accent_soft)
            } else if hovered {
                Some(pal.btn_hover)
            } else {
                Some(pal.card_bg)
            };
            let border = Some(if active { pal.accent } else { pal.border });
            let fg = if active { pal.accent_text } else { pal.text };
            draw_round_box(hdc, prc, (7.0 * s).round() as i32, fill, border);
            draw_text(
                hdc,
                ja,
                prc,
                if active { fonts.small_bold } else { fonts.small },
                fg,
                DT_CENTER.0,
            );
            st.hits.push(HitBox {
                rc: prc,
                action: QuickAction::Pos(i),
            });
        }

        // Keep-open toggle + status feedback
        let y_opt = y_pos + (22.0 * s).round() as i32 + 2 * (pill_h + gap) + (6.0 * s).round() as i32;
        let tog_w = (38.0 * s).round() as i32;
        let tog_h = (20.0 * s).round() as i32;
        let tog_rc = rect(pad, y_opt + (2.0 * s).round() as i32, tog_w, tog_h);
        draw_toggle(
            hdc,
            tog_rc,
            st.keep_open,
            st.hovered == Some(QuickAction::ToggleKeepOpen),
            &pal,
            s,
        );
        let tog_hit = rect(pad, y_opt, (180.0 * s).round() as i32, (26.0 * s).round() as i32);
        draw_text(
            hdc,
            "続けて別の単語を登録",
            rect(pad + tog_w + (8.0 * s).round() as i32, y_opt, (180.0 * s).round() as i32, (24.0 * s).round() as i32),
            fonts.small,
            pal.text,
            DT_LEFT.0,
        );
        st.hits.push(HitBox {
            rc: tog_hit,
            action: QuickAction::ToggleKeepOpen,
        });

        // Inline toast message
        if let Some((ref msg, ok)) = st.status_msg {
            let msg_rc = rect(
                pad,
                y_opt + (28.0 * s).round() as i32,
                field_w,
                (22.0 * s).round() as i32,
            );
            draw_text(
                hdc,
                msg,
                msg_rc,
                fonts.small_bold,
                if ok { pal.success } else { pal.danger },
                DT_LEFT.0,
            );
        }

        // Bottom action bar
        let btn_h = (34.0 * s).round() as i32;
        let btn_y = h - pad - btn_h;
        let dict_rc = rect(pad, btn_y, (124.0 * s).round() as i32, btn_h);
        draw_button(
            hdc,
            dict_rc,
            "辞書ツールを開く",
            ButtonStyle::Ghost,
            st.hovered == Some(QuickAction::OpenDictTool),
            &pal,
            fonts.small,
            s,
        );
        st.hits.push(HitBox {
            rc: dict_rc,
            action: QuickAction::OpenDictTool,
        });

        let submit_w = (108.0 * s).round() as i32;
        let cancel_w = (84.0 * s).round() as i32;
        let submit_rc = rect(w - pad - submit_w, btn_y, submit_w, btn_h);
        let cancel_rc = rect(submit_rc.left - gap - cancel_w, btn_y, cancel_w, btn_h);

        draw_button(
            hdc,
            cancel_rc,
            "閉じる",
            ButtonStyle::Secondary,
            st.hovered == Some(QuickAction::Cancel),
            &pal,
            fonts.body,
            s,
        );
        draw_button(
            hdc,
            submit_rc,
            "登録",
            ButtonStyle::Primary,
            st.hovered == Some(QuickAction::Submit),
            &pal,
            fonts.body_bold,
            s,
        );
        st.hits.push(HitBox {
            rc: cancel_rc,
            action: QuickAction::Cancel,
        });
        st.hits.push(HitBox {
            rc: submit_rc,
            action: QuickAction::Submit,
        });

        db.flush();
        let _ = EndPaint(hwnd, &ps);
    }
}

fn handle_submit(st: &mut QuickState) {
    let reading = get_edit_text(st.edit_reading).trim().to_string();
    let surface = get_edit_text(st.edit_surface).trim().to_string();
    if reading.is_empty() || surface.is_empty() {
        st.status_msg = Some(("「よみ」と「表記」の両方を入力してください。".to_string(), false));
        unsafe {
            let _ = InvalidateRect(st.hwnd, None, false);
        }
        return;
    }
    let pos_code = POS_OPTIONS.get(st.pos_idx).map(|x| x.0).unwrap_or("noun");
    let live_ok = add_user_word_live(&mut st.client, &reading, &surface, pos_code);
    let msg = if live_ok {
        format!("登録しました: {reading} → {surface}（即時反映）")
    } else {
        format!("辞書ファイルへ保存しました: {reading} → {surface}")
    };
    if st.keep_open {
        st.status_msg = Some((msg, true));
        set_edit_text(st.edit_reading, "");
        set_edit_text(st.edit_surface, "");
        unsafe {
            let _ = SetFocus(st.edit_reading);
            let _ = InvalidateRect(st.hwnd, None, false);
            let _ = windows::Win32::UI::WindowsAndMessaging::SetTimer(st.hwnd, TIMER_TOAST, 3500, None);
        }
    } else {
        unsafe {
            let _ = DestroyWindow(st.hwnd);
        }
    }
}

unsafe extern "system" fn quick_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    if ptr == 0 {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let cell = unsafe { &*(ptr as *const RefCell<QuickState>) };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            if let Ok(st) = cell.try_borrow() {
                let w = (lparam.0 & 0xFFFF) as i16 as i32;
                layout_edits(&st, w);
            }
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            if let Ok(mut st) = cell.try_borrow_mut() {
                paint_quick(hwnd, &mut st);
            }
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            if let Ok(st) = cell.try_borrow() {
                let hdc = HDC(wparam.0 as *mut std::ffi::c_void);
                unsafe {
                    SetTextColor(hdc, COLORREF(st.pal.text));
                    SetBkColor(hdc, COLORREF(st.pal.input_bg));
                }
                return LRESULT(st.edit_brush.0 as isize);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_SETTINGCHANGE => {
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.pal = Palette::current();
                apply_window_chrome(hwnd, st.pal.dark);
                unsafe {
                    let _ = DeleteObject(st.edit_brush);
                    st.edit_brush = CreateSolidBrush(COLORREF(st.pal.input_bg));
                    let _ = InvalidateRect(hwnd, None, false);
                    let _ = InvalidateRect(st.edit_reading, None, true);
                    let _ = InvalidateRect(st.edit_surface, None, true);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut changed = false;
            let mut need_track = false;
            if let Ok(mut st) = cell.try_borrow_mut() {
                if !st.tracking_mouse {
                    st.tracking_mouse = true;
                    need_track = true;
                }
                let hit = st
                    .hits
                    .iter()
                    .find(|h| pt_in_rect(h.rc, x, y))
                    .map(|h| h.action);
                if hit != st.hovered {
                    st.hovered = hit;
                    changed = true;
                }
            }
            if need_track {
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
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.tracking_mouse = false;
                if st.hovered.is_some() {
                    st.hovered = None;
                    unsafe {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let action = cell
                .try_borrow()
                .ok()
                .and_then(|st| st.hits.iter().find(|h| pt_in_rect(h.rc, x, y)).map(|h| h.action));
            if let Some(act) = action {
                if let Ok(mut st) = cell.try_borrow_mut() {
                    match act {
                        QuickAction::Pos(i) => {
                            st.pos_idx = i;
                            unsafe {
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                        QuickAction::ToggleKeepOpen => {
                            st.keep_open = !st.keep_open;
                            unsafe {
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                        QuickAction::PasteClipboard => {
                            if let Some(txt) = read_short_clipboard_text() {
                                set_edit_text(st.edit_surface, &txt);
                                st.status_msg = Some(("クリップボードから表記を貼り付けました。".to_string(), true));
                            } else {
                                st.status_msg = Some(("クリップボードに短いテキストがありません。".to_string(), false));
                            }
                            unsafe {
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                        QuickAction::OpenDictTool => {
                            st.open_dict_after = true;
                            unsafe {
                                let _ = DestroyWindow(hwnd);
                            }
                        }
                        QuickAction::Submit => handle_submit(&mut st),
                        QuickAction::Cancel => unsafe {
                            let _ = DestroyWindow(hwnd);
                        },
                    }
                }
            }
            LRESULT(0)
        }
        WM_QUICK_SUBMIT => {
            if let Ok(mut st) = cell.try_borrow_mut() {
                handle_submit(&mut st);
            }
            LRESULT(0)
        }
        WM_QUICK_CANCEL => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_QUICK_NEXT_FIELD => {
            if let Ok(st) = cell.try_borrow() {
                let cur = wparam.0 as *mut std::ffi::c_void;
                let next = if cur == st.edit_reading.0 {
                    st.edit_surface
                } else {
                    st.edit_reading
                };
                unsafe {
                    let _ = SetFocus(next);
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_TOAST {
                if let Ok(mut st) = cell.try_borrow_mut() {
                    st.status_msg = None;
                }
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(hwnd, TIMER_TOAST);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Run the standalone Quick Word Registration dialog.
/// Returns `true` if the user clicked "辞書ツールを開く" so main can transition to Settings.
pub fn run_quick_register(
    hinst: HINSTANCE,
    initial_reading: Option<&str>,
    initial_surface: Option<&str>,
) -> bool {
    let class_w = to_wide_nul(QUICK_CLASS);
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };
    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(quick_wnd_proc),
        hInstance: hinst,
        hCursor: cursor,
        lpszClassName: PCWSTR(class_w.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&wc);
    }

    let title_w = to_wide_nul("Kotoha — 単語登録");
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
    let scr_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let scr_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    let init_w = 480;
    let init_h = 444;
    let x = ((scr_w - init_w) / 2).max(40);
    let y = ((scr_h - init_h) / 2).max(40);

    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            style,
            x,
            y,
            init_w,
            init_h,
            None,
            None,
            hinst,
            None,
        )
    }) else {
        return false;
    };

    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let scale = if dpi >= 96 { dpi as f32 / 96.0 } else { 1.0 };
    let w = (460.0 * scale).round() as i32;
    let h = (444.0 * scale).round() as i32;
    let cx = ((scr_w - w) / 2).max(20);
    let cy = ((scr_h - h) / 2).max(20);
    unsafe {
        let _ = MoveWindow(hwnd, cx, cy, w, h, false);
    }

    let pal = Palette::current();
    apply_window_chrome(hwnd, pal.dark);
    let icon = create_kotoha_brand_icon(true).unwrap_or_default();
    if !icon.0.is_null() {
        unsafe {
            SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(icon.0 as isize));
            SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(icon.0 as isize));
        }
    }

    let edit_cls = to_wide_nul("EDIT");
    let empty_w = to_wide_nul("");
    let edit_style = WINDOW_STYLE(
        WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | ES_AUTOHSCROLL as u32,
    );
    let edit_reading = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR(empty_w.as_ptr()),
            edit_style,
            0,
            0,
            100,
            24,
            hwnd,
            HMENU(ID_EDIT_READING as *mut std::ffi::c_void),
            hinst,
            None,
        )
        .unwrap_or_default()
    };
    let edit_surface = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR(empty_w.as_ptr()),
            edit_style,
            0,
            0,
            100,
            24,
            hwnd,
            HMENU(ID_EDIT_SURFACE as *mut std::ffi::c_void),
            hinst,
            None,
        )
        .unwrap_or_default()
    };

    let edit_font = make_font("Yu Gothic UI", 14.0 * scale, 400);
    let edit_brush = unsafe { CreateSolidBrush(COLORREF(pal.input_bg)) };
    unsafe {
        SendMessageW(edit_reading, WM_SETFONT, WPARAM(edit_font.0 as usize), LPARAM(1));
        SendMessageW(edit_surface, WM_SETFONT, WPARAM(edit_font.0 as usize), LPARAM(1));
        let prev = SetWindowLongPtrW(edit_reading, GWLP_WNDPROC, edit_subclass_proc as *const () as isize);
        if prev != 0 {
            let _ = ORIG_EDIT_PROC.compare_exchange(0, prev, Ordering::Relaxed, Ordering::Relaxed);
        }
        let _ = SetWindowLongPtrW(edit_surface, GWLP_WNDPROC, edit_subclass_proc as *const () as isize);
    }

    if let Some(r) = initial_reading {
        set_edit_text(edit_reading, r);
    }
    if let Some(s) = initial_surface {
        set_edit_text(edit_surface, s);
    }

    let state = Box::new(RefCell::new(QuickState {
        hwnd,
        edit_reading,
        edit_surface,
        edit_font,
        edit_brush,
        icon,
        pal,
        scale,
        pos_idx: 0,
        keep_open: false,
        hovered: None,
        tracking_mouse: false,
        hits: Vec::new(),
        status_msg: None,
        client: DaemonClient::new(),
        open_dict_after: false,
    }));

    let mut client_rc = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut client_rc) };
    layout_edits(&state.borrow(), client_rc.right - client_rc.left);

    let raw = Box::into_raw(state);
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetFocus(edit_reading);
    }

    let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let boxed = Box::from_raw(raw);
        let st = boxed.into_inner();
        let open_dict = st.open_dict_after;
        let _ = DeleteObject(st.edit_font);
        let _ = DeleteObject(st.edit_brush);
        if !st.icon.0.is_null() {
            let _ = DestroyIcon(st.icon);
        }
        open_dict
    }
}
