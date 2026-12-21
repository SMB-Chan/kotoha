//! `kotoha-settings.exe` — Native Windows 11 Fluent Settings, User Dictionary,
//! Learning History, Keymap Reference, Diagnostics, and Quick Word Registration UI for Kotoha.

#![cfg(windows)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod data;
mod quick_register;
mod theme;

use windows::Win32::Foundation::HINSTANCE;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};

use app::Page;

struct CliOptions {
    page: Page,
    register_mode: bool,
    reading: Option<String>,
    surface: Option<String>,
}

fn parse_cli() -> CliOptions {
    let mut opts = CliOptions {
        page: Page::General,
        register_mode: false,
        reading: None,
        surface: None,
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].to_ascii_lowercase().as_str() {
            "--register" | "-r" | "register" => {
                opts.register_mode = true;
                i += 1;
            }
            "--page" | "-p" if i + 1 < args.len() => {
                opts.page = Page::from_cli(&args[i + 1]);
                i += 2;
            }
            "--reading" if i + 1 < args.len() => {
                opts.reading = Some(args[i + 1].clone());
                i += 2;
            }
            "--surface" if i + 1 < args.len() => {
                opts.surface = Some(args[i + 1].clone());
                i += 2;
            }
            other => {
                if let Some(p) = other.strip_prefix("--page=") {
                    opts.page = Page::from_cli(p);
                } else if matches!(
                    other,
                    "general" | "appearance" | "dict" | "dictionary" | "learning" | "shortcuts" | "diagnostics" | "diag"
                ) {
                    opts.page = Page::from_cli(other);
                }
                i += 1;
            }
        }
    }
    opts
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let hinst: HINSTANCE = unsafe { GetModuleHandleW(None).unwrap_or_default().into() };
    let opts = parse_cli();

    if opts.register_mode {
        let open_dict = quick_register::run_quick_register(
            hinst,
            opts.reading.as_deref(),
            opts.surface.as_deref(),
        );
        if open_dict {
            app::run_settings_app(hinst, Page::Dict);
        }
    } else {
        app::run_settings_app(hinst, opts.page);
    }
}
