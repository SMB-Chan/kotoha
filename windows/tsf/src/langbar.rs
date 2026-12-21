//! Windows 11 taskbar input mode button (`GUID_LBI_INPUTMODE`) for Kotoha.
//!
//! Renders crisp high-contrast `あ` / `A` icons directly via GDI DIB sections
//! (respecting Windows taskbar dark/light theme) and provides a right-click menu.

use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;

use windows::Win32::Foundation::{BOOL, COLORREF, E_INVALIDARG, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateBitmap,
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, DrawTextW, DT_CENTER, DT_SINGLELINE, DT_VCENTER,
    FF_SWISS, OUT_DEFAULT_PRECIS, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::TextServices::{
    ITfLangBarItem, ITfLangBarItem_Impl, ITfLangBarItemButton, ITfLangBarItemButton_Impl,
    ITfLangBarItemSink, ITfMenu, ITfSource, ITfSource_Impl, TF_LBI_ICON, TF_LBI_STATUS,
    TF_LBI_STYLE_BTN_BUTTON, TF_LBI_STYLE_SHOWNINTRAY, TF_LBI_TEXT, TF_LBI_TOOLTIP,
    TF_LANGBARITEMINFO, TF_LBMENUF_CHECKED, TF_LBMENUF_RADIOCHECKED, TF_LBMENUF_SEPARATOR,
    TfLBIClick,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};
use windows_core::{BSTR, Error, GUID, Interface, IUnknown, PCWSTR, Result, implement};

use crate::guids::{CLSID_KOTOHA_TEXT_SERVICE, GUID_LBI_INPUTMODE_STANDARD};

pub const MENU_ID_HIRAGANA: u32 = 1;
pub const MENU_ID_DIRECT: u32 = 2;
pub const MENU_ID_TOGGLE_LIVE: u32 = 3;
pub const MENU_ID_RELOAD: u32 = 4;
pub const MENU_ID_SETTINGS: u32 = 5;
pub const MENU_ID_REGISTER_WORD: u32 = 6;
pub const MENU_ID_USER_DICT: u32 = 7;
pub const MENU_ID_LEARNING: u32 = 8;
pub const MENU_ID_DIAGNOSTICS: u32 = 9;

const SINK_COOKIE: u32 = 0x4B4F_5401;

pub type LangBarActionCallback = Rc<dyn Fn(u32)>;

struct LangBarInner {
    direct: bool,
    live: bool,
    sink: Option<ITfLangBarItemSink>,
    on_action: LangBarActionCallback,
}

#[implement(ITfLangBarItemButton, ITfLangBarItem, ITfSource)]
pub struct KotohaLangBarButton {
    inner: RefCell<LangBarInner>,
}

impl KotohaLangBarButton {
    pub fn new(direct: bool, live: bool, on_action: LangBarActionCallback) -> Self {
        Self {
            inner: RefCell::new(LangBarInner {
                direct,
                live,
                sink: None,
                on_action,
            }),
        }
    }

    pub fn set_state(&self, direct: bool, live: bool) {
        let sink = {
            let mut inner = self.inner.borrow_mut();
            if inner.direct == direct && inner.live == live {
                return;
            }
            inner.direct = direct;
            inner.live = live;
            inner.sink.clone()
        };
        if let Some(sink) = sink {
            unsafe {
                let _ = sink.OnUpdate(TF_LBI_ICON | TF_LBI_TEXT | TF_LBI_TOOLTIP | TF_LBI_STATUS);
            }
        }
    }
}

fn is_taskbar_light_theme() -> bool {
    let subkey: Vec<u16> = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let value: Vec<u16> = "SystemUsesLightTheme"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut data: u32 = 0;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut data).cast::<c_void>()),
            Some(&mut size),
        )
    };
    ok.is_ok() && data != 0
}

/// Generate a crisp 32x32 32-bit BGRA icon displaying `あ` or `A` for the Windows taskbar.
pub fn create_mode_icon(direct: bool) -> Result<HICON> {
    const SIZE: i32 = 32;
    let light_taskbar = is_taskbar_light_theme();
    let fg_val: u8 = if light_taskbar { 24 } else { 245 };

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIZE,
            biHeight: -SIZE, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    unsafe {
        let hdc = CreateCompatibleDC(None);
        let mut bits: *mut c_void = std::ptr::null_mut();
        let hbm_color = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let old_bmp = SelectObject(hdc, hbm_color);

        // Zero BGRA buffer (transparent background).
        let pixel_count = (SIZE * SIZE) as usize;
        let pixels = std::slice::from_raw_parts_mut(bits.cast::<u32>(), pixel_count);
        pixels.fill(0);

        let face: Vec<u16> = "Yu Gothic UI\0".encode_utf16().collect();
        let font = CreateFontW(
            if direct { -24 } else { -23 },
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
        let old_font = SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT);
        // Draw in pure white on black so we can lift luminance cleanly into the alpha channel.
        SetTextColor(hdc, COLORREF(0x00FF_FFFF));
        let mut glyph: Vec<u16> = if direct { "A" } else { "あ" }.encode_utf16().collect();
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: SIZE,
            bottom: SIZE,
        };
        DrawTextW(
            hdc,
            &mut glyph,
            &mut rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );

        SelectObject(hdc, old_font);
        let _ = DeleteObject(font);
        SelectObject(hdc, old_bmp);
        let _ = DeleteDC(hdc);

        // Convert drawn luminance into premultiplied BGRA with taskbar-matching foreground.
        for px in pixels.iter_mut() {
            let b = (*px & 0xFF) as u32;
            let g = ((*px >> 8) & 0xFF) as u32;
            let r = ((*px >> 16) & 0xFF) as u32;
            let alpha = ((r * 3 + g * 6 + b) / 10).min(255);
            if alpha == 0 {
                *px = 0;
            } else {
                let c = (u32::from(fg_val) * alpha) / 255;
                *px = (alpha << 24) | (c << 16) | (c << 8) | c;
            }
        }

        let mask_bytes = vec![0u8; (SIZE * SIZE / 8) as usize];
        let hbm_mask = CreateBitmap(SIZE, SIZE, 1, 1, Some(mask_bytes.as_ptr().cast::<c_void>()));
        let info = ICONINFO {
            fIcon: BOOL(1),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&info);
        let _ = DeleteObject(hbm_color);
        let _ = DeleteObject(hbm_mask);
        icon
    }
}

impl ITfLangBarItem_Impl for KotohaLangBarButton_Impl {
    fn GetInfo(&self, pinfo: *mut TF_LANGBARITEMINFO) -> Result<()> {
        if pinfo.is_null() {
            return Err(Error::from(E_INVALIDARG));
        }
        let desc = "Kotoha 入力モード";
        let mut sz = [0u16; 32];
        for (dst, src) in sz.iter_mut().zip(desc.encode_utf16()) {
            *dst = src;
        }
        unsafe {
            *pinfo = TF_LANGBARITEMINFO {
                clsidService: CLSID_KOTOHA_TEXT_SERVICE,
                guidItem: GUID_LBI_INPUTMODE_STANDARD,
                dwStyle: TF_LBI_STYLE_BTN_BUTTON | TF_LBI_STYLE_SHOWNINTRAY,
                ulSort: 0,
                szDescription: sz,
            };
        }
        Ok(())
    }

    fn GetStatus(&self) -> Result<u32> {
        Ok(0)
    }

    fn Show(&self, _fshow: BOOL) -> Result<()> {
        Ok(())
    }

    fn GetTooltipString(&self) -> Result<BSTR> {
        let inner = self.inner.borrow();
        let mode = if inner.direct {
            "直接入力 (A)"
        } else {
            "ひらがな (あ)"
        };
        let live = if inner.live { "ON" } else { "OFF" };
        Ok(BSTR::from(format!(
            "Kotoha (ことは) — {mode} / ライブ変換 {live}"
        )))
    }
}

impl ITfLangBarItemButton_Impl for KotohaLangBarButton_Impl {
    fn OnClick(&self, click: TfLBIClick, _pt: &POINT, _prcarea: *const RECT) -> Result<()> {
        if click == TfLBIClick(2) || click == TfLBIClick(0) {
            // Left click toggles Hiragana <-> Direct.
            let (cb, next_id) = {
                let inner = self.inner.borrow();
                let id = if inner.direct {
                    MENU_ID_HIRAGANA
                } else {
                    MENU_ID_DIRECT
                };
                (Rc::clone(&inner.on_action), id)
            };
            cb(next_id);
        }
        Ok(())
    }

    fn InitMenu(&self, pmenu: Option<&ITfMenu>) -> Result<()> {
        let Some(menu) = pmenu else {
            return Ok(());
        };
        let (direct, live) = {
            let inner = self.inner.borrow();
            (inner.direct, inner.live)
        };
        let add = |id: u32, flags: u32, label: &str| {
            let w: Vec<u16> = label.encode_utf16().collect();
            unsafe {
                let _ = menu.AddMenuItem(id, flags, None, None, &w, std::ptr::null_mut());
            }
        };
        add(
            MENU_ID_HIRAGANA,
            if !direct { TF_LBMENUF_RADIOCHECKED } else { 0 },
            "ひらがな (あ)",
        );
        add(
            MENU_ID_DIRECT,
            if direct { TF_LBMENUF_RADIOCHECKED } else { 0 },
            "直接入力 (A)",
        );
        add(0, TF_LBMENUF_SEPARATOR, "");
        add(
            MENU_ID_TOGGLE_LIVE,
            if live { TF_LBMENUF_CHECKED } else { 0 },
            "ライブ変換 (Ctrl+L)",
        );
        add(0, TF_LBMENUF_SEPARATOR, "");
        add(MENU_ID_REGISTER_WORD, 0, "単語登録...");
        add(MENU_ID_USER_DICT, 0, "ユーザー辞書ツール...");
        add(MENU_ID_LEARNING, 0, "学習・訂正履歴...");
        add(MENU_ID_DIAGNOSTICS, 0, "変換テスト・診断...");
        add(0, TF_LBMENUF_SEPARATOR, "");
        add(MENU_ID_SETTINGS, 0, "Kotoha 設定 (プロパティ)...");
        add(MENU_ID_RELOAD, 0, "辞書・設定を再読み込み");
        Ok(())
    }

    fn OnMenuSelect(&self, wid: u32) -> Result<()> {
        let cb = Rc::clone(&self.inner.borrow().on_action);
        cb(wid);
        Ok(())
    }

    fn GetIcon(&self) -> Result<HICON> {
        let direct = self.inner.borrow().direct;
        create_mode_icon(direct)
    }

    fn GetText(&self) -> Result<BSTR> {
        let direct = self.inner.borrow().direct;
        Ok(BSTR::from(if direct { "A" } else { "あ" }))
    }
}

impl ITfSource_Impl for KotohaLangBarButton_Impl {
    fn AdviseSink(&self, riid: *const GUID, punk: Option<&IUnknown>) -> Result<u32> {
        if riid.is_null() {
            return Err(Error::from(E_INVALIDARG));
        }
        let iid = unsafe { *riid };
        if iid != ITfLangBarItemSink::IID {
            return Err(Error::from(windows::Win32::Foundation::E_NOINTERFACE));
        }
        let Some(punk) = punk else {
            return Err(Error::from(E_INVALIDARG));
        };
        let sink: ITfLangBarItemSink = punk.cast()?;
        self.inner.borrow_mut().sink = Some(sink);
        Ok(SINK_COOKIE)
    }

    fn UnadviseSink(&self, dwcookie: u32) -> Result<()> {
        if dwcookie == SINK_COOKIE {
            self.inner.borrow_mut().sink = None;
            Ok(())
        } else {
            Err(Error::from(E_INVALIDARG))
        }
    }
}
