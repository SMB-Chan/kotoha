//! Full Windows 11 Fluent Settings, Appearance, User Dictionary, Learning History,
//! Shortcuts Guide, and Diagnostics & Live Conversion Test window (`kotoha-settings.exe`).

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};

use kotoha_tsf::client::DaemonClient;
use kotoha_tsf::mode_indicator::{ModeBadge, ModeIndicatorWindow};
use kotoha_tsf::ui_config::{ThemeMode, create_kotoha_brand_icon};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, DT_CENTER, DT_LEFT, DT_RIGHT, EndPaint, HBRUSH,
    HDC, HFONT, InvalidateRect, PAINTSTRUCT, SetBkColor, SetTextColor,
};
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT,
    OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DispatchMessageW, ES_AUTOHSCROLL, FindWindowW, GWLP_USERDATA, GWLP_WNDPROC, GetClientRect,
    GetMessageW, GetParent, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, HICON, HMENU, ICON_BIG, ICON_SMALL, IDC_ARROW, IDYES,
    KillTimer, LoadCursorW, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, MSG, MessageBoxW, MoveWindow,
    PostMessageW, PostQuitMessage, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_RESTORE,
    SW_SHOW, SendMessageW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowTextW,
    ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_COMMAND,
    WM_CTLCOLOREDIT, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_SETFONT, WM_SETICON,
    WM_SETTINGCHANGE, WM_SIZE, WM_TIMER, WNDCLASSW, WS_CHILD, WS_OVERLAPPEDWINDOW, WS_TABSTOP,
    MINMAXINFO,
};
use windows_core::{PCWSTR, PWSTR};

use crate::data::{
    CorrectionItem, DoctorSnapshot, KotohaConfig, POS_OPTIONS, PreviewResult, UserWord,
    clear_memory, collect_doctor_snapshot, config_dir, delete_correction, find_repo_root,
    format_commas, import_tsv_into_user_dict, load_corrections, load_user_dict, local_data_dir,
    normalize_pos_code, open_folder, pos_code_to_ja, restart_daemon, run_convert_preview,
    save_user_dict, save_user_dict_to, set_autostart, start_daemon, stop_daemon, to_wide_nul,
};
use crate::quick_register::run_quick_register;
use crate::theme::{
    ButtonStyle, DoubleBuffer, FontSet, Palette, apply_window_chrome, draw_badge, draw_button,
    draw_candidate_preview, draw_circle, draw_round_box, draw_text, draw_toggle, fill_solid,
    make_font, pt_in_rect, rect, rgb,
};

const SETTINGS_CLASS: &str = "KotohaSettingsMainWindow";
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const WM_SWITCH_PAGE: u32 = WM_APP + 30;
const WM_EDIT_ENTER: u32 = WM_APP + 31;
const WM_EDIT_ESCAPE: u32 = WM_APP + 32;
const EN_CHANGE_CODE: u32 = 0x0300;

const TIMER_TOAST: usize = 1;
const TIMER_STATUS: usize = 2;

const ID_DICT_READING: isize = 201;
const ID_DICT_SURFACE: isize = 202;
const ID_DICT_SEARCH: isize = 203;
const ID_LEARN_SEARCH: isize = 204;
const ID_DIAG_CTX: isize = 205;
const ID_DIAG_READING: isize = 206;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    General = 0,
    Appearance = 1,
    Dict = 2,
    Learning = 3,
    Shortcuts = 4,
    Diagnostics = 5,
}

impl Page {
    pub fn from_cli(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "appearance" | "ui" | "theme" => Self::Appearance,
            "dict" | "dictionary" | "user_dict" => Self::Dict,
            "learning" | "memory" | "history" => Self::Learning,
            "shortcuts" | "keys" | "keymap" | "help" => Self::Shortcuts,
            "diagnostics" | "diag" | "doctor" | "test" => Self::Diagnostics,
            _ => Self::General,
        }
    }

    pub fn from_usize(v: usize) -> Self {
        match v {
            1 => Self::Appearance,
            2 => Self::Dict,
            3 => Self::Learning,
            4 => Self::Shortcuts,
            5 => Self::Diagnostics,
            _ => Self::General,
        }
    }

    const ALL: [(Page, &'static str, &'static str); 6] = [
        (Page::General, "一般", "入力体験・推論・自動起動"),
        (Page::Appearance, "外観・表示", "候補ウィンドウ・モード HUD"),
        (Page::Dict, "ユーザー辞書", "単語の登録・編集・インポート"),
        (Page::Learning, "学習・訂正履歴", "確定後訂正メモリの管理"),
        (Page::Shortcuts, "キー操作ガイド", "ショートカットと便利機能"),
        (Page::Diagnostics, "診断・変換テスト", "稼働状況・レイテンシ確認"),
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Nav(Page),
    OpenQuickRegister,
    // General
    DaemonStart,
    DaemonRestart,
    DaemonStop,
    DaemonReload,
    ToggleLive,
    ToggleShiftEn,
    ToggleEmoji,
    SetPunct(u8), // 0=jp, 1=en, 2=mixed
    SetSpace(u8), // 0=half, 1=full
    ToggleAutostart,
    StepThreads(i32),
    StepBranches(i32),
    StepMargin(i32),
    ResetDefaults,
    OpenConfigFolder,
    OpenLocalFolder,
    // Appearance
    SetTheme(u8), // 0=auto, 1=light, 2=dark
    StepFontSize(i32),
    StepPageSize(i32),
    ToggleFooter,
    ToggleModeHud,
    TestHud,
    // Dict
    CyclePos,
    DictSubmit,
    DictCancelEdit,
    DictImport,
    DictExport,
    DictRefresh,
    DictEditRow(usize),
    DictDeleteRow(usize),
    // Learning
    LearnRefresh,
    LearnClearAll,
    LearnDeleteRow(usize),
    // Diagnostics
    DiagRunTest,
    DiagPreset(usize),
    DiagRefresh,
}

struct HitBox {
    rc: RECT,
    action: Action,
}

struct Edits {
    dict_reading: HWND,
    dict_surface: HWND,
    dict_search: HWND,
    learn_search: HWND,
    diag_ctx: HWND,
    diag_reading: HWND,
}

impl Edits {
    fn all(&self) -> [HWND; 6] {
        [
            self.dict_reading,
            self.dict_surface,
            self.dict_search,
            self.learn_search,
            self.diag_ctx,
            self.diag_reading,
        ]
    }
}

struct AppState {
    hwnd: HWND,
    edits: Edits,
    edit_font: HFONT,
    edit_brush: HBRUSH,
    icon: HICON,
    hud_preview: Option<ModeIndicatorWindow>,
    hud_flip: bool,
    pal: Palette,
    scale: f32,
    page: Page,
    scroll_y: i32,
    content_h: i32,
    viewport_h: i32,
    hovered: Option<Action>,
    tracking_mouse: bool,
    hits: Vec<HitBox>,
    toast: Option<(String, bool)>,
    repo_root: PathBuf,
    client: DaemonClient,
    cfg: KotohaConfig,
    needs_restart: bool,
    doctor: DoctorSnapshot,
    user_words: Vec<UserWord>,
    dict_pos_idx: usize,
    dict_editing: Option<(String, String)>, // original (reading, surface)
    dict_filter: String,
    learned_readings: usize,
    corrections: Vec<CorrectionItem>,
    learn_filter: String,
    preview: Option<PreviewResult>,
}

static ORIG_APP_EDIT_PROC: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn app_edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_KEYDOWN {
        let vk = (wparam.0 & 0xFFFF) as u16;
        if let Ok(parent) = unsafe { GetParent(hwnd) } {
            if vk == VK_RETURN.0 {
                unsafe {
                    let _ = PostMessageW(parent, WM_EDIT_ENTER, WPARAM(hwnd.0 as usize), LPARAM(0));
                }
                return LRESULT(0);
            } else if vk == VK_ESCAPE.0 {
                unsafe {
                    let _ = PostMessageW(parent, WM_EDIT_ESCAPE, WPARAM(hwnd.0 as usize), LPARAM(0));
                }
                return LRESULT(0);
            }
        }
    }
    let orig = ORIG_APP_EDIT_PROC.load(Ordering::Relaxed);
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

fn show_toast(st: &mut AppState, msg: impl Into<String>, ok: bool) {
    st.toast = Some((msg.into(), ok));
    unsafe {
        let _ = SetTimer(st.hwnd, TIMER_TOAST, 3600, None);
        let _ = InvalidateRect(st.hwnd, None, false);
    }
}

fn save_and_reload_config(st: &mut AppState, restart_hint: bool) {
    if let Err(e) = st.cfg.save() {
        show_toast(st, format!("設定の保存に失敗しました: {e}"), false);
        return;
    }
    if restart_hint {
        st.needs_restart = true;
    }
    let reloaded = st.client.send_reload("settings").is_some_and(|r| r.ok);
    st.doctor = collect_doctor_snapshot(&mut st.client, &st.repo_root);
    if restart_hint {
        show_toast(
            st,
            "設定を保存しました（スレッド/分岐設定はデーモン再起動後に反映されます）。",
            true,
        );
    } else if reloaded {
        show_toast(st, "設定を保存し、実行中の Kotoha へ即時反映しました。", true);
    } else {
        show_toast(st, "設定を保存しました（次回デーモン起動時に反映されます）。", true);
    }
}

fn update_edit_visibility_and_layout(st: &AppState, w: i32, _h: i32) {
    let s = st.scale;
    let sidebar_w = (224.0 * s).round() as i32;
    let pad = (24.0 * s).round() as i32;
    let cx = sidebar_w + pad;
    let cw = (w - sidebar_w - pad * 2).max(260);
    let inset_x = (9.0 * s).round() as i32;
    let inset_y = (6.0 * s).round() as i32;
    let box_h = (32.0 * s).round() as i32;

    for e in st.edits.all() {
        unsafe {
            let _ = ShowWindow(e, SW_HIDE);
        }
    }

    match st.page {
        Page::Dict => {
            // Card 1: Reading + Surface + POS + Submit
            let card_y = (78.0 * s).round() as i32;
            let row_y = card_y + (34.0 * s).round() as i32;
            let inner_x = cx + (14.0 * s).round() as i32;
            let gap = (8.0 * s).round() as i32;
            let pos_w = (82.0 * s).round() as i32;
            let btn_w = (76.0 * s).round() as i32;
            let cancel_w = if st.dict_editing.is_some() {
                (76.0 * s).round() as i32 + gap
            } else {
                0
            };
            let avail = (cw - (28.0 * s).round() as i32 - pos_w - btn_w - cancel_w - gap * 3).max(160);
            let read_w = (avail * 42) / 100;
            let surf_w = avail - read_w;

            let search_y = card_y + (108.0 * s).round() as i32;
            let search_w = (cw - (330.0 * s).round() as i32).max(150);

            unsafe {
                let _ = MoveWindow(
                    st.edits.dict_reading,
                    inner_x + inset_x,
                    row_y + inset_y,
                    (read_w - inset_x * 2).max(40),
                    box_h - inset_y * 2,
                    true,
                );
                let _ = MoveWindow(
                    st.edits.dict_surface,
                    inner_x + read_w + gap + inset_x,
                    row_y + inset_y,
                    (surf_w - inset_x * 2).max(40),
                    box_h - inset_y * 2,
                    true,
                );
                let _ = MoveWindow(
                    st.edits.dict_search,
                    cx + inset_x,
                    search_y + inset_y,
                    (search_w - inset_x * 2).max(60),
                    box_h - inset_y * 2,
                    true,
                );
                let _ = ShowWindow(st.edits.dict_reading, SW_SHOW);
                let _ = ShowWindow(st.edits.dict_surface, SW_SHOW);
                let _ = ShowWindow(st.edits.dict_search, SW_SHOW);
            }
        }
        Page::Learning => {
            let search_y = (166.0 * s).round() as i32;
            let search_w = (cw - (210.0 * s).round() as i32).max(160);
            unsafe {
                let _ = MoveWindow(
                    st.edits.learn_search,
                    cx + inset_x,
                    search_y + inset_y,
                    (search_w - inset_x * 2).max(60),
                    box_h - inset_y * 2,
                    true,
                );
                let _ = ShowWindow(st.edits.learn_search, SW_SHOW);
            }
        }
        Page::Diagnostics => {
            let card_y = (78.0 * s).round() as i32;
            let row_y = card_y + (34.0 * s).round() as i32;
            let inner_x = cx + (14.0 * s).round() as i32;
            let gap = (8.0 * s).round() as i32;
            let btn_w = (122.0 * s).round() as i32;
            let avail = (cw - (28.0 * s).round() as i32 - btn_w - gap * 2).max(180);
            let ctx_w = (avail * 40) / 100;
            let read_w = avail - ctx_w;
            unsafe {
                let _ = MoveWindow(
                    st.edits.diag_ctx,
                    inner_x + inset_x,
                    row_y + inset_y,
                    (ctx_w - inset_x * 2).max(50),
                    box_h - inset_y * 2,
                    true,
                );
                let _ = MoveWindow(
                    st.edits.diag_reading,
                    inner_x + ctx_w + gap + inset_x,
                    row_y + inset_y,
                    (read_w - inset_x * 2).max(50),
                    box_h - inset_y * 2,
                    true,
                );
                let _ = ShowWindow(st.edits.diag_ctx, SW_SHOW);
                let _ = ShowWindow(st.edits.diag_reading, SW_SHOW);
            }
        }
        _ => {}
    }
}

fn draw_page_header(
    hdc: HDC,
    cx: i32,
    cw: i32,
    title: &str,
    subtitle: &str,
    pal: &Palette,
    fonts: &FontSet,
    s: f32,
) {
    unsafe {
        draw_text(
            hdc,
            title,
            rect(cx, (18.0 * s).round() as i32, cw, (30.0 * s).round() as i32),
            fonts.title,
            pal.text,
            DT_LEFT.0,
        );
        draw_text(
            hdc,
            subtitle,
            rect(cx, (48.0 * s).round() as i32, cw, (20.0 * s).round() as i32),
            fonts.small,
            pal.muted,
            DT_LEFT.0,
        );
    }
}

fn draw_setting_toggle_row(
    hdc: HDC,
    x: i32,
    y: i32,
    w: i32,
    title: &str,
    subtitle: &str,
    on: bool,
    action: Action,
    hovered: Option<Action>,
    pal: &Palette,
    fonts: &FontSet,
    s: f32,
    hits: &mut Vec<HitBox>,
    divider: bool,
) -> i32 {
    let row_h = (56.0 * s).round() as i32;
    let tog_w = (44.0 * s).round() as i32;
    let tog_h = (22.0 * s).round() as i32;
    let pad = (16.0 * s).round() as i32;
    let is_hov = hovered == Some(action);

    unsafe {
        if is_hov {
            draw_round_box(
                hdc,
                rect(x + 4, y + 2, w - 8, row_h - 4),
                (8.0 * s).round() as i32,
                Some(pal.card_hover),
                None,
            );
        }
        draw_text(
            hdc,
            title,
            rect(x + pad, y + (8.0 * s).round() as i32, w - pad * 2 - tog_w - 16, (21.0 * s).round() as i32),
            fonts.body_bold,
            pal.text,
            DT_LEFT.0,
        );
        draw_text(
            hdc,
            subtitle,
            rect(x + pad, y + (29.0 * s).round() as i32, w - pad * 2 - tog_w - 16, (18.0 * s).round() as i32),
            fonts.small,
            pal.muted,
            DT_LEFT.0,
        );
        let tog_rc = rect(x + w - pad - tog_w, y + (row_h - tog_h) / 2, tog_w, tog_h);
        draw_toggle(hdc, tog_rc, on, is_hov, pal, s);
        if divider {
            fill_solid(hdc, rect(x + pad, y + row_h - 1, w - pad * 2, 1), pal.divider);
        }
    }
    hits.push(HitBox {
        rc: rect(x + 4, y + 2, w - 8, row_h - 4),
        action,
    });
    y + row_h
}

fn draw_segmented_row(
    hdc: HDC,
    x: i32,
    y: i32,
    w: i32,
    title: &str,
    subtitle: &str,
    options: &[(&str, Action)],
    selected_idx: usize,
    hovered: Option<Action>,
    pal: &Palette,
    fonts: &FontSet,
    s: f32,
    hits: &mut Vec<HitBox>,
    divider: bool,
) -> i32 {
    let row_h = (60.0 * s).round() as i32;
    let pad = (16.0 * s).round() as i32;
    let seg_total_w = ((options.len() as f32 * 108.0).min(340.0) * s).round() as i32;
    let seg_h = (30.0 * s).round() as i32;
    let seg_x = x + w - pad - seg_total_w;
    let seg_y = y + (row_h - seg_h) / 2;

    unsafe {
        draw_text(
            hdc,
            title,
            rect(x + pad, y + (10.0 * s).round() as i32, (seg_x - x - pad - 12).max(80), (21.0 * s).round() as i32),
            fonts.body_bold,
            pal.text,
            DT_LEFT.0,
        );
        draw_text(
            hdc,
            subtitle,
            rect(x + pad, y + (31.0 * s).round() as i32, (seg_x - x - pad - 12).max(80), (18.0 * s).round() as i32),
            fonts.small,
            pal.muted,
            DT_LEFT.0,
        );

        draw_round_box(
            hdc,
            rect(seg_x, seg_y, seg_total_w, seg_h),
            (8.0 * s).round() as i32,
            Some(pal.window_bg),
            Some(pal.border),
        );

        let n = options.len().max(1) as i32;
        let item_w = (seg_total_w - 4) / n;
        for (i, &(label, act)) in options.iter().enumerate() {
            let irc = rect(seg_x + 2 + (i as i32) * item_w, seg_y + 2, item_w, seg_h - 4);
            let active = i == selected_idx;
            let hov = hovered == Some(act);
            if active {
                draw_round_box(hdc, irc, (6.0 * s).round() as i32, Some(pal.accent), None);
            } else if hov {
                draw_round_box(hdc, irc, (6.0 * s).round() as i32, Some(pal.btn_hover), None);
            }
            draw_text(
                hdc,
                label,
                irc,
                if active { fonts.small_bold } else { fonts.small },
                if active { rgb(252, 255, 254) } else { pal.text },
                DT_CENTER.0,
            );
            hits.push(HitBox { rc: irc, action: act });
        }

        if divider {
            fill_solid(hdc, rect(x + pad, y + row_h - 1, w - pad * 2, 1), pal.divider);
        }
    }
    y + row_h
}

fn draw_stepper_row(
    hdc: HDC,
    x: i32,
    y: i32,
    w: i32,
    title: &str,
    subtitle: &str,
    val_text: &str,
    dec_act: Action,
    inc_act: Action,
    hovered: Option<Action>,
    pal: &Palette,
    fonts: &FontSet,
    s: f32,
    hits: &mut Vec<HitBox>,
    divider: bool,
) -> i32 {
    let row_h = (56.0 * s).round() as i32;
    let pad = (16.0 * s).round() as i32;
    let btn_sz = (28.0 * s).round() as i32;
    let val_w = (54.0 * s).round() as i32;
    let ctrl_w = btn_sz * 2 + val_w + (8.0 * s).round() as i32;
    let cx = x + w - pad - ctrl_w;
    let cy = y + (row_h - btn_sz) / 2;

    unsafe {
        draw_text(
            hdc,
            title,
            rect(x + pad, y + (8.0 * s).round() as i32, (cx - x - pad - 12).max(80), (21.0 * s).round() as i32),
            fonts.body_bold,
            pal.text,
            DT_LEFT.0,
        );
        draw_text(
            hdc,
            subtitle,
            rect(x + pad, y + (29.0 * s).round() as i32, (cx - x - pad - 12).max(80), (18.0 * s).round() as i32),
            fonts.small,
            pal.muted,
            DT_LEFT.0,
        );

        let dec_rc = rect(cx, cy, btn_sz, btn_sz);
        let val_rc = rect(cx + btn_sz + (4.0 * s).round() as i32, cy, val_w, btn_sz);
        let inc_rc = rect(val_rc.right + (4.0 * s).round() as i32, cy, btn_sz, btn_sz);

        draw_button(hdc, dec_rc, "−", ButtonStyle::Secondary, hovered == Some(dec_act), pal, fonts.body_bold, s);
        draw_round_box(hdc, val_rc, (6.0 * s).round() as i32, Some(pal.window_bg), Some(pal.border));
        draw_text(hdc, val_text, val_rc, fonts.body_bold, pal.text, DT_CENTER.0);
        draw_button(hdc, inc_rc, "+", ButtonStyle::Secondary, hovered == Some(inc_act), pal, fonts.body_bold, s);

        hits.push(HitBox { rc: dec_rc, action: dec_act });
        hits.push(HitBox { rc: inc_rc, action: inc_act });

        if divider {
            fill_solid(hdc, rect(x + pad, y + row_h - 1, w - pad * 2, 1), pal.divider);
        }
    }
    y + row_h
}

fn draw_scrollbar(
    hdc: HDC,
    x: i32,
    top: i32,
    view_h: i32,
    content_h: i32,
    scroll_y: i32,
    pal: &Palette,
    s: f32,
) {
    if content_h <= view_h || view_h <= 20 {
        return;
    }
    let bar_w = (6.0 * s).round().max(4.0) as i32;
    let max_scroll = (content_h - view_h).max(1);
    let thumb_h = ((view_h as f32 * view_h as f32 / content_h as f32).round() as i32)
        .clamp((28.0 * s).round() as i32, view_h);
    let thumb_y = top + ((scroll_y as f32 / max_scroll as f32) * (view_h - thumb_h) as f32).round() as i32;
    unsafe {
        draw_round_box(hdc, rect(x, top, bar_w, view_h), bar_w, Some(pal.scroll_track), None);
        draw_round_box(hdc, rect(x, thumb_y, bar_w, thumb_h), bar_w, Some(pal.scroll_thumb), None);
    }
}

fn paint_sidebar(hdc: HDC, st: &mut AppState, h: i32, fonts: &FontSet) {
    let s = st.scale;
    let pal = st.pal;
    let sidebar_w = (224.0 * s).round() as i32;

    unsafe {
        fill_solid(hdc, rect(0, 0, sidebar_w, h), pal.sidebar_bg);
        fill_solid(hdc, rect(sidebar_w - 1, 0, 1, h), pal.divider);

        // Brand badge + Title
        let pad = (16.0 * s).round() as i32;
        let badge_sz = (36.0 * s).round() as i32;
        let badge_rc = rect(pad, (18.0 * s).round() as i32, badge_sz, badge_sz);
        draw_round_box(hdc, badge_rc, (10.0 * s).round() as i32, Some(pal.accent), None);
        draw_text(hdc, "言", badge_rc, fonts.brand, rgb(248, 252, 251), DT_CENTER.0);

        draw_text(
            hdc,
            "Kotoha",
            rect(pad + badge_sz + (10.0 * s).round() as i32, (16.0 * s).round() as i32, (130.0 * s).round() as i32, (22.0 * s).round() as i32),
            fonts.brand,
            pal.text,
            DT_LEFT.0,
        );
        draw_text(
            hdc,
            "ことは • Windows IME",
            rect(pad + badge_sz + (10.0 * s).round() as i32, (38.0 * s).round() as i32, (140.0 * s).round() as i32, (16.0 * s).round() as i32),
            fonts.small,
            pal.muted,
            DT_LEFT.0,
        );

        // Live daemon status pill
        let online = st.doctor.status.is_some();
        let pill_y = (68.0 * s).round() as i32;
        let pill_rc = rect(pad, pill_y, sidebar_w - pad * 2, (26.0 * s).round() as i32);
        let (p_bg, p_fg, p_txt) = if online {
            (pal.success_soft, pal.success, "デーモン稼働中")
        } else {
            (pal.warn_soft, pal.warn, "デーモン停止中")
        };
        draw_round_box(hdc, pill_rc, (8.0 * s).round() as i32, Some(p_bg), None);
        draw_circle(
            hdc,
            pill_rc.left + (14.0 * s).round() as i32,
            (pill_rc.top + pill_rc.bottom) / 2,
            (4.0 * s).round().max(3.0) as i32,
            p_fg,
        );
        draw_text(
            hdc,
            p_txt,
            rect(pill_rc.left + (24.0 * s).round() as i32, pill_rc.top, pill_rc.right - pill_rc.left - (28.0 * s).round() as i32, pill_rc.bottom - pill_rc.top),
            fonts.small_bold,
            p_fg,
            DT_LEFT.0,
        );

        // Navigation items
        let mut ny = (110.0 * s).round() as i32;
        let item_h = (42.0 * s).round() as i32;
        for (page, title, _sub) in Page::ALL {
            let act = Action::Nav(page);
            let active = st.page == page;
            let hov = st.hovered == Some(act);
            let irc = rect((10.0 * s).round() as i32, ny, sidebar_w - (20.0 * s).round() as i32, item_h);

            if active {
                draw_round_box(hdc, irc, (8.0 * s).round() as i32, Some(pal.accent_soft), None);
                let bar = rect(
                    irc.left + 2,
                    irc.top + (10.0 * s).round() as i32,
                    (3.0 * s).round().max(3.0) as i32,
                    item_h - (20.0 * s).round() as i32,
                );
                fill_solid(hdc, bar, pal.accent);
            } else if hov {
                draw_round_box(hdc, irc, (8.0 * s).round() as i32, Some(pal.card_hover), None);
            }

            draw_text(
                hdc,
                title,
                rect(irc.left + (14.0 * s).round() as i32, irc.top, irc.right - irc.left - (54.0 * s).round() as i32, item_h),
                if active { fonts.body_bold } else { fonts.body },
                if active { pal.accent_text } else { pal.text },
                DT_LEFT.0,
            );

            // Optional count pill on Dict / Learning
            let count_opt = match page {
                Page::Dict if !st.user_words.is_empty() => Some(st.user_words.len()),
                Page::Learning if !st.corrections.is_empty() => Some(st.corrections.len()),
                _ => None,
            };
            if let Some(cnt) = count_opt {
                let b_rc = rect(
                    irc.right - (42.0 * s).round() as i32,
                    irc.top + (11.0 * s).round() as i32,
                    (34.0 * s).round() as i32,
                    (20.0 * s).round() as i32,
                );
                draw_badge(
                    hdc,
                    b_rc,
                    &cnt.to_string(),
                    if active { pal.accent } else { pal.btn_bg },
                    if active { rgb(252, 255, 254) } else { pal.muted },
                    fonts.small_bold,
                    s,
                );
            }

            st.hits.push(HitBox { rc: irc, action: act });
            ny += item_h + (4.0 * s).round() as i32;
        }

        // Bottom quick word registration button + footer version
        let quick_rc = rect(
            pad,
            h - (76.0 * s).round() as i32,
            sidebar_w - pad * 2,
            (34.0 * s).round() as i32,
        );
        draw_button(
            hdc,
            quick_rc,
            "+ 単語登録ウィンドウ...",
            ButtonStyle::Secondary,
            st.hovered == Some(Action::OpenQuickRegister),
            &pal,
            fonts.small_bold,
            s,
        );
        st.hits.push(HitBox {
            rc: quick_rc,
            action: Action::OpenQuickRegister,
        });

        draw_text(
            hdc,
            "v0.1.0 • Mozc + Zenz v3.2",
            rect(pad, h - (32.0 * s).round() as i32, sidebar_w - pad * 2, (20.0 * s).round() as i32),
            fonts.small,
            pal.muted,
            DT_CENTER.0,
        );
    }
}

fn paint_general_page(hdc: HDC, st: &mut AppState, cx: i32, cw: i32, h: i32, fonts: &FontSet) {
    let s = st.scale;
    let pal = st.pal;
    let top_clip = (74.0 * s).round() as i32;
    let pad = (16.0 * s).round() as i32;
    let rad = (10.0 * s).round() as i32;
    st.viewport_h = (h - top_clip - (16.0 * s).round() as i32).max(100);

    let mut y = top_clip - st.scroll_y;
    let y_start = y;

    // 1. Daemon status & lifecycle card
    let card1_h = (92.0 * s).round() as i32;
    let c1 = rect(cx, y, cw, card1_h);
    unsafe {
        draw_round_box(hdc, c1, rad, Some(pal.card_bg), Some(pal.border));
        let (title_txt, detail_txt, badge_bg, badge_fg, badge_txt) = match &st.doctor.status {
            Some(ds) => (
                "Kotoha 変換デーモン".to_string(),
                if ds.pid > 0 {
                    format!(
                        "辞書 {}語  •  {}  •  セッション {}  •  PID {}",
                        format_commas(ds.entries),
                        if ds.cascade { "Dual-Model (xsmall + small)" } else { "単体モデル" },
                        ds.sessions,
                        ds.pid
                    )
                } else {
                    format!(
                        "辞書 {}語  •  {}  •  セッション {}",
                        format_commas(ds.entries),
                        if ds.cascade { "Dual-Model (xsmall + small)" } else { "単体モデル" },
                        ds.sessions
                    )
                },
                pal.success_soft,
                pal.success,
                "稼働中",
            ),
            None => (
                "Kotoha 変換デーモン".to_string(),
                "現在停止しています。下のボタンからバックグラウンド起動できます。".to_string(),
                pal.warn_soft,
                pal.warn,
                "停止中",
            ),
        };
        draw_text(
            hdc,
            &title_txt,
            rect(cx + pad, y + (12.0 * s).round() as i32, (190.0 * s).round() as i32, (22.0 * s).round() as i32),
            fonts.heading,
            pal.text,
            DT_LEFT.0,
        );
        draw_badge(
            hdc,
            rect(cx + pad + (168.0 * s).round() as i32, y + (13.0 * s).round() as i32, (58.0 * s).round() as i32, (20.0 * s).round() as i32),
            badge_txt,
            badge_bg,
            badge_fg,
            fonts.small_bold,
            s,
        );
        draw_text(
            hdc,
            &detail_txt,
            rect(cx + pad, y + (36.0 * s).round() as i32, cw - pad * 2, (18.0 * s).round() as i32),
            fonts.small,
            pal.muted,
            DT_LEFT.0,
        );

        let btn_y = y + (56.0 * s).round() as i32;
        let btn_h = (28.0 * s).round() as i32;
        let gap = (8.0 * s).round() as i32;
        let mut bx = cx + pad;
        if st.doctor.status.is_none() {
            let b_rc = rect(bx, btn_y, (108.0 * s).round() as i32, btn_h);
            draw_button(hdc, b_rc, "デーモンを起動", ButtonStyle::Primary, st.hovered == Some(Action::DaemonStart), &pal, fonts.small_bold, s);
            st.hits.push(HitBox { rc: b_rc, action: Action::DaemonStart });
            bx = b_rc.right + gap;
        } else {
            let b1 = rect(bx, btn_y, (112.0 * s).round() as i32, btn_h);
            draw_button(hdc, b1, "ホットリロード", ButtonStyle::Primary, st.hovered == Some(Action::DaemonReload), &pal, fonts.small_bold, s);
            st.hits.push(HitBox { rc: b1, action: Action::DaemonReload });
            bx = b1.right + gap;

            let b2 = rect(bx, btn_y, (86.0 * s).round() as i32, btn_h);
            draw_button(hdc, b2, "再起動", ButtonStyle::Secondary, st.hovered == Some(Action::DaemonRestart), &pal, fonts.small_bold, s);
            st.hits.push(HitBox { rc: b2, action: Action::DaemonRestart });
            bx = b2.right + gap;

            let b3 = rect(bx, btn_y, (72.0 * s).round() as i32, btn_h);
            draw_button(hdc, b3, "停止", ButtonStyle::Danger, st.hovered == Some(Action::DaemonStop), &pal, fonts.small_bold, s);
            st.hits.push(HitBox { rc: b3, action: Action::DaemonStop });
            bx = b3.right + gap;
        }
        let b_cfg = rect(bx, btn_y, (132.0 * s).round() as i32, btn_h);
        draw_button(hdc, b_cfg, "設定フォルダを開く", ButtonStyle::Secondary, st.hovered == Some(Action::OpenConfigFolder), &pal, fonts.small, s);
        st.hits.push(HitBox { rc: b_cfg, action: Action::OpenConfigFolder });
    }
    y += card1_h + (16.0 * s).round() as i32;

    // 2. Input Experience Card
    unsafe {
        draw_text(
            hdc,
            "入力体験",
            rect(cx + 2, y, cw, (22.0 * s).round() as i32),
            fonts.heading,
            pal.text,
            DT_LEFT.0,
        );
    }
    y += (26.0 * s).round() as i32;
    let card2_h = (56.0 * 3.0 + 60.0 * 2.0) * s;
    let card2_h = card2_h.round() as i32;
    unsafe {
        draw_round_box(hdc, rect(cx, y, cw, card2_h), rad, Some(pal.card_bg), Some(pal.border));
    }
    let mut ry = y;
    ry = draw_setting_toggle_row(
        hdc, cx, ry, cw,
        "ライブ変換 (Ctrl+L)",
        "打鍵中に軽量モデル (zenz-v3.2-xsmall) でリアルタイム変換します",
        st.cfg.live_conversion,
        Action::ToggleLive,
        st.hovered, &pal, fonts, s, &mut st.hits, true,
    );
    ry = draw_setting_toggle_row(
        hdc, cx, ry, cw,
        "Shift+英字インライン入力",
        "ひらがなモードのまま Rust / GitHub / API 等を切替なしで入力します",
        st.cfg.shift_english_mode,
        Action::ToggleShiftEn,
        st.hovered, &pal, fonts, s, &mut st.hits, true,
    );
    ry = draw_setting_toggle_row(
        hdc, cx, ry, cw,
        "絵文字候補を提案",
        "漢字候補の後ろに関連する絵文字（かんりょう・ばぐ・きらきら等）を提案します",
        st.cfg.emoji_candidates,
        Action::ToggleEmoji,
        st.hovered, &pal, fonts, s, &mut st.hits, true,
    );
    let punct_idx = match st.cfg.punctuation.as_str() {
        "en" => 1,
        "mixed" => 2,
        _ => 0,
    };
    ry = draw_segmented_row(
        hdc, cx, ry, cw,
        "句読点スタイル",
        "ひらがな入力時の , と . の変換文字",
        &[
            ("標準 (、。)", Action::SetPunct(0)),
            ("論文 (，．)", Action::SetPunct(1)),
            ("混在 (、．)", Action::SetPunct(2)),
        ],
        punct_idx,
        st.hovered, &pal, fonts, s, &mut st.hits, true,
    );
    let space_idx = usize::from(st.cfg.space_width == "full");
    let _ = draw_segmented_row(
        hdc, cx, ry, cw,
        "空入力時のスペース幅",
        "未確定文字がない状態で Space キーを押したときの空白幅",
        &[
            ("半角 ( )", Action::SetSpace(0)),
            ("全角 (　)", Action::SetSpace(1)),
        ],
        space_idx,
        st.hovered, &pal, fonts, s, &mut st.hits, false,
    );
    y += card2_h + (16.0 * s).round() as i32;

    // 3. Windows Integration Card
    unsafe {
        draw_text(
            hdc,
            "Windows 統合",
            rect(cx + 2, y, cw, (22.0 * s).round() as i32),
            fonts.heading,
            pal.text,
            DT_LEFT.0,
        );
    }
    y += (26.0 * s).round() as i32;
    let card3_h = ((56.0 + 54.0) * s).round() as i32;
    unsafe {
        draw_round_box(hdc, rect(cx, y, cw, card3_h), rad, Some(pal.card_bg), Some(pal.border));
    }
    let ry3 = draw_setting_toggle_row(
        hdc, cx, y, cw,
        "Windows ログイン時に自動起動",
        "サインイン時にトレイ監視と Kotoha 変換デーモンをバックグラウンド起動します",
        st.doctor.autostart,
        Action::ToggleAutostart,
        st.hovered, &pal, fonts, s, &mut st.hits, true,
    );
    unsafe {
        let tsf_ok = st.doctor.tsf_dll.as_deref().is_some_and(|p| std::path::Path::new(p).exists());
        let sub = match &st.doctor.tsf_dll {
            Some(p) => format!("Win+Space で切替可能  •  {p}"),
            None => "未登録です。管理者権限で .\\kotoha.cmd install を実行してください。".to_string(),
        };
        draw_text(
            hdc,
            "Windows TSF IME 登録状況",
            rect(cx + pad, ry3 + (7.0 * s).round() as i32, cw - (140.0 * s).round() as i32, (20.0 * s).round() as i32),
            fonts.body_bold,
            pal.text,
            DT_LEFT.0,
        );
        draw_text(
            hdc,
            &sub,
            rect(cx + pad, ry3 + (28.0 * s).round() as i32, cw - (140.0 * s).round() as i32, (18.0 * s).round() as i32),
            fonts.small,
            pal.muted,
            DT_LEFT.0,
        );
        draw_badge(
            hdc,
            rect(cx + cw - pad - (76.0 * s).round() as i32, ry3 + (15.0 * s).round() as i32, (76.0 * s).round() as i32, (22.0 * s).round() as i32),
            if tsf_ok { "登録済み" } else { "未登録" },
            if tsf_ok { pal.success_soft } else { pal.warn_soft },
            if tsf_ok { pal.success } else { pal.warn },
            fonts.small_bold,
            s,
        );
    }
    y += card3_h + (16.0 * s).round() as i32;

    // 4. Neural Engine Tuning Card
    unsafe {
        draw_text(
            hdc,
            "ニューラル推論チューニング (Zenz v3.2)",
            rect(cx + 2, y, cw, (22.0 * s).round() as i32),
            fonts.heading,
            pal.text,
            DT_LEFT.0,
        );
    }
    y += (26.0 * s).round() as i32;
    let card4_h = (56.0 * 3.0 * s).round() as i32;
    unsafe {
        draw_round_box(hdc, rect(cx, y, cw, card4_h), rad, Some(pal.card_bg), Some(pal.border));
    }
    let mut ry4 = y;
    ry4 = draw_stepper_row(
        hdc, cx, ry4, cw,
        "CPU 推論スレッド数",
        "物理コア数の半分〜同数（既定 2–4）が低レイテンシに最適です（再起動で反映）",
        &st.cfg.threads.to_string(),
        Action::StepThreads(-1),
        Action::StepThreads(1),
        st.hovered, &pal, fonts, s, &mut st.hits, true,
    );
    ry4 = draw_stepper_row(
        hdc, cx, ry4, cw,
        "KV キャッシュ N-best 分岐数",
        "0 = 最速（貪欲法） / 3 = 高精度推奨（AJIMEE 93.5% Acc@1）",
        &st.cfg.max_branches.to_string(),
        Action::StepBranches(-1),
        Action::StepBranches(1),
        st.hovered, &pal, fonts, s, &mut st.hits, true,
    );
    let _ = draw_stepper_row(
        hdc, cx, ry4, cw,
        "分岐マージン (logprob)",
        "不確実な文字で別候補を探索する閾値（0.0–6.0、推奨 2.5）",
        &format!("{:.1}", st.cfg.branch_margin),
        Action::StepMargin(-1),
        Action::StepMargin(1),
        st.hovered, &pal, fonts, s, &mut st.hits, false,
    );
    y += card4_h + (12.0 * s).round() as i32;

    if st.needs_restart {
        let ban_h = (44.0 * s).round() as i32;
        unsafe {
            draw_round_box(hdc, rect(cx, y, cw, ban_h), (8.0 * s).round() as i32, Some(pal.warn_soft), Some(pal.warn));
            draw_text(
                hdc,
                "推論スレッド / 分岐設定の変更を適用するにはデーモンの再起動が必要です。",
                rect(cx + (14.0 * s).round() as i32, y, cw - (180.0 * s).round() as i32, ban_h),
                fonts.small_bold,
                pal.warn,
                DT_LEFT.0,
            );
            let rbtn = rect(cx + cw - (156.0 * s).round() as i32, y + (8.0 * s).round() as i32, (144.0 * s).round() as i32, (28.0 * s).round() as i32);
            draw_button(hdc, rbtn, "今すぐ再起動して反映", ButtonStyle::Primary, st.hovered == Some(Action::DaemonRestart), &pal, fonts.small_bold, s);
            st.hits.push(HitBox { rc: rbtn, action: Action::DaemonRestart });
        }
        y += ban_h + (12.0 * s).round() as i32;
    }

    // Reset button row
    let foot_h = (34.0 * s).round() as i32;
    let reset_rc = rect(cx, y, (148.0 * s).round() as i32, foot_h);
    unsafe {
        draw_button(hdc, reset_rc, "設定を既定値に戻す", ButtonStyle::Secondary, st.hovered == Some(Action::ResetDefaults), &pal, fonts.small_bold, s);
    }
    st.hits.push(HitBox { rc: reset_rc, action: Action::ResetDefaults });
    y += foot_h + (24.0 * s).round() as i32;

    st.content_h = y - y_start;

    // Paint opaque top header cover so scrolled cards never bleed into the page title
    unsafe {
        fill_solid(hdc, rect(cx - 8, 0, cw + 24, top_clip), pal.window_bg);
    }
    draw_page_header(
        hdc, cx, cw,
        "一般設定",
        "変更は %APPDATA%\\kotoha\\config.toml へ自動保存され、実行中の Kotoha へ即時反映されます。",
        &pal, fonts, s,
    );
    draw_scrollbar(hdc, cx + cw + (8.0 * s).round() as i32, top_clip, st.viewport_h, st.content_h, st.scroll_y, &pal, s);
}

fn paint_appearance_page(hdc: HDC, st: &mut AppState, cx: i32, cw: i32, h: i32, fonts: &FontSet) {
    let s = st.scale;
    let pal = st.pal;
    let top_clip = (74.0 * s).round() as i32;
    let rad = (10.0 * s).round() as i32;
    st.viewport_h = (h - top_clip - (16.0 * s).round() as i32).max(100);

    let mut y = top_clip - st.scroll_y;
    let y_start = y;

    // 1. Live Interactive Preview Stage
    let prev_h = (224.0 * s).round() as i32;
    unsafe {
        draw_candidate_preview(hdc, rect(cx, y, cw, prev_h), st.cfg.ui, st.cfg.live_conversion, s);
        let test_btn = rect(
            cx + cw - (168.0 * s).round() as i32,
            y + prev_h - (40.0 * s).round() as i32,
            (154.0 * s).round() as i32,
            (28.0 * s).round() as i32,
        );
        draw_button(
            hdc,
            test_btn,
            "モード HUD を実表示テスト",
            ButtonStyle::Primary,
            st.hovered == Some(Action::TestHud),
            &pal,
            fonts.small_bold,
            s,
        );
        st.hits.push(HitBox { rc: test_btn, action: Action::TestHud });
    }
    y += prev_h + (16.0 * s).round() as i32;

    // 2. Candidate Window Settings Card
    unsafe {
        draw_text(hdc, "候補ウィンドウの外観", rect(cx + 2, y, cw, (22.0 * s).round() as i32), fonts.heading, pal.text, DT_LEFT.0);
    }
    y += (26.0 * s).round() as i32;
    let card_h = ((60.0 + 56.0 * 3.0) * s).round() as i32;
    unsafe {
        draw_round_box(hdc, rect(cx, y, cw, card_h), rad, Some(pal.card_bg), Some(pal.border));
    }
    let theme_idx = match st.cfg.ui.theme {
        ThemeMode::Auto => 0,
        ThemeMode::Light => 1,
        ThemeMode::Dark => 2,
    };
    let mut ry = y;
    ry = draw_segmented_row(
        hdc, cx, ry, cw,
        "カラーテーマ",
        "候補ウィンドウとモード HUD の配色（OS のダーク/ライトに自動追従）",
        &[
            ("システム連動", Action::SetTheme(0)),
            ("ライト", Action::SetTheme(1)),
            ("ダーク", Action::SetTheme(2)),
        ],
        theme_idx,
        st.hovered, &pal, fonts, s, &mut st.hits, true,
    );
    ry = draw_stepper_row(
        hdc, cx, ry, cw,
        "候補フォントサイズ",
        "候補一覧の文字サイズ（11–22 pt、既定 15 pt）",
        &format!("{} pt", st.cfg.ui.font_size),
        Action::StepFontSize(-1),
        Action::StepFontSize(1),
        st.hovered, &pal, fonts, s, &mut st.hits, true,
    );
    ry = draw_stepper_row(
        hdc, cx, ry, cw,
        "1ページあたりの候補数",
        "数字キー 1〜9 で選択できる 1 ページの表示件数（5–9 件）",
        &format!("{} 件", st.cfg.ui.page_size),
        Action::StepPageSize(-1),
        Action::StepPageSize(1),
        st.hovered, &pal, fonts, s, &mut st.hits, true,
    );
    let _ = draw_setting_toggle_row(
        hdc, cx, ry, cw,
        "フッターバーを表示",
        "候補ウィンドウ下部に「Kotoha • Live」と候補番号 (1 / 9) を表示します",
        st.cfg.ui.show_footer,
        Action::ToggleFooter,
        st.hovered, &pal, fonts, s, &mut st.hits, false,
    );
    y += card_h + (16.0 * s).round() as i32;

    // 3. Mode Indicator HUD Card
    unsafe {
        draw_text(hdc, "モード切替インジケーター", rect(cx + 2, y, cw, (22.0 * s).round() as i32), fonts.heading, pal.text, DT_LEFT.0);
    }
    y += (26.0 * s).round() as i32;
    let card3_h = (56.0 * s).round() as i32;
    unsafe {
        draw_round_box(hdc, rect(cx, y, cw, card3_h), rad, Some(pal.card_bg), Some(pal.border));
    }
    let _ = draw_setting_toggle_row(
        hdc, cx, y, cw,
        "モード切替時にフローティング HUD を表示",
        "半角/全角・Alt+~・Ctrl+L 切替時にカーソル付近へ「あ」「A」「ライブ変換」を一時表示します",
        st.cfg.ui.show_mode_indicator,
        Action::ToggleModeHud,
        st.hovered, &pal, fonts, s, &mut st.hits, false,
    );
    y += card3_h + (24.0 * s).round() as i32;

    st.content_h = y - y_start;

    unsafe {
        fill_solid(hdc, rect(cx - 8, 0, cw + 24, top_clip), pal.window_bg);
    }
    draw_page_header(
        hdc, cx, cw,
        "外観・表示",
        "候補ウィンドウとモード切替 HUD のデザインをカスタマイズできます。",
        &pal, fonts, s,
    );
    draw_scrollbar(hdc, cx + cw + (8.0 * s).round() as i32, top_clip, st.viewport_h, st.content_h, st.scroll_y, &pal, s);
}

fn filtered_dict_indices(st: &AppState) -> Vec<usize> {
    let q = st.dict_filter.trim().to_lowercase();
    st.user_words
        .iter()
        .enumerate()
        .filter(|(_, w)| {
            if q.is_empty() {
                true
            } else {
                w.reading.to_lowercase().contains(&q)
                    || w.surface.to_lowercase().contains(&q)
                    || pos_code_to_ja(&w.pos).contains(&q)
            }
        })
        .map(|(i, _)| i)
        .collect()
}

fn paint_dict_page(hdc: HDC, st: &mut AppState, cx: i32, cw: i32, h: i32, fonts: &FontSet) {
    let s = st.scale;
    let pal = st.pal;
    let rad = (10.0 * s).round() as i32;
    let gap = (8.0 * s).round() as i32;
    let box_h = (32.0 * s).round() as i32;

    draw_page_header(
        hdc, cx, cw,
        "ユーザー辞書",
        "固有名詞や専門用語を登録すると、Mozc + Zenz ニューラル変換で即座に優先されます。",
        &pal, fonts, s,
    );

    // Pinned Add / Edit Card
    let card_y = (78.0 * s).round() as i32;
    let card_h = (80.0 * s).round() as i32;
    let inner_x = cx + (14.0 * s).round() as i32;
    let row_y = card_y + (34.0 * s).round() as i32;
    let pos_w = (82.0 * s).round() as i32;
    let btn_w = (76.0 * s).round() as i32;
    let cancel_w = if st.dict_editing.is_some() {
        (76.0 * s).round() as i32 + gap
    } else {
        0
    };
    let avail = (cw - (28.0 * s).round() as i32 - pos_w - btn_w - cancel_w - gap * 3).max(160);
    let read_w = (avail * 42) / 100;
    let surf_w = avail - read_w;

    unsafe {
        draw_round_box(hdc, rect(cx, card_y, cw, card_h), rad, Some(pal.card_bg), Some(pal.border));
        draw_text(
            hdc,
            if st.dict_editing.is_some() { "よみ（編集中）" } else { "よみ（ひらがな）" },
            rect(inner_x, card_y + (10.0 * s).round() as i32, read_w, (18.0 * s).round() as i32),
            fonts.small_bold,
            if st.dict_editing.is_some() { pal.accent_text } else { pal.muted },
            DT_LEFT.0,
        );
        draw_text(
            hdc,
            "表記（変換後）",
            rect(inner_x + read_w + gap, card_y + (10.0 * s).round() as i32, surf_w, (18.0 * s).round() as i32),
            fonts.small_bold,
            pal.muted,
            DT_LEFT.0,
        );
        draw_text(
            hdc,
            "品詞",
            rect(inner_x + read_w + gap + surf_w + gap, card_y + (10.0 * s).round() as i32, pos_w, (18.0 * s).round() as i32),
            fonts.small_bold,
            pal.muted,
            DT_LEFT.0,
        );

        // Input frames around native EDIT controls
        draw_round_box(hdc, rect(inner_x, row_y, read_w, box_h), (7.0 * s).round() as i32, Some(pal.input_bg), Some(pal.border));
        draw_round_box(hdc, rect(inner_x + read_w + gap, row_y, surf_w, box_h), (7.0 * s).round() as i32, Some(pal.input_bg), Some(pal.border));

        let pos_rc = rect(inner_x + read_w + gap + surf_w + gap, row_y, pos_w, box_h);
        let pos_label = format!("{} ▾", POS_OPTIONS.get(st.dict_pos_idx).map(|x| x.1).unwrap_or("名詞"));
        draw_button(hdc, pos_rc, &pos_label, ButtonStyle::Secondary, st.hovered == Some(Action::CyclePos), &pal, fonts.small_bold, s);
        st.hits.push(HitBox { rc: pos_rc, action: Action::CyclePos });

        let submit_rc = rect(pos_rc.right + gap, row_y, btn_w, box_h);
        draw_button(
            hdc,
            submit_rc,
            if st.dict_editing.is_some() { "更新" } else { "追加" },
            ButtonStyle::Primary,
            st.hovered == Some(Action::DictSubmit),
            &pal,
            fonts.small_bold,
            s,
        );
        st.hits.push(HitBox { rc: submit_rc, action: Action::DictSubmit });

        if st.dict_editing.is_some() {
            let cancel_rc = rect(submit_rc.right + gap, row_y, (76.0 * s).round() as i32, box_h);
            draw_button(hdc, cancel_rc, "取消", ButtonStyle::Secondary, st.hovered == Some(Action::DictCancelEdit), &pal, fonts.small, s);
            st.hits.push(HitBox { rc: cancel_rc, action: Action::DictCancelEdit });
        }
    }

    // Pinned Search + Import/Export toolbar
    let search_y = card_y + (108.0 * s).round() as i32;
    let search_w = (cw - (330.0 * s).round() as i32).max(150);
    unsafe {
        draw_round_box(hdc, rect(cx, search_y, search_w, box_h), (7.0 * s).round() as i32, Some(pal.input_bg), Some(pal.border));
        if st.dict_filter.is_empty() {
            draw_text(
                hdc,
                "検索（よみ・表記で絞り込み）",
                rect(cx + (12.0 * s).round() as i32, search_y - (18.0 * s).round() as i32, search_w, (16.0 * s).round() as i32),
                fonts.small,
                pal.muted,
                DT_LEFT.0,
            );
        }

        let imp_rc = rect(cx + search_w + gap, search_y, (116.0 * s).round() as i32, box_h);
        let exp_rc = rect(imp_rc.right + gap, search_y, (112.0 * s).round() as i32, box_h);
        let ref_rc = rect(exp_rc.right + gap, search_y, (cw - (exp_rc.right + gap - cx)).max((72.0 * s).round() as i32), box_h);
        draw_button(hdc, imp_rc, "TSV インポート", ButtonStyle::Secondary, st.hovered == Some(Action::DictImport), &pal, fonts.small, s);
        draw_button(hdc, exp_rc, "TSV エクスポート", ButtonStyle::Secondary, st.hovered == Some(Action::DictExport), &pal, fonts.small, s);
        draw_button(hdc, ref_rc, "再読込", ButtonStyle::Secondary, st.hovered == Some(Action::DictRefresh), &pal, fonts.small, s);
        st.hits.push(HitBox { rc: imp_rc, action: Action::DictImport });
        st.hits.push(HitBox { rc: exp_rc, action: Action::DictExport });
        st.hits.push(HitBox { rc: ref_rc, action: Action::DictRefresh });
    }

    // Scrollable Table Card
    let table_y = search_y + box_h + (12.0 * s).round() as i32;
    let table_h = (h - table_y - (18.0 * s).round() as i32).max(140);
    let hdr_h = (32.0 * s).round() as i32;
    let row_h = (36.0 * s).round() as i32;
    let filtered = filtered_dict_indices(st);

    st.viewport_h = (table_h - hdr_h).max(60);
    st.content_h = (filtered.len() as i32) * row_h;
    let max_scroll = (st.content_h - st.viewport_h).max(0);
    st.scroll_y = st.scroll_y.clamp(0, max_scroll);

    unsafe {
        draw_round_box(hdc, rect(cx, table_y, cw, table_h), rad, Some(pal.card_bg), Some(pal.border));
        // Header strip
        fill_solid(hdc, rect(cx + 1, table_y + hdr_h - 1, cw - 2, 1), pal.divider);
        let col1_w = ((cw as f32) * 0.28).round() as i32;
        let col3_w = (78.0 * s).round() as i32;
        let col4_w = (128.0 * s).round() as i32;
        let col2_w = (cw - col1_w - col3_w - col4_w - (24.0 * s).round() as i32).max(90);
        let x1 = cx + (14.0 * s).round() as i32;
        let x2 = x1 + col1_w;
        let x3 = x2 + col2_w;
        let x4 = x3 + col3_w;

        draw_text(hdc, "よみ", rect(x1, table_y, col1_w, hdr_h), fonts.small_bold, pal.muted, DT_LEFT.0);
        draw_text(hdc, "表記", rect(x2, table_y, col2_w, hdr_h), fonts.small_bold, pal.muted, DT_LEFT.0);
        draw_text(hdc, "品詞", rect(x3, table_y, col3_w, hdr_h), fonts.small_bold, pal.muted, DT_LEFT.0);
        draw_text(
            hdc,
            &format!("{} 件", filtered.len()),
            rect(x4, table_y, col4_w - (4.0 * s).round() as i32, hdr_h),
            fonts.small_bold,
            pal.muted,
            DT_RIGHT.0,
        );

        let body_top = table_y + hdr_h;
        let body_bot = table_y + table_h - 2;

        if filtered.is_empty() {
            let empty_msg = if st.user_words.is_empty() {
                "ユーザー辞書はまだ空です。上の入力欄から単語を追加するか、TSV 辞書をインポートできます。"
            } else {
                "検索条件に一致する単語はありません。"
            };
            draw_text(
                hdc,
                empty_msg,
                rect(cx + (20.0 * s).round() as i32, body_top + (20.0 * s).round() as i32, cw - (40.0 * s).round() as i32, (28.0 * s).round() as i32),
                fonts.small,
                pal.muted,
                DT_CENTER.0,
            );
        } else {
            for (vis_idx, &word_idx) in filtered.iter().enumerate() {
                let ry = body_top + (vis_idx as i32) * row_h - st.scroll_y;
                if ry + row_h <= body_top || ry >= body_bot {
                    continue;
                }
                let word = &st.user_words[word_idx];
                let edit_act = Action::DictEditRow(word_idx);
                let del_act = Action::DictDeleteRow(word_idx);
                let row_hov = st.hovered == Some(edit_act) || st.hovered == Some(del_act);
                let is_editing_this = st
                    .dict_editing
                    .as_ref()
                    .is_some_and(|(r, s)| *r == word.reading && *s == word.surface);

                if is_editing_this {
                    fill_solid(hdc, rect(cx + 2, ry, cw - 4, row_h), pal.row_sel);
                } else if row_hov {
                    fill_solid(hdc, rect(cx + 2, ry, cw - 4, row_h), pal.row_hover);
                }
                fill_solid(hdc, rect(cx + 12, ry + row_h - 1, cw - 24, 1), pal.divider);

                draw_text(hdc, &word.reading, rect(x1, ry, col1_w - 8, row_h), fonts.body, pal.text, DT_LEFT.0);
                draw_text(hdc, &word.surface, rect(x2, ry, col2_w - 8, row_h), fonts.body_bold, pal.text, DT_LEFT.0);
                draw_badge(
                    hdc,
                    rect(x3, ry + (8.0 * s).round() as i32, (56.0 * s).round() as i32, (20.0 * s).round() as i32),
                    pos_code_to_ja(&word.pos),
                    pal.btn_bg,
                    pal.muted,
                    fonts.small,
                    s,
                );

                let eb = rect(x4, ry + (6.0 * s).round() as i32, (54.0 * s).round() as i32, (24.0 * s).round() as i32);
                let db = rect(eb.right + (6.0 * s).round() as i32, ry + (6.0 * s).round() as i32, (54.0 * s).round() as i32, (24.0 * s).round() as i32);
                draw_button(hdc, eb, "編集", ButtonStyle::Secondary, st.hovered == Some(edit_act), &pal, fonts.small, s);
                draw_button(hdc, db, "削除", ButtonStyle::Danger, st.hovered == Some(del_act), &pal, fonts.small, s);
                st.hits.push(HitBox { rc: eb, action: edit_act });
                st.hits.push(HitBox { rc: db, action: del_act });
            }
        }
    }
    draw_scrollbar(hdc, cx + cw + (8.0 * s).round() as i32, table_y + hdr_h, st.viewport_h, st.content_h, st.scroll_y, &pal, s);
}

fn filtered_learning_indices(st: &AppState) -> Vec<usize> {
    let q = st.learn_filter.trim().to_lowercase();
    st.corrections
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            if q.is_empty() {
                true
            } else {
                c.reading.to_lowercase().contains(&q)
                    || c.rejected.to_lowercase().contains(&q)
                    || c.accepted.to_lowercase().contains(&q)
            }
        })
        .map(|(i, _)| i)
        .collect()
}

fn paint_learning_page(hdc: HDC, st: &mut AppState, cx: i32, cw: i32, h: i32, fonts: &FontSet) {
    let s = st.scale;
    let pal = st.pal;
    let rad = (10.0 * s).round() as i32;
    let gap = (10.0 * s).round() as i32;
    let box_h = (32.0 * s).round() as i32;

    draw_page_header(
        hdc, cx, cw,
        "学習・訂正履歴",
        "確定後の訂正や Ctrl+R 再変換から自動学習したルール（nagamochi-v1 着想）を管理します。",
        &pal, fonts, s,
    );

    // Pinned Stats Row (2 KPI cards)
    let stat_y = (78.0 * s).round() as i32;
    let stat_h = (66.0 * s).round() as i32;
    let stat_w = (cw - gap) / 2;
    unsafe {
        draw_round_box(hdc, rect(cx, stat_y, stat_w, stat_h), rad, Some(pal.card_bg), Some(pal.border));
        draw_text(hdc, "学習済み読み数", rect(cx + (16.0 * s).round() as i32, stat_y + (10.0 * s).round() as i32, stat_w - 32, (18.0 * s).round() as i32), fonts.small, pal.muted, DT_LEFT.0);
        draw_text(hdc, &format!("{} 語", format_commas(st.learned_readings)), rect(cx + (16.0 * s).round() as i32, stat_y + (30.0 * s).round() as i32, stat_w - 32, (26.0 * s).round() as i32), fonts.title, pal.accent_text, DT_LEFT.0);

        let sx2 = cx + stat_w + gap;
        draw_round_box(hdc, rect(sx2, stat_y, stat_w, stat_h), rad, Some(pal.card_bg), Some(pal.border));
        draw_text(hdc, "記憶中の訂正ルール", rect(sx2 + (16.0 * s).round() as i32, stat_y + (10.0 * s).round() as i32, stat_w - 32, (18.0 * s).round() as i32), fonts.small, pal.muted, DT_LEFT.0);
        draw_text(hdc, &format!("{} 件", st.corrections.len()), rect(sx2 + (16.0 * s).round() as i32, stat_y + (30.0 * s).round() as i32, stat_w - 32, (26.0 * s).round() as i32), fonts.title, pal.text, DT_LEFT.0);
    }

    // Pinned Search + Actions
    let search_y = (166.0 * s).round() as i32;
    let search_w = (cw - (210.0 * s).round() as i32).max(160);
    unsafe {
        draw_round_box(hdc, rect(cx, search_y, search_w, box_h), (7.0 * s).round() as i32, Some(pal.input_bg), Some(pal.border));
        if st.learn_filter.is_empty() {
            draw_text(
                hdc,
                "訂正履歴を検索（よみ・誤変換・訂正後）",
                rect(cx + (4.0 * s).round() as i32, search_y - (18.0 * s).round() as i32, search_w, (16.0 * s).round() as i32),
                fonts.small,
                pal.muted,
                DT_LEFT.0,
            );
        }
        let ref_rc = rect(cx + search_w + (8.0 * s).round() as i32, search_y, (74.0 * s).round() as i32, box_h);
        let clr_rc = rect(ref_rc.right + (8.0 * s).round() as i32, search_y, (cw - (ref_rc.right + (8.0 * s).round() as i32 - cx)).max((104.0 * s).round() as i32), box_h);
        draw_button(hdc, ref_rc, "更新", ButtonStyle::Secondary, st.hovered == Some(Action::LearnRefresh), &pal, fonts.small, s);
        draw_button(hdc, clr_rc, "すべて消去", ButtonStyle::Danger, st.hovered == Some(Action::LearnClearAll), &pal, fonts.small_bold, s);
        st.hits.push(HitBox { rc: ref_rc, action: Action::LearnRefresh });
        st.hits.push(HitBox { rc: clr_rc, action: Action::LearnClearAll });
    }

    // Scrollable Table
    let table_y = search_y + box_h + (12.0 * s).round() as i32;
    let table_h = (h - table_y - (18.0 * s).round() as i32).max(140);
    let hdr_h = (32.0 * s).round() as i32;
    let row_h = (36.0 * s).round() as i32;
    let filtered = filtered_learning_indices(st);

    st.viewport_h = (table_h - hdr_h).max(60);
    st.content_h = (filtered.len() as i32) * row_h;
    st.scroll_y = st.scroll_y.clamp(0, (st.content_h - st.viewport_h).max(0));

    unsafe {
        draw_round_box(hdc, rect(cx, table_y, cw, table_h), rad, Some(pal.card_bg), Some(pal.border));
        fill_solid(hdc, rect(cx + 1, table_y + hdr_h - 1, cw - 2, 1), pal.divider);

        let col1_w = ((cw as f32) * 0.28).round() as i32;
        let col2_w = ((cw as f32) * 0.28).round() as i32;
        let col4_w = (76.0 * s).round() as i32;
        let col3_w = (cw - col1_w - col2_w - col4_w - (24.0 * s).round() as i32).max(90);
        let x1 = cx + (14.0 * s).round() as i32;
        let x2 = x1 + col1_w;
        let x3 = x2 + col2_w;
        let x4 = x3 + col3_w;

        draw_text(hdc, "よみ", rect(x1, table_y, col1_w, hdr_h), fonts.small_bold, pal.muted, DT_LEFT.0);
        draw_text(hdc, "誤変換（除外）", rect(x2, table_y, col2_w, hdr_h), fonts.small_bold, pal.muted, DT_LEFT.0);
        draw_text(hdc, "訂正後（優先）", rect(x3, table_y, col3_w, hdr_h), fonts.small_bold, pal.muted, DT_LEFT.0);

        let body_top = table_y + hdr_h;
        let body_bot = table_y + table_h - 2;
        if filtered.is_empty() {
            draw_text(
                hdc,
                "訂正履歴はまだありません。変換確定後に Backspace でやり直すか Ctrl+R で再変換すると自動記録されます。",
                rect(cx + (20.0 * s).round() as i32, body_top + (20.0 * s).round() as i32, cw - (40.0 * s).round() as i32, (28.0 * s).round() as i32),
                fonts.small,
                pal.muted,
                DT_CENTER.0,
            );
        } else {
            for (vis_idx, &item_idx) in filtered.iter().enumerate() {
                let ry = body_top + (vis_idx as i32) * row_h - st.scroll_y;
                if ry + row_h <= body_top || ry >= body_bot {
                    continue;
                }
                let item = &st.corrections[item_idx];
                let del_act = Action::LearnDeleteRow(item_idx);
                if st.hovered == Some(del_act) {
                    fill_solid(hdc, rect(cx + 2, ry, cw - 4, row_h), pal.row_hover);
                }
                fill_solid(hdc, rect(cx + 12, ry + row_h - 1, cw - 24, 1), pal.divider);

                draw_text(hdc, &item.reading, rect(x1, ry, col1_w - 8, row_h), fonts.body, pal.text, DT_LEFT.0);
                let rej_txt = if item.rejected.is_empty() { "—" } else { &item.rejected };
                draw_text(hdc, rej_txt, rect(x2, ry, col2_w - 8, row_h), fonts.body, pal.muted, DT_LEFT.0);
                draw_text(hdc, &item.accepted, rect(x3, ry, col3_w - 8, row_h), fonts.body_bold, pal.accent_text, DT_LEFT.0);

                let db = rect(x4, ry + (6.0 * s).round() as i32, (60.0 * s).round() as i32, (24.0 * s).round() as i32);
                draw_button(hdc, db, "削除", ButtonStyle::Danger, st.hovered == Some(del_act), &pal, fonts.small, s);
                st.hits.push(HitBox { rc: db, action: del_act });
            }
        }
    }
    draw_scrollbar(hdc, cx + cw + (8.0 * s).round() as i32, table_y + hdr_h, st.viewport_h, st.content_h, st.scroll_y, &pal, s);
}

fn paint_shortcuts_page(hdc: HDC, st: &mut AppState, cx: i32, cw: i32, h: i32, fonts: &FontSet) {
    let s = st.scale;
    let pal = st.pal;
    let top_clip = (74.0 * s).round() as i32;
    let pad = (16.0 * s).round() as i32;
    let rad = (10.0 * s).round() as i32;
    st.viewport_h = (h - top_clip - (16.0 * s).round() as i32).max(100);

    let sections: &[(&str, &[(&str, &str)])] = &[
        (
            "入力モード切替",
            &[
                ("半角/全角  /  Alt+~  /  Ctrl+Space", "ひらがな (あ) ↔ 直接入力 (A) を切替"),
                ("変換  /  ひらがな", "ひらがなモード (あ) へ直接切替"),
                ("無変換  /  英数", "直接入力モード (A) へ直接切替"),
                ("Ctrl + L", "ライブ変換 ON / OFF を切替"),
                ("Win + Space", "Windows の入力方式（Kotoha / MS-IME 等）を切替"),
            ],
        ),
        (
            "変換・候補選択・インライン英語",
            &[
                ("Space  /  Tab  /  ↓  /  ↑", "候補ポップアップを展開・移動"),
                ("1 〜 9  /  クリック  /  ホイール", "候補を即時選択・ページスクロール"),
                ("Shift + 英字 (例: Rust, GitHub)", "モード切替なしで英単語を入力し Enter でひらがなへ復帰"),
                ("変換中に次の文字を打鍵", "選択中候補を自動確定し、そのまま次文節を入力開始"),
            ],
        ),
        (
            "文節編集・文字種変換・再変換",
            &[
                ("←  /  →", "未確定中のカーソル移動、変換中の文節フォーカス移動"),
                ("Shift + ←  /  Shift + →", "フォーカス中文節の縮小・伸長と再変換"),
                ("Ctrl + R", "直前確定語または選択文字列を再変換（訂正学習へ自動反映）"),
                ("F6 / F7 / F8 / F9 / F10", "ひらがな / 全角カナ / 半角カナ / 全角英数 / 半角英数"),
            ],
        ),
        (
            "Emacs 風ショートカット & スマート変換",
            &[
                ("Ctrl + H / D / A / E", "未確定中のみ Backspace / Delete / 行頭 / 行末"),
                ("Ctrl + M / G / N / P / F / B", "未確定中のみ 確定 / 取消 / 下 / 上 / 右 / 左"),
                ("きょう / あした / きのう / いま", "今日の日付・曜日・和暦・現在時刻を候補に展開"),
                ("=12*(34+56) + Space", "インライン電卓で計算結果（1080 / 1,080）を候補に展開"),
                ("やじるし / かっこ / かんりょう", "記号・括弧・関連絵文字を候補に提案"),
            ],
        ),
    ];

    let mut y = top_clip - st.scroll_y;
    let y_start = y;
    let row_h = (36.0 * s).round() as i32;

    for &(sec_title, rows) in sections {
        unsafe {
            draw_text(hdc, sec_title, rect(cx + 2, y, cw, (22.0 * s).round() as i32), fonts.heading, pal.text, DT_LEFT.0);
        }
        y += (26.0 * s).round() as i32;
        let card_h = (rows.len() as i32) * row_h + (8.0 * s).round() as i32;
        unsafe {
            draw_round_box(hdc, rect(cx, y, cw, card_h), rad, Some(pal.card_bg), Some(pal.border));
            let key_w = (232.0 * s).round() as i32;
            for (idx, &(keys, desc)) in rows.iter().enumerate() {
                let ry = y + (4.0 * s).round() as i32 + (idx as i32) * row_h;
                let k_rc = rect(cx + pad, ry + (6.0 * s).round() as i32, key_w, (24.0 * s).round() as i32);
                draw_round_box(hdc, k_rc, (6.0 * s).round() as i32, Some(pal.window_bg), Some(pal.border));
                draw_text(hdc, keys, rect(k_rc.left + (8.0 * s).round() as i32, k_rc.top, key_w - (16.0 * s).round() as i32, k_rc.bottom - k_rc.top), fonts.small_bold, pal.accent_text, DT_LEFT.0);
                draw_text(hdc, desc, rect(k_rc.right + (14.0 * s).round() as i32, ry, cw - key_w - pad * 2 - (14.0 * s).round() as i32, row_h), fonts.body, pal.text, DT_LEFT.0);
                if idx + 1 < rows.len() {
                    fill_solid(hdc, rect(cx + pad, ry + row_h - 1, cw - pad * 2, 1), pal.divider);
                }
            }
        }
        y += card_h + (16.0 * s).round() as i32;
    }

    st.content_h = y - y_start + (12.0 * s).round() as i32;

    unsafe {
        fill_solid(hdc, rect(cx - 8, 0, cw + 24, top_clip), pal.window_bg);
    }
    draw_page_header(
        hdc, cx, cw,
        "キー操作ガイド",
        "Kotoha Windows TSF IME で利用できるショートカットとスマート変換機能の一覧です。",
        &pal, fonts, s,
    );
    draw_scrollbar(hdc, cx + cw + (8.0 * s).round() as i32, top_clip, st.viewport_h, st.content_h, st.scroll_y, &pal, s);
}

const DIAG_PRESETS: &[(&str, &str, &str)] = &[
    ("橋/箸 (文脈)", "かわを", "はしをわたる"),
    ("箸 (食事文脈)", "しょくじで", "はしをつかう"),
    ("日付展開", "", "きょう"),
    ("インライン電卓", "", "=12*(34+56)"),
];

fn paint_diagnostics_page(hdc: HDC, st: &mut AppState, cx: i32, cw: i32, h: i32, fonts: &FontSet) {
    let s = st.scale;
    let pal = st.pal;
    let rad = (10.0 * s).round() as i32;
    let gap = (8.0 * s).round() as i32;
    let box_h = (32.0 * s).round() as i32;

    draw_page_header(
        hdc, cx, cw,
        "診断・変換テスト",
        "変換精度・レイテンシのリアルタイム検証と Windows 環境ヘルスチェックを行えます。",
        &pal, fonts, s,
    );

    // Pinned Live Conversion Test Card
    let card_y = (78.0 * s).round() as i32;
    let card_h = (176.0 * s).round() as i32;
    let inner_x = cx + (14.0 * s).round() as i32;
    let row_y = card_y + (34.0 * s).round() as i32;
    let btn_w = (122.0 * s).round() as i32;
    let avail = (cw - (28.0 * s).round() as i32 - btn_w - gap * 2).max(180);
    let ctx_w = (avail * 40) / 100;
    let read_w = avail - ctx_w;

    unsafe {
        draw_round_box(hdc, rect(cx, card_y, cw, card_h), rad, Some(pal.card_bg), Some(pal.border));
        draw_text(hdc, "左文脈（任意）", rect(inner_x, card_y + (10.0 * s).round() as i32, ctx_w, (18.0 * s).round() as i32), fonts.small_bold, pal.muted, DT_LEFT.0);
        draw_text(hdc, "読み（ひらがな / 数式）", rect(inner_x + ctx_w + gap, card_y + (10.0 * s).round() as i32, read_w, (18.0 * s).round() as i32), fonts.small_bold, pal.muted, DT_LEFT.0);

        draw_round_box(hdc, rect(inner_x, row_y, ctx_w, box_h), (7.0 * s).round() as i32, Some(pal.input_bg), Some(pal.border));
        draw_round_box(hdc, rect(inner_x + ctx_w + gap, row_y, read_w, box_h), (7.0 * s).round() as i32, Some(pal.input_bg), Some(pal.border));

        let run_rc = rect(inner_x + ctx_w + gap + read_w + gap, row_y, btn_w, box_h);
        draw_button(hdc, run_rc, "変換テスト実行", ButtonStyle::Primary, st.hovered == Some(Action::DiagRunTest), &pal, fonts.small_bold, s);
        st.hits.push(HitBox { rc: run_rc, action: Action::DiagRunTest });

        // Preset chips row
        let chip_y = row_y + box_h + (8.0 * s).round() as i32;
        let mut px = inner_x;
        for (i, &(label, _, _)) in DIAG_PRESETS.iter().enumerate() {
            let act = Action::DiagPreset(i);
            let w_chip = ((label.chars().count() as f32 * 10.5 + 22.0) * s).round() as i32;
            let crc = rect(px, chip_y, w_chip, (24.0 * s).round() as i32);
            draw_button(hdc, crc, label, ButtonStyle::Secondary, st.hovered == Some(act), &pal, fonts.small, s);
            st.hits.push(HitBox { rc: crc, action: act });
            px = crc.right + (6.0 * s).round() as i32;
        }

        // Preview result strip
        let res_y = chip_y + (32.0 * s).round() as i32;
        let res_rc = rect(inner_x, res_y, cw - (28.0 * s).round() as i32, (62.0 * s).round() as i32);
        draw_round_box(hdc, res_rc, (8.0 * s).round() as i32, Some(pal.window_bg), Some(pal.border));
        match &st.preview {
            Some(pr) if pr.ok => {
                let lat_txt = format!("{:.1} ms", pr.ms);
                draw_badge(
                    hdc,
                    rect(res_rc.left + (10.0 * s).round() as i32, res_rc.top + (8.0 * s).round() as i32, (68.0 * s).round() as i32, (20.0 * s).round() as i32),
                    &lat_txt,
                    pal.accent_soft,
                    pal.accent_text,
                    fonts.small_bold,
                    s,
                );
                let top = pr.candidates.first().map(String::as_str).unwrap_or("(候補なし)");
                draw_text(
                    hdc,
                    top,
                    rect(res_rc.left + (86.0 * s).round() as i32, res_rc.top + (6.0 * s).round() as i32, res_rc.right - res_rc.left - (98.0 * s).round() as i32, (24.0 * s).round() as i32),
                    fonts.heading,
                    pal.text,
                    DT_LEFT.0,
                );
                let alts = if pr.candidates.len() > 1 {
                    pr.candidates
                        .iter()
                        .skip(1)
                        .enumerate()
                        .map(|(i, c)| format!("{}. {c}", i + 2))
                        .collect::<Vec<_>>()
                        .join("   ")
                } else {
                    "他候補なし".to_string()
                };
                draw_text(
                    hdc,
                    &alts,
                    rect(res_rc.left + (12.0 * s).round() as i32, res_rc.top + (34.0 * s).round() as i32, res_rc.right - res_rc.left - (24.0 * s).round() as i32, (20.0 * s).round() as i32),
                    fonts.small,
                    pal.muted,
                    DT_LEFT.0,
                );
            }
            Some(_) => {
                draw_text(
                    hdc,
                    "エラー: Kotoha デーモンに接続できません。「一般」タブからデーモンを起動してください。",
                    rect(res_rc.left + (12.0 * s).round() as i32, res_rc.top, res_rc.right - res_rc.left - 24, res_rc.bottom - res_rc.top),
                    fonts.small_bold,
                    pal.danger,
                    DT_LEFT.0,
                );
            }
            None => {
                draw_text(
                    hdc,
                    "プリセットまたは任意の読みを入力して「変換テスト実行」を押してください。",
                    rect(res_rc.left + (12.0 * s).round() as i32, res_rc.top, res_rc.right - res_rc.left - 24, res_rc.bottom - res_rc.top),
                    fonts.small,
                    pal.muted,
                    DT_LEFT.0,
                );
            }
        }
    }

    // Scrollable Doctor Health Checks + Daemon Logs
    let scroll_top = card_y + card_h + (14.0 * s).round() as i32;
    let view_h = (h - scroll_top - (16.0 * s).round() as i32).max(100);
    st.viewport_h = view_h;

    let mut y = scroll_top - st.scroll_y;
    let y_start = y;

    // Toolbar row for Doctor
    let bar_h = (30.0 * s).round() as i32;
    if y + bar_h > scroll_top && y < h {
        unsafe {
            draw_text(hdc, "環境診断 (Kotoha Doctor)", rect(cx + 2, y, (240.0 * s).round() as i32, bar_h), fonts.heading, pal.text, DT_LEFT.0);
            let log_b = rect(cx + cw - (118.0 * s).round() as i32, y, (118.0 * s).round() as i32, (28.0 * s).round() as i32);
            let cfg_b = rect(log_b.left - gap - (118.0 * s).round() as i32, y, (118.0 * s).round() as i32, (28.0 * s).round() as i32);
            let ref_b = rect(cfg_b.left - gap - (92.0 * s).round() as i32, y, (92.0 * s).round() as i32, (28.0 * s).round() as i32);
            draw_button(hdc, ref_b, "診断を更新", ButtonStyle::Secondary, st.hovered == Some(Action::DiagRefresh), &pal, fonts.small, s);
            draw_button(hdc, cfg_b, "設定フォルダ", ButtonStyle::Secondary, st.hovered == Some(Action::OpenConfigFolder), &pal, fonts.small, s);
            draw_button(hdc, log_b, "ログフォルダ", ButtonStyle::Secondary, st.hovered == Some(Action::OpenLocalFolder), &pal, fonts.small, s);
            st.hits.push(HitBox { rc: ref_b, action: Action::DiagRefresh });
            st.hits.push(HitBox { rc: cfg_b, action: Action::OpenConfigFolder });
            st.hits.push(HitBox { rc: log_b, action: Action::OpenLocalFolder });
        }
    }
    y += bar_h + (8.0 * s).round() as i32;

    let check_row_h = (34.0 * s).round() as i32;
    let checks_h = (st.doctor.checks.len() as i32) * check_row_h + (8.0 * s).round() as i32;
    if y + checks_h > scroll_top && y < h {
        unsafe {
            draw_round_box(hdc, rect(cx, y, cw, checks_h), rad, Some(pal.card_bg), Some(pal.border));
            for (i, chk) in st.doctor.checks.iter().enumerate() {
                let ry = y + (4.0 * s).round() as i32 + (i as i32) * check_row_h;
                if ry + check_row_h <= scroll_top || ry >= h {
                    continue;
                }
                draw_badge(
                    hdc,
                    rect(cx + (12.0 * s).round() as i32, ry + (7.0 * s).round() as i32, (48.0 * s).round() as i32, (20.0 * s).round() as i32),
                    if chk.ok { "OK" } else { "注意" },
                    if chk.ok { pal.success_soft } else { pal.warn_soft },
                    if chk.ok { pal.success } else { pal.warn },
                    fonts.small_bold,
                    s,
                );
                draw_text(
                    hdc,
                    &chk.label,
                    rect(cx + (70.0 * s).round() as i32, ry, (186.0 * s).round() as i32, check_row_h),
                    fonts.small_bold,
                    pal.text,
                    DT_LEFT.0,
                );
                draw_text(
                    hdc,
                    &chk.detail,
                    rect(cx + (260.0 * s).round() as i32, ry, (cw - (274.0 * s).round() as i32).max(60), check_row_h),
                    fonts.small,
                    pal.muted,
                    DT_LEFT.0,
                );
                if i + 1 < st.doctor.checks.len() {
                    fill_solid(hdc, rect(cx + 12, ry + check_row_h - 1, cw - 24, 1), pal.divider);
                }
            }
        }
    }
    y += checks_h + (14.0 * s).round() as i32;

    // Daemon log tail box
    let line_h = (18.0 * s).round() as i32;
    let log_box_h = (st.doctor.log_tail.len().max(3) as i32) * line_h + (36.0 * s).round() as i32;
    if y + log_box_h > scroll_top && y < h {
        unsafe {
            draw_round_box(hdc, rect(cx, y, cw, log_box_h), rad, Some(pal.card_bg), Some(pal.border));
            draw_text(
                hdc,
                "最新デーモンログ (%LOCALAPPDATA%\\kotoha)",
                rect(cx + (14.0 * s).round() as i32, y + (8.0 * s).round() as i32, cw - 28, (20.0 * s).round() as i32),
                fonts.small_bold,
                pal.muted,
                DT_LEFT.0,
            );
            for (i, line) in st.doctor.log_tail.iter().enumerate() {
                let ly = y + (30.0 * s).round() as i32 + (i as i32) * line_h;
                if ly + line_h <= scroll_top || ly >= h {
                    continue;
                }
                draw_text(
                    hdc,
                    line,
                    rect(cx + (14.0 * s).round() as i32, ly, cw - (28.0 * s).round() as i32, line_h),
                    fonts.mono,
                    pal.text,
                    DT_LEFT.0,
                );
            }
        }
    }
    y += log_box_h + (16.0 * s).round() as i32;
    st.content_h = y - y_start;

    // Clean mask over pinned top region so scrolled doctor items never paint over the Live Test card!
    unsafe {
        if st.scroll_y > 0 {
            fill_solid(hdc, rect(cx - 8, 0, cw + 24, scroll_top), pal.window_bg);
            // Re-render pinned top region cleanly when scrolled.
            let saved_hits = std::mem::take(&mut st.hits);
            // Keep sidebar hits + scrollable hits below scroll_top
            st.hits = saved_hits
                .into_iter()
                .filter(|hb| hb.rc.left < cx || hb.rc.top >= scroll_top)
                .collect();
            draw_page_header(
                hdc, cx, cw,
                "診断・変換テスト",
                "変換精度・レイテンシのリアルタイム検証と Windows 環境ヘルスチェックを行えます。",
                &pal, fonts, s,
            );
            draw_round_box(hdc, rect(cx, card_y, cw, card_h), rad, Some(pal.card_bg), Some(pal.border));
            draw_text(hdc, "左文脈（任意）", rect(inner_x, card_y + (10.0 * s).round() as i32, ctx_w, (18.0 * s).round() as i32), fonts.small_bold, pal.muted, DT_LEFT.0);
            draw_text(hdc, "読み（ひらがな / 数式）", rect(inner_x + ctx_w + gap, card_y + (10.0 * s).round() as i32, read_w, (18.0 * s).round() as i32), fonts.small_bold, pal.muted, DT_LEFT.0);
            draw_round_box(hdc, rect(inner_x, row_y, ctx_w, box_h), (7.0 * s).round() as i32, Some(pal.input_bg), Some(pal.border));
            draw_round_box(hdc, rect(inner_x + ctx_w + gap, row_y, read_w, box_h), (7.0 * s).round() as i32, Some(pal.input_bg), Some(pal.border));
            let run_rc = rect(inner_x + ctx_w + gap + read_w + gap, row_y, btn_w, box_h);
            draw_button(hdc, run_rc, "変換テスト実行", ButtonStyle::Primary, st.hovered == Some(Action::DiagRunTest), &pal, fonts.small_bold, s);
            st.hits.push(HitBox { rc: run_rc, action: Action::DiagRunTest });
            let chip_y = row_y + box_h + (8.0 * s).round() as i32;
            let mut px = inner_x;
            for (i, &(label, _, _)) in DIAG_PRESETS.iter().enumerate() {
                let act = Action::DiagPreset(i);
                let w_chip = ((label.chars().count() as f32 * 10.5 + 22.0) * s).round() as i32;
                let crc = rect(px, chip_y, w_chip, (24.0 * s).round() as i32);
                draw_button(hdc, crc, label, ButtonStyle::Secondary, st.hovered == Some(act), &pal, fonts.small, s);
                st.hits.push(HitBox { rc: crc, action: act });
                px = crc.right + (6.0 * s).round() as i32;
            }
            let res_y = chip_y + (32.0 * s).round() as i32;
            let res_rc = rect(inner_x, res_y, cw - (28.0 * s).round() as i32, (62.0 * s).round() as i32);
            draw_round_box(hdc, res_rc, (8.0 * s).round() as i32, Some(pal.window_bg), Some(pal.border));
            if let Some(pr) = &st.preview {
                if pr.ok {
                    draw_badge(
                        hdc,
                        rect(res_rc.left + (10.0 * s).round() as i32, res_rc.top + (8.0 * s).round() as i32, (68.0 * s).round() as i32, (20.0 * s).round() as i32),
                        &format!("{:.1} ms", pr.ms),
                        pal.accent_soft,
                        pal.accent_text,
                        fonts.small_bold,
                        s,
                    );
                    let top = pr.candidates.first().map(String::as_str).unwrap_or("(候補なし)");
                    draw_text(hdc, top, rect(res_rc.left + (86.0 * s).round() as i32, res_rc.top + (6.0 * s).round() as i32, res_rc.right - res_rc.left - (98.0 * s).round() as i32, (24.0 * s).round() as i32), fonts.heading, pal.text, DT_LEFT.0);
                    let alts = if pr.candidates.len() > 1 {
                        pr.candidates.iter().skip(1).enumerate().map(|(i, c)| format!("{}. {c}", i + 2)).collect::<Vec<_>>().join("   ")
                    } else {
                        "他候補なし".to_string()
                    };
                    draw_text(hdc, &alts, rect(res_rc.left + (12.0 * s).round() as i32, res_rc.top + (34.0 * s).round() as i32, res_rc.right - res_rc.left - (24.0 * s).round() as i32, (20.0 * s).round() as i32), fonts.small, pal.muted, DT_LEFT.0);
                }
            }
        }
    }
    draw_scrollbar(hdc, cx + cw + (8.0 * s).round() as i32, scroll_top, st.viewport_h, st.content_h, st.scroll_y, &pal, s);
}

fn paint_window(hwnd: HWND, st: &mut AppState) {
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
    }

    let sidebar_w = (224.0 * s).round() as i32;
    let pad = (24.0 * s).round() as i32;
    let cx = sidebar_w + pad;
    let cw = (w - sidebar_w - pad * 2).max(260);

    match st.page {
        Page::General => paint_general_page(hdc, st, cx, cw, h, &fonts),
        Page::Appearance => paint_appearance_page(hdc, st, cx, cw, h, &fonts),
        Page::Dict => paint_dict_page(hdc, st, cx, cw, h, &fonts),
        Page::Learning => paint_learning_page(hdc, st, cx, cw, h, &fonts),
        Page::Shortcuts => paint_shortcuts_page(hdc, st, cx, cw, h, &fonts),
        Page::Diagnostics => paint_diagnostics_page(hdc, st, cx, cw, h, &fonts),
    }

    paint_sidebar(hdc, st, h, &fonts);

    // Toast notification pill at bottom-right
    if let Some((ref msg, ok)) = st.toast {
        let tw = ((msg.chars().count() as f32 * 11.0 + 48.0).clamp(240.0, 520.0) * s).round() as i32;
        let th = (36.0 * s).round() as i32;
        let trc = rect(w - tw - (20.0 * s).round() as i32, h - th - (16.0 * s).round() as i32, tw, th);
        let (bg, border, fg) = if ok {
            (pal.success_soft, pal.success, pal.success)
        } else {
            (pal.danger_soft, pal.danger, pal.danger)
        };
        unsafe {
            draw_round_box(hdc, trc, (10.0 * s).round() as i32, Some(bg), Some(border));
            draw_text(
                hdc,
                msg,
                rect(trc.left + (14.0 * s).round() as i32, trc.top, tw - (28.0 * s).round() as i32, th),
                fonts.small_bold,
                fg,
                DT_CENTER.0,
            );
        }
    }

    unsafe {
        db.flush();
        let _ = EndPaint(hwnd, &ps);
    }
}

fn switch_page(st: &mut AppState, page: Page) {
    st.page = page;
    st.scroll_y = 0;
    st.hovered = None;
    match page {
        Page::Dict => {
            st.user_words = load_user_dict();
        }
        Page::Learning => {
            let (learned, items) = load_corrections(&mut st.client);
            st.learned_readings = learned;
            st.corrections = items;
        }
        Page::Diagnostics | Page::General => {
            st.doctor = collect_doctor_snapshot(&mut st.client, &st.repo_root);
        }
        _ => {}
    }
    let mut rc = RECT::default();
    let _ = unsafe { GetClientRect(st.hwnd, &mut rc) };
    update_edit_visibility_and_layout(st, rc.right - rc.left, rc.bottom - rc.top);
    unsafe {
        let _ = InvalidateRect(st.hwnd, None, false);
    }
}

fn pick_open_tsv(owner: HWND) -> Option<PathBuf> {
    let mut file_buf = vec![0u16; 1024];
    let filter: Vec<u16> = "TSV / Text Files (*.tsv;*.txt)\0*.tsv;*.txt\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title = to_wide_nul("Mozc / Google 日本語入力 TSV 辞書を選択");
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        lpstrTitle: PCWSTR(title.as_ptr()),
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    if unsafe { GetOpenFileNameW(&mut ofn).as_bool() } {
        let len = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
        if len > 0 {
            return Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..len])));
        }
    }
    None
}

fn pick_save_tsv(owner: HWND) -> Option<PathBuf> {
    let mut file_buf = vec![0u16; 1024];
    let default_name: Vec<u16> = "kotoha_user_dict.tsv\0".encode_utf16().collect();
    file_buf[..default_name.len()].copy_from_slice(&default_name);
    let filter: Vec<u16> = "TSV Files (*.tsv)\0*.tsv\0Text Files (*.txt)\0*.txt\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let def_ext = to_wide_nul("tsv");
    let title = to_wide_nul("ユーザー辞書を TSV へエクスポート");
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        lpstrDefExt: PCWSTR(def_ext.as_ptr()),
        lpstrTitle: PCWSTR(title.as_ptr()),
        Flags: OFN_OVERWRITEPROMPT | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    if unsafe { GetSaveFileNameW(&mut ofn).as_bool() } {
        let len = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
        if len > 0 {
            return Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..len])));
        }
    }
    None
}

fn submit_dict_word(st: &mut AppState) {
    let reading = get_edit_text(st.edits.dict_reading).trim().to_string();
    let surface = get_edit_text(st.edits.dict_surface).trim().to_string();
    if reading.is_empty() || surface.is_empty() {
        show_toast(st, "「よみ」と「表記」の両方を入力してください。", false);
        return;
    }
    let pos = POS_OPTIONS
        .get(st.dict_pos_idx)
        .map(|x| x.0)
        .unwrap_or("noun")
        .to_string();

    if let Some((orig_r, orig_s)) = st.dict_editing.take() {
        if let Some(entry) = st
            .user_words
            .iter_mut()
            .find(|w| w.reading == orig_r && w.surface == orig_s)
        {
            entry.reading = reading.clone();
            entry.surface = surface.clone();
            entry.pos = pos;
        }
        let _ = save_user_dict(&st.user_words);
        let _ = st.client.send_reload("settings");
        set_edit_text(st.edits.dict_reading, "");
        set_edit_text(st.edits.dict_surface, "");
        let mut rc = RECT::default();
        let _ = unsafe { GetClientRect(st.hwnd, &mut rc) };
        update_edit_visibility_and_layout(st, rc.right - rc.left, rc.bottom - rc.top);
        show_toast(st, format!("単語を更新しました: {reading} → {surface}"), true);
    } else {
        let dup = st
            .user_words
            .iter_mut()
            .find(|w| w.reading == reading && w.surface == surface);
        if let Some(existing) = dup {
            existing.pos = pos;
        } else {
            st.user_words.push(UserWord {
                reading: reading.clone(),
                surface: surface.clone(),
                pos,
                cost: 1500,
            });
        }
        let _ = save_user_dict(&st.user_words);
        let live = st.client.send_reload("settings").is_some_and(|r| r.ok);
        set_edit_text(st.edits.dict_reading, "");
        set_edit_text(st.edits.dict_surface, "");
        show_toast(
            st,
            if live {
                format!("ユーザー辞書へ追加し即時反映しました: {reading} → {surface}")
            } else {
                format!("ユーザー辞書へ追加しました: {reading} → {surface}")
            },
            true,
        );
    }
}

fn run_diag_preview(st: &mut AppState) {
    let ctx = get_edit_text(st.edits.diag_ctx).trim().to_string();
    let reading = get_edit_text(st.edits.diag_reading).trim().to_string();
    if reading.is_empty() {
        show_toast(st, "テストする「読み」を入力してください。", false);
        return;
    }
    let res = run_convert_preview(&mut st.client, &ctx, &reading);
    st.preview = Some(res);
    unsafe {
        let _ = InvalidateRect(st.hwnd, None, false);
    }
}

fn handle_action(st: &mut AppState, act: Action) {
    match act {
        Action::Nav(p) => switch_page(st, p),
        Action::OpenQuickRegister => {
            // Spawn compact quick-register modal using the current executable.
            if let Ok(exe) = std::env::current_exe() {
                let open_w = to_wide_nul("open");
                let exe_w = to_wide_nul(&exe.to_string_lossy());
                let arg_w = to_wide_nul("--register");
                unsafe {
                    windows::Win32::UI::Shell::ShellExecuteW(
                        None,
                        PCWSTR(open_w.as_ptr()),
                        PCWSTR(exe_w.as_ptr()),
                        PCWSTR(arg_w.as_ptr()),
                        None,
                        windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
                    );
                }
            }
        }
        Action::DaemonStart => {
            if start_daemon(&st.repo_root) {
                st.needs_restart = false;
                show_toast(st, "Kotoha デーモンを起動しています...", true);
                std::thread::sleep(std::time::Duration::from_millis(600));
                st.doctor = collect_doctor_snapshot(&mut st.client, &st.repo_root);
            } else {
                show_toast(st, "linuxime-daemon.exe が見つかりません。先にビルドしてください。", false);
            }
        }
        Action::DaemonRestart => {
            if restart_daemon(&mut st.client, &st.repo_root) {
                st.needs_restart = false;
                show_toast(st, "Kotoha デーモンを再起動しています...", true);
                std::thread::sleep(std::time::Duration::from_millis(600));
                st.doctor = collect_doctor_snapshot(&mut st.client, &st.repo_root);
            } else {
                show_toast(st, "デーモンの再起動に失敗しました。", false);
            }
        }
        Action::DaemonStop => {
            stop_daemon(&mut st.client);
            std::thread::sleep(std::time::Duration::from_millis(250));
            st.doctor = collect_doctor_snapshot(&mut st.client, &st.repo_root);
            show_toast(st, "Kotoha デーモンを停止しました。", true);
        }
        Action::DaemonReload => {
            let ok = st.client.send_reload("settings").is_some_and(|r| r.ok);
            st.doctor = collect_doctor_snapshot(&mut st.client, &st.repo_root);
            if ok {
                show_toast(st, "設定とユーザー辞書をホットリロードしました。", true);
            } else {
                show_toast(st, "デーモンに接続できません。", false);
            }
        }
        Action::ToggleLive => {
            st.cfg.live_conversion = !st.cfg.live_conversion;
            save_and_reload_config(st, false);
        }
        Action::ToggleShiftEn => {
            st.cfg.shift_english_mode = !st.cfg.shift_english_mode;
            save_and_reload_config(st, false);
        }
        Action::ToggleEmoji => {
            st.cfg.emoji_candidates = !st.cfg.emoji_candidates;
            save_and_reload_config(st, false);
        }
        Action::SetPunct(v) => {
            st.cfg.punctuation = match v {
                1 => "en",
                2 => "mixed",
                _ => "jp",
            }
            .to_string();
            save_and_reload_config(st, false);
        }
        Action::SetSpace(v) => {
            st.cfg.space_width = if v == 1 { "full" } else { "half" }.to_string();
            save_and_reload_config(st, false);
        }
        Action::ToggleAutostart => {
            let next = !st.doctor.autostart;
            if set_autostart(next, &st.repo_root) {
                st.doctor.autostart = next;
                show_toast(
                    st,
                    if next {
                        "Windows ログイン時の自動起動を有効にしました。"
                    } else {
                        "Windows ログイン時の自動起動を無効にしました。"
                    },
                    true,
                );
            } else {
                show_toast(st, "kotoha-tray.exe が見つからないため自動起動を設定できませんでした。", false);
            }
        }
        Action::StepThreads(d) => {
            let next = (st.cfg.threads as i32 + d).clamp(1, 16) as usize;
            if next != st.cfg.threads {
                st.cfg.threads = next;
                save_and_reload_config(st, true);
            }
        }
        Action::StepBranches(d) => {
            let next = (st.cfg.max_branches as i32 + d).clamp(0, 4) as usize;
            if next != st.cfg.max_branches {
                st.cfg.max_branches = next;
                save_and_reload_config(st, true);
            }
        }
        Action::StepMargin(d) => {
            let next = ((st.cfg.branch_margin + d as f64 * 0.1).clamp(0.0, 6.0) * 10.0).round() / 10.0;
            if (next - st.cfg.branch_margin).abs() > 1e-6 {
                st.cfg.branch_margin = next;
                save_and_reload_config(st, true);
            }
        }
        Action::ResetDefaults => {
            let title = to_wide_nul("確認");
            let text = to_wide_nul("一般設定と外観設定を既定値に戻しますか？");
            let ans = unsafe {
                MessageBoxW(
                    st.hwnd,
                    PCWSTR(text.as_ptr()),
                    PCWSTR(title.as_ptr()),
                    MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                )
            };
            if ans == IDYES {
                st.cfg = KotohaConfig::default();
                save_and_reload_config(st, false);
            }
        }
        Action::OpenConfigFolder => open_folder(&config_dir()),
        Action::OpenLocalFolder => open_folder(&local_data_dir()),
        Action::SetTheme(v) => {
            st.cfg.ui.theme = match v {
                1 => ThemeMode::Light,
                2 => ThemeMode::Dark,
                _ => ThemeMode::Auto,
            };
            save_and_reload_config(st, false);
        }
        Action::StepFontSize(d) => {
            let next = (st.cfg.ui.font_size as i32 + d).clamp(11, 22) as u32;
            if next != st.cfg.ui.font_size {
                st.cfg.ui.font_size = next;
                save_and_reload_config(st, false);
            }
        }
        Action::StepPageSize(d) => {
            let next = (st.cfg.ui.page_size as i32 + d).clamp(5, 9) as usize;
            if next != st.cfg.ui.page_size {
                st.cfg.ui.page_size = next;
                save_and_reload_config(st, false);
            }
        }
        Action::ToggleFooter => {
            st.cfg.ui.show_footer = !st.cfg.ui.show_footer;
            save_and_reload_config(st, false);
        }
        Action::ToggleModeHud => {
            st.cfg.ui.show_mode_indicator = !st.cfg.ui.show_mode_indicator;
            save_and_reload_config(st, false);
        }
        Action::TestHud => {
            st.hud_flip = !st.hud_flip;
            let badge = if st.hud_flip {
                ModeBadge::Hiragana
            } else {
                ModeBadge::Direct
            };
            let mut wr = RECT::default();
            let _ = unsafe { GetWindowRect(st.hwnd, &mut wr) };
            let anchor = RECT {
                left: (wr.left + wr.right) / 2 - 36,
                top: wr.top + 190,
                right: (wr.left + wr.right) / 2 + 36,
                bottom: wr.top + 210,
            };
            let mut preview_ui = st.cfg.ui;
            preview_ui.show_mode_indicator = true;
            if let Some(ref hud) = st.hud_preview {
                hud.show(badge, anchor, preview_ui);
            }
        }
        Action::CyclePos => {
            st.dict_pos_idx = (st.dict_pos_idx + 1) % POS_OPTIONS.len();
        }
        Action::DictSubmit => submit_dict_word(st),
        Action::DictCancelEdit => {
            st.dict_editing = None;
            set_edit_text(st.edits.dict_reading, "");
            set_edit_text(st.edits.dict_surface, "");
            let mut rc = RECT::default();
            let _ = unsafe { GetClientRect(st.hwnd, &mut rc) };
            update_edit_visibility_and_layout(st, rc.right - rc.left, rc.bottom - rc.top);
        }
        Action::DictEditRow(idx) => {
            if let Some(w) = st.user_words.get(idx).cloned() {
                st.dict_editing = Some((w.reading.clone(), w.surface.clone()));
                set_edit_text(st.edits.dict_reading, &w.reading);
                set_edit_text(st.edits.dict_surface, &w.surface);
                let norm = normalize_pos_code(&w.pos);
                st.dict_pos_idx = POS_OPTIONS
                    .iter()
                    .position(|&(c, _)| c == norm)
                    .unwrap_or(0);
                let mut rc = RECT::default();
                let _ = unsafe { GetClientRect(st.hwnd, &mut rc) };
                update_edit_visibility_and_layout(st, rc.right - rc.left, rc.bottom - rc.top);
                unsafe {
                    let _ = SetFocus(st.edits.dict_surface);
                }
            }
        }
        Action::DictDeleteRow(idx) => {
            if idx < st.user_words.len() {
                let removed = st.user_words.remove(idx);
                if st
                    .dict_editing
                    .as_ref()
                    .is_some_and(|(r, s)| *r == removed.reading && *s == removed.surface)
                {
                    st.dict_editing = None;
                }
                let _ = save_user_dict(&st.user_words);
                let _ = st.client.send_reload("settings");
                show_toast(st, format!("「{} → {}」を削除しました。", removed.reading, removed.surface), true);
            }
        }
        Action::DictImport => {
            if let Some(src) = pick_open_tsv(st.hwnd) {
                match import_tsv_into_user_dict(&src) {
                    Ok((added, total)) => {
                        st.user_words = load_user_dict();
                        let _ = st.client.send_reload("settings");
                        show_toast(st, format!("{added} 語をインポートしました（合計 {total} 語）。"), true);
                    }
                    Err(e) => show_toast(st, format!("インポートに失敗しました: {e}"), false),
                }
            }
        }
        Action::DictExport => {
            if let Some(dst) = pick_save_tsv(st.hwnd) {
                match save_user_dict_to(&dst, &st.user_words) {
                    Ok(()) => show_toast(st, format!("{} 語をエクスポートしました。", st.user_words.len()), true),
                    Err(e) => show_toast(st, format!("エクスポートに失敗しました: {e}"), false),
                }
            }
        }
        Action::DictRefresh => {
            st.user_words = load_user_dict();
            show_toast(st, format!("ユーザー辞書を再読込しました（{} 語）。", st.user_words.len()), true);
        }
        Action::LearnRefresh => {
            let (learned, items) = load_corrections(&mut st.client);
            st.learned_readings = learned;
            st.corrections = items;
            show_toast(st, "学習・訂正履歴を更新しました。", true);
        }
        Action::LearnDeleteRow(idx) => {
            if let Some(item) = st.corrections.get(idx).cloned() {
                delete_correction(&mut st.client, &item.reading, &item.accepted);
                let (learned, items) = load_corrections(&mut st.client);
                st.learned_readings = learned;
                st.corrections = items;
                show_toast(st, format!("訂正ルール「{} → {}」を削除しました。", item.reading, item.accepted), true);
            }
        }
        Action::LearnClearAll => {
            let title = to_wide_nul("学習履歴の全消去");
            let text = to_wide_nul("学習・訂正履歴をすべて消去しますか？\nこの操作は元に戻せません。");
            let ans = unsafe {
                MessageBoxW(
                    st.hwnd,
                    PCWSTR(text.as_ptr()),
                    PCWSTR(title.as_ptr()),
                    MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                )
            };
            if ans == IDYES {
                clear_memory(&mut st.client);
                let (learned, items) = load_corrections(&mut st.client);
                st.learned_readings = learned;
                st.corrections = items;
                show_toast(st, "学習・訂正履歴をすべて消去しました。", true);
            }
        }
        Action::DiagRunTest => run_diag_preview(st),
        Action::DiagPreset(i) => {
            if let Some(&(_, ctx, reading)) = DIAG_PRESETS.get(i) {
                set_edit_text(st.edits.diag_ctx, ctx);
                set_edit_text(st.edits.diag_reading, reading);
                run_diag_preview(st);
            }
        }
        Action::DiagRefresh => {
            st.doctor = collect_doctor_snapshot(&mut st.client, &st.repo_root);
            show_toast(st, "環境診断とデーモンログを更新しました。", true);
        }
    }
    unsafe {
        let _ = InvalidateRect(st.hwnd, None, false);
    }
}

unsafe extern "system" fn app_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    if ptr == 0 {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let cell = unsafe { &*(ptr as *const RefCell<AppState>) };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_GETMINMAXINFO => {
            let mmi = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
            let scale = cell.try_borrow().map(|st| st.scale).unwrap_or(1.0);
            mmi.ptMinTrackSize.x = (820.0 * scale).round() as i32;
            mmi.ptMinTrackSize.y = (560.0 * scale).round() as i32;
            LRESULT(0)
        }
        WM_SIZE => {
            let w = (lparam.0 & 0xFFFF) as i16 as i32;
            let h = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            if let Ok(st) = cell.try_borrow() {
                update_edit_visibility_and_layout(&st, w, h);
            }
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            let suggested = unsafe { &*(lparam.0 as *const RECT) };
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.scale = if new_dpi >= 96 { new_dpi as f32 / 96.0 } else { 1.0 };
                let new_font = make_font("Yu Gothic UI", 13.5 * st.scale, 400);
                unsafe {
                    let _ = DeleteObject(st.edit_font);
                    st.edit_font = new_font;
                    for e in st.edits.all() {
                        SendMessageW(e, WM_SETFONT, WPARAM(new_font.0 as usize), LPARAM(1));
                    }
                    let _ = MoveWindow(
                        hwnd,
                        suggested.left,
                        suggested.top,
                        suggested.right - suggested.left,
                        suggested.bottom - suggested.top,
                        true,
                    );
                }
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.pal = Palette::current();
                apply_window_chrome(hwnd, st.pal.dark);
                unsafe {
                    let _ = DeleteObject(st.edit_brush);
                    st.edit_brush = CreateSolidBrush(COLORREF(st.pal.input_bg));
                    for e in st.edits.all() {
                        let _ = InvalidateRect(e, None, true);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            if let Ok(st) = cell.try_borrow() {
                let hdc = HDC(wparam.0 as *mut c_void);
                unsafe {
                    SetTextColor(hdc, COLORREF(st.pal.text));
                    SetBkColor(hdc, COLORREF(st.pal.input_bg));
                }
                return LRESULT(st.edit_brush.0 as isize);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_COMMAND => {
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            let id = (wparam.0 & 0xFFFF) as isize;
            if code == EN_CHANGE_CODE {
                if let Ok(mut st) = cell.try_borrow_mut() {
                    if id == ID_DICT_SEARCH {
                        st.dict_filter = get_edit_text(st.edits.dict_search);
                        st.scroll_y = 0;
                        unsafe {
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    } else if id == ID_LEARN_SEARCH {
                        st.learn_filter = get_edit_text(st.edits.learn_search);
                        st.scroll_y = 0;
                        unsafe {
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_EDIT_ENTER => {
            let edit_ptr = wparam.0 as *mut c_void;
            if let Ok(mut st) = cell.try_borrow_mut() {
                if edit_ptr == st.edits.dict_reading.0 || edit_ptr == st.edits.dict_surface.0 {
                    submit_dict_word(&mut st);
                    unsafe {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                } else if edit_ptr == st.edits.diag_ctx.0 || edit_ptr == st.edits.diag_reading.0 {
                    run_diag_preview(&mut st);
                }
            }
            LRESULT(0)
        }
        WM_EDIT_ESCAPE => {
            if let Ok(mut st) = cell.try_borrow_mut() {
                if st.page == Page::Dict && st.dict_editing.is_some() {
                    handle_action(&mut st, Action::DictCancelEdit);
                }
            }
            LRESULT(0)
        }
        WM_SWITCH_PAGE => {
            let next_page = Page::from_usize(wparam.0);
            if let Ok(mut st) = cell.try_borrow_mut() {
                switch_page(&mut st, next_page);
            }
            unsafe {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            if let Ok(mut st) = cell.try_borrow_mut() {
                paint_window(hwnd, &mut st);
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
                // Check in reverse order so pinned headers/overlays take precedence over scrolled items.
                let hit = st
                    .hits
                    .iter()
                    .rev()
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
            let act = cell.try_borrow().ok().and_then(|st| {
                st.hits
                    .iter()
                    .rev()
                    .find(|h| pt_in_rect(h.rc, x, y))
                    .map(|h| h.action)
            });
            if let Some(a) = act {
                if let Ok(mut st) = cell.try_borrow_mut() {
                    handle_action(&mut st, a);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
            if let Ok(mut st) = cell.try_borrow_mut() {
                let max_scroll = (st.content_h - st.viewport_h).max(0);
                if max_scroll > 0 {
                    let step = (44.0 * st.scale).round() as i32;
                    let next = (st.scroll_y - if delta > 0 { step } else { -step }).clamp(0, max_scroll);
                    if next != st.scroll_y {
                        st.scroll_y = next;
                        unsafe {
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_TOAST {
                if let Ok(mut st) = cell.try_borrow_mut() {
                    st.toast = None;
                }
                unsafe {
                    let _ = KillTimer(hwnd, TIMER_TOAST);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            } else if wparam.0 == TIMER_STATUS {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    let st = &mut *guard;
                    let prev_online = st.doctor.status.is_some();
                    st.doctor = collect_doctor_snapshot(&mut st.client, &st.repo_root);
                    if st.doctor.status.is_some() != prev_online || st.page == Page::General || st.page == Page::Diagnostics {
                        unsafe {
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe {
                let _ = KillTimer(hwnd, TIMER_TOAST);
                let _ = KillTimer(hwnd, TIMER_STATUS);
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn create_child_edit(
    parent: HWND,
    hinst: HINSTANCE,
    id: isize,
    font: HFONT,
    initial: &str,
) -> HWND {
    let cls = to_wide_nul("EDIT");
    let txt = to_wide_nul(initial);
    let style = WINDOW_STYLE(WS_CHILD.0 | WS_TABSTOP.0 | ES_AUTOHSCROLL as u32);
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(cls.as_ptr()),
            PCWSTR(txt.as_ptr()),
            style,
            0,
            0,
            100,
            24,
            parent,
            HMENU(id as *mut c_void),
            hinst,
            None,
        )
        .unwrap_or_default()
    };
    unsafe {
        SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
        let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, app_edit_subclass_proc as *const () as isize);
        if prev != 0 {
            let _ = ORIG_APP_EDIT_PROC.compare_exchange(
                0,
                prev,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
    }
    hwnd
}

pub fn run_settings_app(hinst: HINSTANCE, initial_page: Page) {
    let class_w = to_wide_nul(SETTINGS_CLASS);

    // Single-instance handoff: if Settings is already open, switch page & focus it!
    if let Ok(existing) = unsafe { FindWindowW(PCWSTR(class_w.as_ptr()), PCWSTR::null()) } {
        if !existing.0.is_null() {
            unsafe {
                let _ = PostMessageW(existing, WM_SWITCH_PAGE, WPARAM(initial_page as usize), LPARAM(0));
                let _ = ShowWindow(existing, SW_RESTORE);
                let _ = SetForegroundWindow(existing);
            }
            return;
        }
    }

    let cursor = unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };
    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(app_wnd_proc),
        hInstance: hinst,
        hCursor: cursor,
        lpszClassName: PCWSTR(class_w.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&wc);
    }

    let title_w = to_wide_nul("Kotoha (ことは) 設定");
    let scr_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let scr_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    let init_w = 980;
    let init_h = 680;
    let x = ((scr_w - init_w) / 2).max(20);
    let y = ((scr_h - init_h) / 2).max(20);

    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            WS_OVERLAPPEDWINDOW,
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
        return;
    };

    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let scale = if dpi >= 96 { dpi as f32 / 96.0 } else { 1.0 };
    let w = (980.0 * scale).round().min((scr_w - 40) as f32) as i32;
    let h = (690.0 * scale).round().min((scr_h - 60) as f32) as i32;
    unsafe {
        let _ = MoveWindow(hwnd, ((scr_w - w) / 2).max(16), ((scr_h - h) / 2).max(16), w, h, false);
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

    let edit_font = make_font("Yu Gothic UI", 13.5 * scale, 400);
    let edit_brush = unsafe { CreateSolidBrush(COLORREF(pal.input_bg)) };
    let edits = Edits {
        dict_reading: create_child_edit(hwnd, hinst, ID_DICT_READING, edit_font, ""),
        dict_surface: create_child_edit(hwnd, hinst, ID_DICT_SURFACE, edit_font, ""),
        dict_search: create_child_edit(hwnd, hinst, ID_DICT_SEARCH, edit_font, ""),
        learn_search: create_child_edit(hwnd, hinst, ID_LEARN_SEARCH, edit_font, ""),
        diag_ctx: create_child_edit(hwnd, hinst, ID_DIAG_CTX, edit_font, "かわを"),
        diag_reading: create_child_edit(hwnd, hinst, ID_DIAG_READING, edit_font, "はしをわたる"),
    };

    let repo_root = find_repo_root();
    let mut client = DaemonClient::new();
    let cfg = KotohaConfig::load();
    let doctor = collect_doctor_snapshot(&mut client, &repo_root);
    let user_words = load_user_dict();
    let (learned_readings, corrections) = load_corrections(&mut client);
    let hud_preview = ModeIndicatorWindow::create(hinst);

    let state = Box::new(RefCell::new(AppState {
        hwnd,
        edits,
        edit_font,
        edit_brush,
        icon,
        hud_preview,
        hud_flip: false,
        pal,
        scale,
        page: initial_page,
        scroll_y: 0,
        content_h: 0,
        viewport_h: 500,
        hovered: None,
        tracking_mouse: false,
        hits: Vec::new(),
        toast: None,
        repo_root,
        client,
        cfg,
        needs_restart: false,
        doctor,
        user_words,
        dict_pos_idx: 0,
        dict_editing: None,
        dict_filter: String::new(),
        learned_readings,
        corrections,
        learn_filter: String::new(),
        preview: None,
    }));

    {
        let st = state.borrow();
        let mut crc = RECT::default();
        let _ = unsafe { GetClientRect(hwnd, &mut crc) };
        update_edit_visibility_and_layout(&st, crc.right - crc.left, crc.bottom - crc.top);
    }

    let raw = Box::into_raw(state);
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
        let _ = SetTimer(hwnd, TIMER_STATUS, 5000, None);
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
        let _ = DeleteObject(st.edit_font);
        let _ = DeleteObject(st.edit_brush);
        if !st.icon.0.is_null() {
            let _ = DestroyIcon(st.icon);
        }
    }
    let _ = run_quick_register;
}
