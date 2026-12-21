//! Shared UI appearance settings and Kotoha brand icon rendering for Windows components
//! (`kotoha_tsf.dll`, `kotoha-tray.exe`, and `kotoha-settings.exe`).

use std::ffi::c_void;
use std::path::PathBuf;

use windows::Win32::Foundation::{BOOL, COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateBitmap,
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, DrawTextW, DT_CENTER, DT_SINGLELINE, DT_VCENTER,
    FF_SWISS, OUT_DEFAULT_PRECIS, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};
use windows_core::{PCWSTR, Result};

/// Color theme preference for candidate popup and mode HUD.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    Auto,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// Appearance settings shared across candidate window, mode HUD, and Settings GUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiAppearance {
    pub theme: ThemeMode,
    pub font_size: u32,
    pub page_size: usize,
    pub show_footer: bool,
    pub show_mode_indicator: bool,
}

impl Default for UiAppearance {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Auto,
            font_size: 15,
            page_size: 9,
            show_footer: true,
            show_mode_indicator: true,
        }
    }
}

impl UiAppearance {
    /// Resolve whether dark palette should be used given Windows theme + user preference.
    pub fn is_dark(self) -> bool {
        match self.theme {
            ThemeMode::Auto => is_windows_apps_dark_theme(),
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
        }
    }

    /// Best-effort fallback load directly from `%APPDATA%\kotoha\config.toml`.
    pub fn load_from_config_file() -> Self {
        let mut ui = Self::default();
        let Ok(appdata) = std::env::var("APPDATA") else {
            return ui;
        };
        let path = PathBuf::from(appdata).join("kotoha").join("config.toml");
        let Ok(content) = std::fs::read_to_string(path) else {
            return ui;
        };
        for raw in content.lines() {
            let line = raw.split('#').next().unwrap_or("").trim();
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim().trim_matches('"').trim_matches('\'');
            match key {
                "candidate_theme" | "ui_theme" => ui.theme = ThemeMode::from_str_lossy(val),
                "candidate_font_size" | "ui_font_size" => {
                    if let Ok(n) = val.parse::<u32>() {
                        ui.font_size = n.clamp(11, 22);
                    }
                }
                "candidate_page_size" | "ui_page_size" => {
                    if let Ok(n) = val.parse::<usize>() {
                        ui.page_size = n.clamp(5, 9);
                    }
                }
                "show_candidate_footer" | "ui_footer" => {
                    if let Ok(b) = val.parse::<bool>() {
                        ui.show_footer = b;
                    }
                }
                "show_mode_indicator" | "ui_mode_indicator" => {
                    if let Ok(b) = val.parse::<bool>() {
                        ui.show_mode_indicator = b;
                    }
                }
                _ => {}
            }
        }
        ui
    }
}

/// Check Windows `AppsUseLightTheme` registry key (`true` = Dark Mode).
pub fn is_windows_apps_dark_theme() -> bool {
    let subkey: Vec<u16> = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let value: Vec<u16> = "AppsUseLightTheme"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut data: u32 = 1;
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
    ok.is_ok() && data == 0
}

/// Generate a crisp 32x32 branded Kotoha icon (`言` on deep-teal rounded badge matching `assets/kotoha.svg`).
/// When `online == false`, renders a muted slate badge with an amber status dot.
pub fn create_kotoha_brand_icon(online: bool) -> Result<HICON> {
    const SIZE: i32 = 32;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIZE,
            biHeight: -SIZE,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    unsafe {
        // 1. Render crisp anti-aliased `言` glyph luminance mask on an offscreen DIB.
        let hdc_g = CreateCompatibleDC(None);
        let mut g_bits: *mut c_void = std::ptr::null_mut();
        let hbm_g = CreateDIBSection(hdc_g, &bmi, DIB_RGB_COLORS, &mut g_bits, None, 0)?;
        let old_g = SelectObject(hdc_g, hbm_g);
        let px_count = (SIZE * SIZE) as usize;
        let g_pixels = std::slice::from_raw_parts_mut(g_bits.cast::<u32>(), px_count);
        g_pixels.fill(0);

        let face: Vec<u16> = "Yu Gothic UI\0".encode_utf16().collect();
        let font = CreateFontW(
            -21,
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
        let old_font = SelectObject(hdc_g, font);
        SetBkMode(hdc_g, TRANSPARENT);
        SetTextColor(hdc_g, COLORREF(0x00FF_FFFF));
        let mut glyph: Vec<u16> = "言".encode_utf16().collect();
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: SIZE,
            bottom: SIZE,
        };
        DrawTextW(
            hdc_g,
            &mut glyph,
            &mut rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        SelectObject(hdc_g, old_font);
        let _ = DeleteObject(font);

        // Snapshot glyph alpha values.
        let mut glyph_alpha = vec![0u8; px_count];
        for (i, &px) in g_pixels.iter().enumerate() {
            let b = (px & 0xFF) as u32;
            let g = ((px >> 8) & 0xFF) as u32;
            let r = ((px >> 16) & 0xFF) as u32;
            glyph_alpha[i] = ((r * 3 + g * 6 + b) / 10).min(255) as u8;
        }
        SelectObject(hdc_g, old_g);
        let _ = DeleteObject(hbm_g);
        let _ = DeleteDC(hdc_g);

        // 2. Compose rounded-square gradient badge + subtle leaf highlight + glyph.
        let hdc = CreateCompatibleDC(None);
        let mut bits: *mut c_void = std::ptr::null_mut();
        let hbm_color = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let pixels = std::slice::from_raw_parts_mut(bits.cast::<u32>(), px_count);

        let pad = 1.5_f32;
        let radius = 7.2_f32;
        let half = (SIZE as f32) * 0.5;
        let inner = half - pad - radius;

        for y in 0..SIZE {
            for x in 0..SIZE {
                let fx = x as f32 + 0.5;
                let fy = y as f32 + 0.5;
                let dx = (fx - half).abs() - inner;
                let dy = (fy - half).abs() - inner;
                let dist = (dx.max(0.0).hypot(dy.max(0.0))) + dx.max(dy).min(0.0) - radius;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    pixels[(y * SIZE + x) as usize] = 0;
                    continue;
                }

                let t = ((fx + fy) / (2.0 * SIZE as f32)).clamp(0.0, 1.0);
                let (mut r, mut g, mut b) = if online {
                    // Deep navy-teal (#1d3557) -> Kotoha teal (#0f5e6e) -> emerald (#14807a)
                    if t < 0.55 {
                        let k = t / 0.55;
                        (
                            29.0 + (15.0 - 29.0) * k,
                            53.0 + (94.0 - 53.0) * k,
                            87.0 + (110.0 - 87.0) * k,
                        )
                    } else {
                        let k = (t - 0.55) / 0.45;
                        (
                            15.0 + (20.0 - 15.0) * k,
                            94.0 + (128.0 - 94.0) * k,
                            110.0 + (122.0 - 110.0) * k,
                        )
                    }
                } else {
                    // Muted slate when daemon is stopped/starting
                    (
                        72.0 + 18.0 * t,
                        78.0 + 18.0 * t,
                        88.0 + 18.0 * t,
                    )
                };

                // Soft diagonal mint sheen in upper-right quadrant (leaf motif).
                if online && fx + (SIZE as f32 - fy) > 28.0 {
                    let sheen = 0.14_f32;
                    r = r * (1.0 - sheen) + 167.0 * sheen;
                    g = g * (1.0 - sheen) + 243.0 * sheen;
                    b = b * (1.0 - sheen) + 208.0 * sheen;
                }

                // Blend white `言` glyph.
                let ga = (glyph_alpha[(y * SIZE + x) as usize] as f32) / 255.0;
                if ga > 0.0 {
                    r = r * (1.0 - ga) + 248.0 * ga;
                    g = g * (1.0 - ga) + 250.0 * ga;
                    b = b * (1.0 - ga) + 252.0 * ga;
                }

                // Offline indicator dot (warm amber) at bottom-right corner.
                if !online {
                    let dot_d = (fx - 25.0).hypot(fy - 25.0);
                    let dot_cov = (4.2 - dot_d).clamp(0.0, 1.0);
                    if dot_cov > 0.0 {
                        r = r * (1.0 - dot_cov) + 245.0 * dot_cov;
                        g = g * (1.0 - dot_cov) + 158.0 * dot_cov;
                        b = b * (1.0 - dot_cov) + 11.0 * dot_cov;
                    }
                }

                let a = (cov * 255.0).round().clamp(0.0, 255.0) as u32;
                let pr = ((r.clamp(0.0, 255.0) * cov).round() as u32).min(255);
                let pg = ((g.clamp(0.0, 255.0) * cov).round() as u32).min(255);
                let pb = ((b.clamp(0.0, 255.0) * cov).round() as u32).min(255);
                pixels[(y * SIZE + x) as usize] = (a << 24) | (pr << 16) | (pg << 8) | pb;
            }
        }
        let _ = DeleteDC(hdc);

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
