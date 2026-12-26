//! Installs the app for the current user (no admin rights needed) and removes it again.

use crate::{store, system, ui};
use eframe::egui::*;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::{fs, io};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::System::Registry::{RegDeleteTreeW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD};

/// Where Windows' "Apps & features" list looks.
const APP_LIST: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\SleepShader");

fn folder() -> PathBuf { store::local_app_data().join("Programs").join("SleepShader") }
fn installed_exe() -> PathBuf { folder().join("SleepShader.exe") }

pub fn is_installer() -> bool {
    std::env::current_exe().is_ok_and(|p| p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().contains("setup")))
}

fn install(desktop: bool, autostart: bool) -> Result<(), String> {
    system::quit_running()?;
    let exe = installed_exe();
    let link = HSTRING::from(exe.as_os_str());
    let copy = || -> io::Result<u64> {
        fs::create_dir_all(folder())?;
        fs::copy(std::env::current_exe()?, &exe)
    };
    let size = copy().map_err(|e| format!("The files could not be copied: {e}"))? as u32 / 1024;
    let register = || -> windows::core::Result<()> {
        system::create_shortcut(&system::start_menu_icon(), &link, "")?;
        if desktop { system::create_shortcut(&system::desktop_icon(), &link, "/sleep")?; }
        system::set_autostart(autostart.then(|| link.clone()))?;
        for (name, text) in [
            (w!("DisplayName"), "Sleep Shader".to_string()), (w!("DisplayVersion"), env!("CARGO_PKG_VERSION").into()), (w!("DisplayIcon"), link.to_string()),
            (w!("InstallLocation"), folder().display().to_string()), (w!("UninstallString"), format!("\"{link}\" /uninstall")),
        ] { system::set_registry_text(APP_LIST, name, &text)?; }
        for (name, number) in [(w!("EstimatedSize"), size), (w!("NoModify"), 1), (w!("NoRepair"), 1)] {
            unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, APP_LIST, name, REG_DWORD.0, Some((&raw const number).cast()), 4).ok()?; }
        }
        Ok(())
    };
    register().map_err(|e| format!("Windows refused part of the setup: {}", e.message()))
}

fn uninstall(delete_data: bool) -> Result<(), String> {
    system::quit_running()?;
    let exe = installed_exe();
    // Another copy may have made its own icons; leave those alone.
    for icon in [system::start_menu_icon(), system::desktop_icon()] {
        if system::shortcut_target(&icon).as_ref() == Some(&exe) { let _ = fs::remove_file(icon); }
    }
    if system::autostart_command().is_some_and(|c| c.contains(&*exe.to_string_lossy())) { let _ = system::set_autostart(None); }
    if delete_data {
        let data = store::local_app_data().join("SleepShader");
        if data.exists() { fs::remove_dir_all(data).map_err(|e| format!("Your saved shaders could not be deleted: {e}"))?; }
    }
    unsafe { let _ = RegDeleteTreeW(HKEY_CURRENT_USER, APP_LIST); }
    Ok(())
}

/// A program can't delete its own file while it runs, so a hidden command does it just after this window closes.
fn delete_exe_soon() {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let command = format!("/d /c \"ping -n 3 127.0.0.1 >nul & del \"{}\" & rmdir \"{}\"\"", installed_exe().display(), folder().display());
    let _ = Command::new("cmd").raw_arg(command).current_dir(std::env::temp_dir()).creation_flags(CREATE_NO_WINDOW).spawn();
}

pub fn run(remove: bool) {
    let viewport = ViewportBuilder::default().with_inner_size([500.0, 270.0]).with_resizable(false).with_maximize_button(false).with_icon(ui::icon());
    let options = eframe::NativeOptions { viewport, centered: true, ..Default::default() };
    let title = if remove { "Remove Sleep Shader" } else { "Sleep Shader Setup" };
    let _ = eframe::run_native(title, options, Box::new(move |cc| {
        ui::style(&cc.egui_ctx);
        Ok(Box::new(Window { remove, desktop: true, autostart: true, delete_data: false, result: None }))
    }));
}

struct Window { remove: bool, desktop: bool, autostart: bool, delete_data: bool, result: Option<Result<(), String>> }

impl eframe::App for Window {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        let close = || ctx.send_viewport_cmd(ViewportCommand::Close);
        CentralPanel::default().frame(Frame::new().fill(ui::BG).inner_margin(24.0)).show(ctx, |ui| {
            let done = matches!(self.result, Some(Ok(())));
            ui.label(ui::heading(match (self.remove, done) {
                (false, false) => "Install Sleep Shader", (false, true) => "Sleep Shader is installed",
                (true, false) => "Remove Sleep Shader?", (true, true) => "Sleep Shader was removed",
            }));
            ui.add_space(4.0);
            if done {
                ui.colored_label(ui::DIM, if self.remove { "You can close this window." } else { "It runs as a moon icon in the tray, next to the clock. Put the PC to sleep to see your shader." });
            } else if self.remove {
                ui.colored_label(ui::DIM, "Sleep will go back to normal.");
                ui.checkbox(&mut self.delete_data, "Also delete my saved shaders, settings and Shadertoy login");
            } else {
                ui.colored_label(ui::DIM, format!("Goes in {}", folder().display()));
                ui.checkbox(&mut self.desktop, "Put a Sleep icon on my desktop");
                ui.checkbox(&mut self.autostart, "Start with Windows (needed for the Sleep button to keep playing the shader)");
            }
            if let Some(Err(problem)) = &self.result { ui.colored_label(ui::BAD, problem); }
            ui.with_layout(Layout::bottom_up(Align::Min), |ui| ui.horizontal(|ui| {
                if !done {
                    if ui.add(ui::primary(if self.remove { "Remove" } else { "Install" })).clicked() {
                        self.result = Some(if self.remove { uninstall(self.delete_data) } else { install(self.desktop, self.autostart) });
                    }
                    if ui.button("Cancel").clicked() { close(); }
                } else if self.remove {
                    if ui.add(ui::primary("Close")).clicked() { close(); }
                } else {
                    if ui.add(ui::primary("Open Sleep Shader")).clicked() { let _ = Command::new(installed_exe()).spawn(); close(); }
                    if ui.button("Close").clicked() { let _ = Command::new(installed_exe()).arg("/tray").spawn(); close(); }
                }
            }));
        });
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        if self.remove && matches!(self.result, Some(Ok(()))) { delete_exe_soon(); }
    }
}
