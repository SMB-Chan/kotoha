//! `kotoha-setup.exe` — Native Windows 11 GUI & Silent Installer / Uninstaller for Kotoha.
//!
//! Supported invocations:
//! - `kotoha-setup.exe`                       -> Interactive Windows 11 Fluent Setup Wizard
//! - `kotoha-setup.exe --silent` / `/S`       -> Silent unattended install (Winget / scripts)
//! - `kotoha-setup.exe --online`              -> Force online download mode
//! - `kotoha-setup.exe --payload <dir|zip>`   -> Install from explicit local payload
//! - `kotoha-setup.exe --uninstall`           -> Interactive Uninstall Wizard
//! - `kotoha-setup.exe --uninstall --silent`  -> Silent unattended uninstall

#![cfg(windows)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod engine;
mod sfx;
mod ui;

use std::path::PathBuf;

use windows::Win32::Foundation::HINSTANCE;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};

use engine::{
    InstallOptions, cleanup_user_session, finalize_user_session, is_elevated, run_worker_install,
    run_worker_uninstall, spawn_elevated_worker, wait_process,
};

struct Cli {
    uninstall: bool,
    silent: bool,
    worker_install: bool,
    worker_uninstall: bool,
    remove_user_data: bool,
    status_file: Option<PathBuf>,
    opts: InstallOptions,
}

fn parse_cli() -> Cli {
    let mut cli = Cli {
        uninstall: false,
        silent: false,
        worker_install: false,
        worker_uninstall: false,
        remove_user_data: false,
        status_file: None,
        opts: InstallOptions::default(),
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].to_ascii_lowercase().as_str() {
            "--uninstall" | "/uninstall" => {
                cli.uninstall = true;
                i += 1;
            }
            "--silent" | "/s" | "/silent" | "/verysilent" | "-s" => {
                cli.silent = true;
                i += 1;
            }
            "--worker-install" => {
                cli.worker_install = true;
                i += 1;
            }
            "--worker-uninstall" => {
                cli.worker_uninstall = true;
                i += 1;
            }
            "--online" => {
                cli.opts.force_online = true;
                i += 1;
            }
            "--no-autostart" => {
                cli.opts.autostart = false;
                i += 1;
            }
            "--no-launch" => {
                cli.opts.launch_after = false;
                i += 1;
            }
            "--remove-user-data" => {
                cli.remove_user_data = true;
                i += 1;
            }
            "--install-dir" if i + 1 < args.len() => {
                cli.opts.install_dir = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--payload" if i + 1 < args.len() => {
                cli.opts.payload_arg = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--status-file" if i + 1 < args.len() => {
                cli.status_file = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            _ => {
                i += 1;
            }
        }
    }
    cli
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let cli = parse_cli();

    if cli.worker_install {
        let code = match run_worker_install(&cli.opts, cli.status_file.as_deref()) {
            Ok(()) => 0,
            Err(_) => 1,
        };
        std::process::exit(code);
    }

    if cli.worker_uninstall {
        let code = match run_worker_uninstall(cli.status_file.as_deref()) {
            Ok(()) => 0,
            Err(_) => 1,
        };
        std::process::exit(code);
    }

    if cli.silent {
        if cli.uninstall {
            let ok = if is_elevated() {
                run_worker_uninstall(None).is_ok()
            } else if let Ok(h) = spawn_elevated_worker("--worker-uninstall") {
                wait_process(h) == 0
            } else {
                false
            };
            if ok {
                cleanup_user_session(cli.remove_user_data);
                std::process::exit(0);
            } else {
                std::process::exit(1);
            }
        } else {
            let ok = if is_elevated() {
                run_worker_install(&cli.opts, None).is_ok()
            } else {
                let mut a = format!(
                    "--worker-install --install-dir \"{}\"",
                    cli.opts.install_dir.display()
                );
                if cli.opts.force_online {
                    a.push_str(" --online");
                }
                if let Some(ref p) = cli.opts.payload_arg {
                    a.push_str(&format!(" --payload \"{}\"", p.display()));
                }
                if let Ok(h) = spawn_elevated_worker(&a) {
                    wait_process(h) == 0
                } else {
                    false
                }
            };
            if ok {
                finalize_user_session(&cli.opts);
                std::process::exit(0);
            } else {
                std::process::exit(1);
            }
        }
    }

    let hinst: HINSTANCE = unsafe { GetModuleHandleW(None).unwrap_or_default().into() };
    ui::run_wizard(hinst, cli.uninstall, cli.opts);
}
