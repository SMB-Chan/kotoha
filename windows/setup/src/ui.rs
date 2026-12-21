//! Windows 11 Fluent GUI Wizard for `kotoha-setup.exe` (Install & Uninstall).

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;

use kotoha_tsf::ui_config::{create_kotoha_brand_icon, is_windows_apps_dark_theme};
use windows::Win32::Foundation::{CloseHandle, COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWCP_ROUND, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateCompatibleBitmap,
    CreateCompatibleDC, CreateFontW, CreatePen, CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_PITCH,
    DeleteDC, DeleteObject, DrawTextW, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, Ellipse, EndPaint, FF_SWISS, FillRect, GetStockObject, HDC, HFONT,
    InvalidateRect, NULL_BRUSH, NULL_PEN, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, RoundRect,
    SRCCOPY, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow,
    DispatchMessageW, GWLP_USERDATA, GetClientRect, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, HICON, ICON_BIG, ICON_SMALL, IDC_ARROW, KillTimer, LoadCursorW, MSG,
    MoveWindow, PostQuitMessage, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, SendMessageW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, ShowWindow, TranslateMessage,
    WINDOW_EX_STYLE, WM_DESTROY, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_PAINT,
    WM_SETICON, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSW, WS_CAPTION, WS_MINIMIZEBOX, WS_OVERLAPPED,
    WS_SYSMENU,
};
use windows_core::PCWSTR;

use crate::engine::{
    APP_VERSION, InstallOptions, PayloadSource, cleanup_user_session, detect_payload_source,
    finalize_user_session, is_elevated, launch_installed_settings, poll_process, read_status,
    run_worker_install, run_worker_uninstall, spawn_elevated_worker, to_wide_nul,
};

const WIZARD_CLASS: &str = "KotohaSetupWizardWindow";
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const TIMER_POLL: usize = 1;

const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

#[derive(Clone, Copy)]
struct Palette {
    dark: bool,
    bg: u32,
    card: u32,
    border: u32,
    divider: u32,
    text: u32,
    muted: u32,
    accent: u32,
    accent_hover: u32,
    accent_soft: u32,
    accent_text: u32,
    btn_bg: u32,
    btn_hover: u32,
    danger: u32,
    danger_soft: u32,
    success: u32,
    success_soft: u32,
    track: u32,
    thumb: u32,
}

impl Palette {
    fn current() -> Self {
        if is_windows_apps_dark_theme() {
            Self {
                dark: true,
                bg: rgb(24, 26, 30),
                card: rgb(33, 36, 42),
                border: rgb(56, 62, 72),
                divider: rgb(46, 51, 60),
                text: rgb(242, 246, 250),
                muted: rgb(150, 160, 174),
                accent: rgb(20, 148, 138),
                accent_hover: rgb(26, 170, 158),
                accent_soft: rgb(20, 62, 66),
                accent_text: rgb(110, 231, 183),
                btn_bg: rgb(44, 48, 56),
                btn_hover: rgb(58, 64, 74),
                danger: rgb(248, 113, 113),
                danger_soft: rgb(72, 30, 34),
                success: rgb(52, 211, 153),
                success_soft: rgb(20, 62, 48),
                track: rgb(54, 60, 70),
                thumb: rgb(248, 250, 252),
            }
        } else {
            Self {
                dark: false,
                bg: rgb(244, 247, 250),
                card: rgb(255, 255, 255),
                border: rgb(214, 222, 230),
                divider: rgb(228, 234, 240),
                text: rgb(22, 28, 34),
                muted: rgb(96, 108, 120),
                accent: rgb(15, 118, 110),
                accent_hover: rgb(17, 138, 128),
                accent_soft: rgb(224, 245, 241),
                accent_text: rgb(15, 118, 110),
                btn_bg: rgb(245, 248, 251),
                btn_hover: rgb(232, 239, 244),
                danger: rgb(198, 40, 40),
                danger_soft: rgb(254, 236, 236),
                success: rgb(15, 134, 92),
                success_soft: rgb(224, 248, 238),
                track: rgb(208, 216, 224),
                thumb: rgb(255, 255, 255),
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Welcome,
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    ToggleAutostart,
    ToggleStartMenu,
    ToggleLaunchAfter,
    ToggleRemoveUserData,
    StartAction,
    Cancel,
    OpenSettings,
    Finish,
}

struct HitBox {
    rc: RECT,
    action: Action,
}

enum WorkerKind {
    None,
    ElevatedProcess {
        handle: HANDLE,
        status_file: PathBuf,
    },
    LocalThread {
        status_file: PathBuf,
        done: Arc<Mutex<Option<Result<(), String>>>>,
    },
}

struct WizardState {
    hwnd: HWND,
    icon: HICON,
    pal: Palette,
    scale: f32,
    uninstall_mode: bool,
    remove_user_data: bool,
    source: PayloadSource,
    opts: InstallOptions,
    screen: Screen,
    pct: u32,
    step_title: String,
    step_detail: String,
    error_msg: String,
    worker: WorkerKind,
    hovered: Option<Action>,
    tracking_mouse: bool,
    hits: Vec<HitBox>,
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

fn pt_in(rc: RECT, x: i32, y: i32) -> bool {
    x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom
}

fn make_font(px: f32, weight: i32) -> HFONT {
    let face = to_wide_nul("Yu Gothic UI");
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
            PCWSTR(face.as_ptr()),
        )
    }
}

unsafe fn draw_round(hdc: HDC, rc: RECT, rad: i32, fill: Option<u32>, border: Option<u32>) {
    unsafe {
        let br = fill.map(|c| CreateSolidBrush(COLORREF(c)));
        let pen = border.map(|c| CreatePen(PS_SOLID, 1, COLORREF(c)));
        let ob = match br {
            Some(b) => SelectObject(hdc, b),
            None => SelectObject(hdc, GetStockObject(NULL_BRUSH)),
        };
        let op = match pen {
            Some(p) => SelectObject(hdc, p),
            None => SelectObject(hdc, GetStockObject(NULL_PEN)),
        };
        let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, rad, rad);
        SelectObject(hdc, ob);
        SelectObject(hdc, op);
        if let Some(b) = br {
            let _ = DeleteObject(b);
        }
        if let Some(p) = pen {
            let _ = DeleteObject(p);
        }
    }
}

unsafe fn draw_txt(hdc: HDC, text: &str, rc: RECT, font: HFONT, col: u32, align: u32) {
    let mut w: Vec<u16> = text.encode_utf16().collect();
    let mut r = rc;
    unsafe {
        let of = SelectObject(hdc, font);
        SetTextColor(hdc, COLORREF(col));
        DrawTextW(
            hdc,
            &mut w,
            &mut r,
            windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT(
                align | DT_VCENTER.0 | DT_SINGLELINE.0 | DT_NOPREFIX.0 | DT_END_ELLIPSIS.0,
            ),
        );
        SelectObject(hdc, of);
    }
}

unsafe fn draw_toggle(hdc: HDC, rc: RECT, on: bool, hov: bool, pal: &Palette, s: f32) {
    let h = rc.bottom - rc.top;
    let col = if on {
        if hov { pal.accent_hover } else { pal.accent }
    } else if hov {
        pal.border
    } else {
        pal.track
    };
    unsafe {
        draw_round(hdc, rc, h, Some(col), None);
        let pad = (3.0 * s).round() as i32;
        let r = ((h - pad * 2) / 2).max(4);
        let cx = if on { rc.right - pad - r } else { rc.left + pad + r };
        let cy = (rc.top + rc.bottom) / 2;
        let br = CreateSolidBrush(COLORREF(pal.thumb));
        let ob = SelectObject(hdc, br);
        let op = SelectObject(hdc, GetStockObject(NULL_PEN));
        let _ = Ellipse(hdc, cx - r, cy - r, cx + r, cy + r);
        SelectObject(hdc, ob);
        SelectObject(hdc, op);
        let _ = DeleteObject(br);
    }
}

unsafe fn draw_btn(
    hdc: HDC,
    rc: RECT,
    label: &str,
    primary: bool,
    danger: bool,
    hov: bool,
    pal: &Palette,
    font: HFONT,
    s: f32,
) {
    let (fill, border, fg) = if danger {
        (
            Some(if hov { pal.danger } else { pal.danger_soft }),
            Some(pal.danger),
            if hov { rgb(255, 255, 255) } else { pal.danger },
        )
    } else if primary {
        (
            Some(if hov { pal.accent_hover } else { pal.accent }),
            None,
            rgb(252, 255, 254),
        )
    } else {
        (
            Some(if hov { pal.btn_hover } else { pal.btn_bg }),
            Some(pal.border),
            pal.text,
        )
    };
    unsafe {
        draw_round(hdc, rc, (8.0 * s).round() as i32, fill, border);
        draw_txt(hdc, label, rc, font, fg, DT_CENTER.0);
    }
}

fn apply_chrome(hwnd: HWND, dark: bool) {
    let dark_u32 = u32::from(dark);
    let corner = DWMWCP_ROUND;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark_u32).cast::<c_void>(),
            std::mem::size_of_val(&dark_u32) as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast::<c_void>(),
            std::mem::size_of_val(&corner) as u32,
        );
    }
}

fn paint_wizard(hwnd: HWND, st: &mut WizardState) {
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

    st.hits.clear();

    let mem = unsafe { CreateCompatibleDC(hdc_win) };
    let bmp = unsafe { CreateCompatibleBitmap(hdc_win, w, h) };
    let old_bmp = unsafe { SelectObject(mem, bmp) };
    unsafe {
        SetBkMode(mem, TRANSPARENT);
        let bg_br = CreateSolidBrush(COLORREF(pal.bg));
        FillRect(mem, &rc, bg_br);
        let _ = DeleteObject(bg_br);
    }

    let f_brand = make_font(22.0 * s, 700);
    let f_title = make_font(19.0 * s, 700);
    let f_head = make_font(14.5 * s, 600);
    let f_body = make_font(13.5 * s, 400);
    let f_body_b = make_font(13.5 * s, 600);
    let f_small = make_font(11.5 * s, 400);
    let f_small_b = make_font(11.5 * s, 600);

    let pad = (24.0 * s).round() as i32;
    let cw = w - pad * 2;
    let rad = (10.0 * s).round() as i32;

    // Top Hero Header
    unsafe {
        let badge_sz = (44.0 * s).round() as i32;
        let b_rc = rect(pad, (22.0 * s).round() as i32, badge_sz, badge_sz);
        draw_round(mem, b_rc, (12.0 * s).round() as i32, Some(pal.accent), None);
        draw_txt(mem, "言", b_rc, f_brand, rgb(250, 254, 253), DT_CENTER.0);

        let tx = pad + badge_sz + (14.0 * s).round() as i32;
        let heading = if st.uninstall_mode {
            "Kotoha (ことは) アンインストール"
        } else {
            "Kotoha (ことは) セットアップ"
        };
        draw_txt(mem, heading, rect(tx, (20.0 * s).round() as i32, cw - badge_sz - 120, (26.0 * s).round() as i32), f_title, pal.text, DT_LEFT.0);
        draw_txt(
            mem,
            &format!("Windows 11/10 ネイティブ日本語 IME  •  v{APP_VERSION}"),
            rect(tx, (47.0 * s).round() as i32, cw - badge_sz - 120, (18.0 * s).round() as i32),
            f_small,
            pal.muted,
            DT_LEFT.0,
        );

        if !st.uninstall_mode {
            let pill_w = (118.0 * s).round() as i32;
            let pill_rc = rect(w - pad - pill_w, (28.0 * s).round() as i32, pill_w, (24.0 * s).round() as i32);
            let (pbg, pfg) = if st.source.is_offline() {
                (pal.success_soft, pal.success)
            } else {
                (pal.accent_soft, pal.accent_text)
            };
            draw_round(mem, pill_rc, (10.0 * s).round() as i32, Some(pbg), None);
            draw_txt(mem, st.source.label(), pill_rc, f_small_b, pfg, DT_CENTER.0);
        }

        let div_br = CreateSolidBrush(COLORREF(pal.divider));
        let div_rc = rect(pad, (82.0 * s).round() as i32, cw, 1);
        FillRect(mem, &div_rc, div_br);
        let _ = DeleteObject(div_br);
    }

    let body_y = (98.0 * s).round() as i32;
    let btn_h = (36.0 * s).round() as i32;
    let btn_y = h - pad - btn_h;

    match st.screen {
        Screen::Welcome => unsafe {
            if st.uninstall_mode {
                let info_rc = rect(pad, body_y, cw, (84.0 * s).round() as i32);
                draw_round(mem, info_rc, rad, Some(pal.card), Some(pal.border));
                draw_txt(
                    mem,
                    "Kotoha TSF IME とバックグラウンド常駐プログラムを削除します。",
                    rect(pad + (16.0 * s).round() as i32, body_y + (16.0 * s).round() as i32, cw - 32, (22.0 * s).round() as i32),
                    f_body_b,
                    pal.text,
                    DT_LEFT.0,
                );
                draw_txt(
                    mem,
                    "既定ではユーザー辞書・学習履歴 (%APPDATA%\\kotoha) は安全のため保持されます。",
                    rect(pad + (16.0 * s).round() as i32, body_y + (44.0 * s).round() as i32, cw - 32, (20.0 * s).round() as i32),
                    f_small,
                    pal.muted,
                    DT_LEFT.0,
                );

                let opt_y = info_rc.bottom + (16.0 * s).round() as i32;
                let opt_rc = rect(pad, opt_y, cw, (58.0 * s).round() as i32);
                draw_round(mem, opt_rc, rad, Some(pal.card), Some(pal.border));
                let tog_w = (42.0 * s).round() as i32;
                let tog_h = (22.0 * s).round() as i32;
                draw_txt(mem, "ユーザー辞書・学習履歴も完全に削除する", rect(pad + (16.0 * s).round() as i32, opt_y + (9.0 * s).round() as i32, cw - 90, (20.0 * s).round() as i32), f_body_b, pal.text, DT_LEFT.0);
                draw_txt(mem, "%APPDATA%\\kotoha と %LOCALAPPDATA%\\kotoha を削除します", rect(pad + (16.0 * s).round() as i32, opt_y + (30.0 * s).round() as i32, cw - 90, (18.0 * s).round() as i32), f_small, pal.muted, DT_LEFT.0);
                draw_toggle(mem, rect(opt_rc.right - (16.0 * s).round() as i32 - tog_w, opt_y + (18.0 * s).round() as i32, tog_w, tog_h), st.remove_user_data, st.hovered == Some(Action::ToggleRemoveUserData), &pal, s);
                st.hits.push(HitBox { rc: opt_rc, action: Action::ToggleRemoveUserData });

                let ok_rc = rect(w - pad - (154.0 * s).round() as i32, btn_y, (154.0 * s).round() as i32, btn_h);
                let can_rc = rect(ok_rc.left - (10.0 * s).round() as i32 - (96.0 * s).round() as i32, btn_y, (96.0 * s).round() as i32, btn_h);
                draw_btn(mem, can_rc, "キャンセル", false, false, st.hovered == Some(Action::Cancel), &pal, f_body, s);
                draw_btn(mem, ok_rc, "アンインストール", false, true, st.hovered == Some(Action::StartAction), &pal, f_body_b, s);
                st.hits.push(HitBox { rc: can_rc, action: Action::Cancel });
                st.hits.push(HitBox { rc: ok_rc, action: Action::StartAction });
            } else {
                // Highlight box
                let info_h = (74.0 * s).round() as i32;
                let info_rc = rect(pad, body_y, cw, info_h);
                draw_round(mem, info_rc, rad, Some(pal.card), Some(pal.border));
                draw_txt(
                    mem,
                    "Mozc 128万語辞書 + Zenz v3.2 ニューラル変換 • 完全オフライン動作",
                    rect(pad + (16.0 * s).round() as i32, body_y + (12.0 * s).round() as i32, cw - 32, (20.0 * s).round() as i32),
                    f_body_b,
                    pal.text,
                    DT_LEFT.0,
                );
                let sub = format!(
                    "インストール先: {}  （Git / Rust / Python 不要）",
                    st.opts.install_dir.display()
                );
                draw_txt(
                    mem,
                    &sub,
                    rect(pad + (16.0 * s).round() as i32, body_y + (38.0 * s).round() as i32, cw - 32, (20.0 * s).round() as i32),
                    f_small,
                    pal.muted,
                    DT_LEFT.0,
                );

                // Options Card (3 toggles)
                let opt_y = info_rc.bottom + (14.0 * s).round() as i32;
                let row_h = (54.0 * s).round() as i32;
                let opt_rc = rect(pad, opt_y, cw, row_h * 3);
                draw_round(mem, opt_rc, rad, Some(pal.card), Some(pal.border));
                let tog_w = (42.0 * s).round() as i32;
                let tog_h = (22.0 * s).round() as i32;

                let items = [
                    (
                        "Windows ログイン時に自動起動",
                        "サインイン時に Kotoha デーモンとトレイを自動起動します（推奨）",
                        st.opts.autostart,
                        Action::ToggleAutostart,
                    ),
                    (
                        "スタートメニューへショートカットを作成",
                        "「Kotoha 設定」と「Kotoha 単語登録」をスタートメニューに追加します",
                        st.opts.start_menu,
                        Action::ToggleStartMenu,
                    ),
                    (
                        "完了後にすぐ Kotoha を起動する",
                        "インストール直後から Win+Space で Kotoha を使い始められます",
                        st.opts.launch_after,
                        Action::ToggleLaunchAfter,
                    ),
                ];

                for (i, (title, sub_t, on, act)) in items.into_iter().enumerate() {
                    let ry = opt_y + (i as i32) * row_h;
                    let r_rc = rect(pad, ry, cw, row_h);
                    draw_txt(mem, title, rect(pad + (16.0 * s).round() as i32, ry + (8.0 * s).round() as i32, cw - 92, (20.0 * s).round() as i32), f_body_b, pal.text, DT_LEFT.0);
                    draw_txt(mem, sub_t, rect(pad + (16.0 * s).round() as i32, ry + (28.0 * s).round() as i32, cw - 92, (18.0 * s).round() as i32), f_small, pal.muted, DT_LEFT.0);
                    draw_toggle(mem, rect(opt_rc.right - (16.0 * s).round() as i32 - tog_w, ry + (row_h - tog_h) / 2, tog_w, tog_h), on, st.hovered == Some(act), &pal, s);
                    if i < 2 {
                        let dbr = CreateSolidBrush(COLORREF(pal.divider));
                        let drc = rect(pad + (14.0 * s).round() as i32, ry + row_h - 1, cw - (28.0 * s).round() as i32, 1);
                        FillRect(mem, &drc, dbr);
                        let _ = DeleteObject(dbr);
                    }
                    st.hits.push(HitBox { rc: r_rc, action: act });
                }

                // Subtle license note
                draw_txt(
                    mem,
                    "ライセンス: Kotoha (MIT/Apache-2.0) • Mozc (BSD-3) • llama.cpp (MIT) • Zenz (CC BY-SA 4.0)",
                    rect(pad, opt_rc.bottom + (10.0 * s).round() as i32, cw, (18.0 * s).round() as i32),
                    f_small,
                    pal.muted,
                    DT_LEFT.0,
                );

                // Bottom buttons
                let go_label = if is_elevated() {
                    "インストール開始"
                } else {
                    "管理者権限でインストール"
                };
                let go_w = (190.0 * s).round() as i32;
                let can_w = (96.0 * s).round() as i32;
                let ok_rc = rect(w - pad - go_w, btn_y, go_w, btn_h);
                let can_rc = rect(ok_rc.left - (10.0 * s).round() as i32 - can_w, btn_y, can_w, btn_h);
                draw_btn(mem, can_rc, "キャンセル", false, false, st.hovered == Some(Action::Cancel), &pal, f_body, s);
                draw_btn(mem, ok_rc, go_label, true, false, st.hovered == Some(Action::StartAction), &pal, f_body_b, s);
                st.hits.push(HitBox { rc: can_rc, action: Action::Cancel });
                st.hits.push(HitBox { rc: ok_rc, action: Action::StartAction });
            }
        },
        Screen::Running => unsafe {
            let card_h = (170.0 * s).round() as i32;
            let card_rc = rect(pad, body_y + (20.0 * s).round() as i32, cw, card_h);
            draw_round(mem, card_rc, rad, Some(pal.card), Some(pal.border));

            draw_txt(
                mem,
                &st.step_title,
                rect(pad + (20.0 * s).round() as i32, card_rc.top + (26.0 * s).round() as i32, cw - (90.0 * s).round() as i32, (24.0 * s).round() as i32),
                f_head,
                pal.text,
                DT_LEFT.0,
            );
            draw_txt(
                mem,
                &format!("{}%", st.pct.min(100)),
                rect(card_rc.right - (76.0 * s).round() as i32, card_rc.top + (26.0 * s).round() as i32, (56.0 * s).round() as i32, (24.0 * s).round() as i32),
                f_head,
                pal.accent_text,
                DT_CENTER.0,
            );

            // Progress track & fill
            let bar_x = pad + (20.0 * s).round() as i32;
            let bar_w = cw - (40.0 * s).round() as i32;
            let bar_y = card_rc.top + (68.0 * s).round() as i32;
            let bar_h = (12.0 * s).round() as i32;
            draw_round(mem, rect(bar_x, bar_y, bar_w, bar_h), bar_h, Some(pal.track), None);
            let fill_w = ((bar_w as u32 * st.pct.min(100)) / 100).max(bar_h as u32) as i32;
            draw_round(mem, rect(bar_x, bar_y, fill_w.min(bar_w), bar_h), bar_h, Some(pal.accent), None);

            draw_txt(
                mem,
                &st.step_detail,
                rect(bar_x, bar_y + (26.0 * s).round() as i32, bar_w, (22.0 * s).round() as i32),
                f_small,
                pal.muted,
                DT_LEFT.0,
            );
            draw_txt(
                mem,
                "完了までウィンドウを閉じずにお待ちください...",
                rect(bar_x, card_rc.bottom - (32.0 * s).round() as i32, bar_w, (20.0 * s).round() as i32),
                f_small,
                pal.muted,
                DT_LEFT.0,
            );
        },
        Screen::Done => unsafe {
            let card_h = (224.0 * s).round() as i32;
            let card_rc = rect(pad, body_y, cw, card_h);
            draw_round(mem, card_rc, rad, Some(pal.card), Some(pal.border));

            let badge = rect(pad + (18.0 * s).round() as i32, card_rc.top + (18.0 * s).round() as i32, (74.0 * s).round() as i32, (24.0 * s).round() as i32);
            draw_round(mem, badge, (10.0 * s).round() as i32, Some(pal.success_soft), None);
            draw_txt(mem, "完了", badge, f_small_b, pal.success, DT_CENTER.0);

            let done_title = if st.uninstall_mode {
                "Kotoha のアンインストールが完了しました"
            } else {
                "Kotoha のインストールが完了しました！"
            };
            draw_txt(
                mem,
                done_title,
                rect(badge.right + (12.0 * s).round() as i32, card_rc.top + (16.0 * s).round() as i32, cw - (120.0 * s).round() as i32, (28.0 * s).round() as i32),
                f_head,
                pal.text,
                DT_LEFT.0,
            );

            let tips: &[&str] = if st.uninstall_mode {
                &[
                    "• Windows TSF IME 登録とアプリ一覧から Kotoha を削除しました。",
                    "• 実行中アプリが DLL を保持していた場合はサインアウト後に完全解放されます。",
                    "• ご利用ありがとうございました。",
                ]
            } else {
                &[
                    "1. Win + Space を押して「Kotoha (ことは)」へ切り替えてください。",
                    "2. 半角/全角・Alt+~・Ctrl+Space で あ ↔ A 切替、Ctrl+L でライブ変換切替。",
                    "3. タスクバーの「あ」や通知領域の「言」から単語登録・設定をいつでも開けます。",
                    "4. アンインストールは Windows「設定 → アプリ」からワンクリックで行えます。",
                ]
            };
            for (i, line) in tips.iter().enumerate() {
                draw_txt(
                    mem,
                    line,
                    rect(pad + (20.0 * s).round() as i32, card_rc.top + (62.0 * s).round() as i32 + (i as i32) * (34.0 * s).round() as i32, cw - 40, (24.0 * s).round() as i32),
                    f_body,
                    pal.text,
                    DT_LEFT.0,
                );
            }

            let fin_rc = rect(w - pad - (110.0 * s).round() as i32, btn_y, (110.0 * s).round() as i32, btn_h);
            draw_btn(mem, fin_rc, "完了", true, false, st.hovered == Some(Action::Finish), &pal, f_body_b, s);
            st.hits.push(HitBox { rc: fin_rc, action: Action::Finish });

            if !st.uninstall_mode {
                let set_rc = rect(fin_rc.left - (10.0 * s).round() as i32 - (150.0 * s).round() as i32, btn_y, (150.0 * s).round() as i32, btn_h);
                draw_btn(mem, set_rc, "Kotoha 設定を開く", false, false, st.hovered == Some(Action::OpenSettings), &pal, f_body, s);
                st.hits.push(HitBox { rc: set_rc, action: Action::OpenSettings });
            }
        },
        Screen::Failed => unsafe {
            let card_rc = rect(pad, body_y, cw, (180.0 * s).round() as i32);
            draw_round(mem, card_rc, rad, Some(pal.card), Some(pal.danger));
            draw_txt(
                mem,
                "処理を完了できませんでした",
                rect(pad + (18.0 * s).round() as i32, card_rc.top + (20.0 * s).round() as i32, cw - 36, (26.0 * s).round() as i32),
                f_head,
                pal.danger,
                DT_LEFT.0,
            );
            draw_txt(
                mem,
                &st.error_msg,
                rect(pad + (18.0 * s).round() as i32, card_rc.top + (56.0 * s).round() as i32, cw - 36, (24.0 * s).round() as i32),
                f_body,
                pal.text,
                DT_LEFT.0,
            );
            draw_txt(
                mem,
                "インターネット接続や管理者権限（UAC）をご確認の上、もう一度お試しください。",
                rect(pad + (18.0 * s).round() as i32, card_rc.top + (94.0 * s).round() as i32, cw - 36, (22.0 * s).round() as i32),
                f_small,
                pal.muted,
                DT_LEFT.0,
            );

            let close_rc = rect(w - pad - (110.0 * s).round() as i32, btn_y, (110.0 * s).round() as i32, btn_h);
            draw_btn(mem, close_rc, "閉じる", false, false, st.hovered == Some(Action::Cancel), &pal, f_body, s);
            st.hits.push(HitBox { rc: close_rc, action: Action::Cancel });
        },
    }

    unsafe {
        let _ = DeleteObject(f_brand);
        let _ = DeleteObject(f_title);
        let _ = DeleteObject(f_head);
        let _ = DeleteObject(f_body);
        let _ = DeleteObject(f_body_b);
        let _ = DeleteObject(f_small);
        let _ = DeleteObject(f_small_b);
        let _ = BitBlt(hdc_win, 0, 0, w, h, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old_bmp);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem);
        let _ = EndPaint(hwnd, &ps);
    }
}

fn begin_worker(st: &mut WizardState) {
    let status_file = std::env::temp_dir().join(format!("kotoha-setup-status-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&status_file);

    st.screen = Screen::Running;
    st.pct = 5;
    st.step_title = if st.uninstall_mode {
        "アンインストールを開始しています...".to_string()
    } else {
        "インストールを開始しています...".to_string()
    };
    st.step_detail = "管理者権限でシステム変更を準備しています".to_string();

    if is_elevated() {
        let done: Arc<Mutex<Option<Result<(), String>>>> = Arc::new(Mutex::new(None));
        let done_c = Arc::clone(&done);
        let sf = status_file.clone();
        let uninst = st.uninstall_mode;
        let opts = st.opts.clone();
        thread::spawn(move || {
            let res = if uninst {
                run_worker_uninstall(Some(&sf))
            } else {
                run_worker_install(&opts, Some(&sf))
            };
            *done_c.lock().unwrap() = Some(res.map_err(|e| e.to_string()));
        });
        st.worker = WorkerKind::LocalThread { status_file, done };
    } else {
        let args = if st.uninstall_mode {
            format!("--worker-uninstall --status-file \"{}\"", status_file.display())
        } else {
            let mut a = format!(
                "--worker-install --install-dir \"{}\" --status-file \"{}\"",
                st.opts.install_dir.display(),
                status_file.display()
            );
            if st.opts.force_online {
                a.push_str(" --online");
            }
            if let Some(ref p) = st.opts.payload_arg {
                a.push_str(&format!(" --payload \"{}\"", p.display()));
            }
            a
        };
        match spawn_elevated_worker(&args) {
            Ok(handle) => {
                st.worker = WorkerKind::ElevatedProcess { handle, status_file };
            }
            Err(e) => {
                st.screen = Screen::Failed;
                st.error_msg = e.to_string();
                return;
            }
        }
    }

    unsafe {
        let _ = SetTimer(st.hwnd, TIMER_POLL, 120, None);
        let _ = InvalidateRect(st.hwnd, None, false);
    }
}

fn poll_worker_tick(st: &mut WizardState) {
    let mut finished: Option<Result<(), String>> = None;
    match &st.worker {
        WorkerKind::None => return,
        WorkerKind::ElevatedProcess { handle, status_file } => {
            if let Some((pct, title, detail)) = read_status(status_file) {
                st.pct = pct;
                st.step_title = title;
                st.step_detail = detail;
            }
            if let Some(code) = poll_process(*handle) {
                unsafe {
                    let _ = CloseHandle(*handle);
                }
                let _ = std::fs::remove_file(status_file);
                finished = Some(if code == 0 {
                    Ok(())
                } else {
                    Err(format!("管理者ワーカーがエラー終了しました (exit={code})"))
                });
            }
        }
        WorkerKind::LocalThread { status_file, done } => {
            if let Some((pct, title, detail)) = read_status(status_file) {
                st.pct = pct;
                st.step_title = title;
                st.step_detail = detail;
            }
            if let Ok(mut g) = done.try_lock() {
                if let Some(res) = g.take() {
                    let _ = std::fs::remove_file(status_file);
                    finished = Some(res);
                }
            }
        }
    }

    if let Some(res) = finished {
        st.worker = WorkerKind::None;
        unsafe {
            let _ = KillTimer(st.hwnd, TIMER_POLL);
        }
        match res {
            Ok(()) => {
                if st.uninstall_mode {
                    cleanup_user_session(st.remove_user_data);
                } else {
                    finalize_user_session(&st.opts);
                }
                st.pct = 100;
                st.screen = Screen::Done;
            }
            Err(err) => {
                st.screen = Screen::Failed;
                st.error_msg = err;
            }
        }
    }

    unsafe {
        let _ = InvalidateRect(st.hwnd, None, false);
    }
}

unsafe extern "system" fn wizard_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    if ptr == 0 {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let cell = unsafe { &*(ptr as *const RefCell<WizardState>) };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            if let Ok(mut st) = cell.try_borrow_mut() {
                paint_wizard(hwnd, &mut st);
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.pal = Palette::current();
                apply_chrome(hwnd, st.pal.dark);
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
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
                let hit = st.hits.iter().find(|h| pt_in(h.rc, x, y)).map(|h| h.action);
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
            let act = cell
                .try_borrow()
                .ok()
                .and_then(|st| st.hits.iter().find(|h| pt_in(h.rc, x, y)).map(|h| h.action));
            if let Some(a) = act {
                if let Ok(mut st) = cell.try_borrow_mut() {
                    match a {
                        Action::ToggleAutostart => st.opts.autostart = !st.opts.autostart,
                        Action::ToggleStartMenu => st.opts.start_menu = !st.opts.start_menu,
                        Action::ToggleLaunchAfter => st.opts.launch_after = !st.opts.launch_after,
                        Action::ToggleRemoveUserData => st.remove_user_data = !st.remove_user_data,
                        Action::StartAction => begin_worker(&mut st),
                        Action::OpenSettings => {
                            launch_installed_settings(&st.opts.install_dir);
                            unsafe {
                                let _ = DestroyWindow(hwnd);
                            }
                            return LRESULT(0);
                        }
                        Action::Cancel | Action::Finish => {
                            unsafe {
                                let _ = DestroyWindow(hwnd);
                            }
                            return LRESULT(0);
                        }
                    }
                    unsafe {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_POLL {
                if let Ok(mut st) = cell.try_borrow_mut() {
                    poll_worker_tick(&mut st);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe {
                let _ = KillTimer(hwnd, TIMER_POLL);
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub fn run_wizard(hinst: HINSTANCE, uninstall_mode: bool, opts: InstallOptions) {
    let class_w = to_wide_nul(WIZARD_CLASS);
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };
    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wizard_wnd_proc),
        hInstance: hinst,
        hCursor: cursor,
        lpszClassName: PCWSTR(class_w.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&wc);
    }

    let title_str = if uninstall_mode {
        "Kotoha (ことは) アンインストール"
    } else {
        "Kotoha (ことは) セットアップ"
    };
    let title_w = to_wide_nul(title_str);
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
    let scr_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let scr_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };

    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            style,
            (scr_w - 580) / 2,
            (scr_h - 480) / 2,
            580,
            480,
            None,
            None,
            hinst,
            None,
        )
    }) else {
        return;
    };

    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let scale = if dpi >= 96 { dpi as f32 / 96.0 } else { 1.0 };
    let w = (580.0 * scale).round() as i32;
    let h = (470.0 * scale).round() as i32;
    unsafe {
        let _ = MoveWindow(hwnd, ((scr_w - w) / 2).max(16), ((scr_h - h) / 2).max(16), w, h, false);
    }

    let pal = Palette::current();
    apply_chrome(hwnd, pal.dark);
    let icon = create_kotoha_brand_icon(true).unwrap_or_default();
    if !icon.0.is_null() {
        unsafe {
            SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(icon.0 as isize));
            SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(icon.0 as isize));
        }
    }

    let source = detect_payload_source(opts.payload_arg.as_deref(), opts.force_online);
    let state = Box::new(RefCell::new(WizardState {
        hwnd,
        icon,
        pal,
        scale,
        uninstall_mode,
        remove_user_data: false,
        source,
        opts,
        screen: Screen::Welcome,
        pct: 0,
        step_title: String::new(),
        step_detail: String::new(),
        error_msg: String::new(),
        worker: WorkerKind::None,
        hovered: None,
        tracking_mouse: false,
        hits: Vec::new(),
    }));

    let raw = Box::into_raw(state);
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let boxed = Box::from_raw(raw);
        let st = boxed.into_inner();
        if !st.icon.0.is_null() {
            let _ = DestroyIcon(st.icon);
        }
    }
}
