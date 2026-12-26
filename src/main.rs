//! One exe, four jobs. The tray process stays running and starts the others when they are needed:
//!   (none) | /sleep | /tray   the tray process, or a message to the one already running
//!   /play                     the shader, full screen on every monitor
//!   /manager                  the catalogue window
//!   /import <id>              the Shadertoy window; saves the shader, or prints why it couldn't
//! The installer is this same exe with "Setup" in its file name; /uninstall is what Windows' app list runs.
#![windows_subsystem = "windows"]

mod import;
mod play;
mod player;
mod setup;
mod store;
mod system;
mod tray;
mod ui;

use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};

fn main() {
    unsafe { let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); }
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("/play") => play::run(),
        Some("/manager") => ui::run(),
        Some("/import") => {
            if let Err(problem) = import::run(args.get(1).map_or("", String::as_str)) {
                print!("{problem}");
                std::process::exit(1);
            }
        }
        Some("/uninstall") => setup::run(true),
        None if setup::is_installer() => setup::run(false),
        command => tray::run(command),
    }
}
