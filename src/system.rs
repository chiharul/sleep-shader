//! Small Windows helpers shared by the four jobs.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use windows::core::{w, Interface, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::{CreateEventW, OpenMutexW, SetEvent, SYNCHRONIZATION_SYNCHRONIZE};
use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, SHGetKnownFolderPath, ShellExecuteW, ShellLink, KF_FLAG_DEFAULT};
use windows::Win32::UI::WindowsAndMessaging::*;

pub const SHOW: &str = "SleepShader.Show";
pub const SLEEP: &str = "SleepShader.Sleep";
pub const RELOAD: &str = "SleepShader.Reload";
pub const QUIT: &str = "SleepShader.Quit";
/// Exists while the tray process runs.
pub const RUNNING: PCWSTR = w!("SleepShader.Running");
/// Exists only while the full-screen shader is up.
pub const PLAYING: PCWSTR = w!("SleepShader.Playing");

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const RUN_NAME: PCWSTR = w!("SleepShader");

/// Opens (or makes) a named event that other SleepShader processes can wait on.
pub fn event(name: &str) -> HANDLE { unsafe { CreateEventW(None, false, false, &HSTRING::from(name)).unwrap() } }
pub fn signal(name: &str) { unsafe { let _ = SetEvent(event(name)); } } // the handle is left open, so an unheard signal isn't lost

pub fn spawn(job: &str) -> Option<Child> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    Command::new(std::env::current_exe().ok()?).arg(job).creation_flags(CREATE_NO_WINDOW).spawn().ok()
}

pub fn exe() -> HSTRING { HSTRING::from(std::env::current_exe().unwrap().as_os_str()) }

/// The moon icon that build.rs puts in the exe.
pub fn icon() -> HICON { unsafe { LoadIconW(Some(GetModuleHandleW(None).unwrap().into()), PCWSTR(1 as _)).unwrap_or_default() } }

pub fn wide(text: &str) -> Vec<u16> { text.encode_utf16().chain([0]).collect() }

/// Shows or hides nothing by itself: registers a window class and makes one window of it.
pub fn window(class: PCWSTR, title: &str, ex: WINDOW_EX_STYLE, style: WINDOW_STYLE, rect: (i32, i32, i32, i32), proc: WNDPROC) -> Result<windows::Win32::Foundation::HWND> {
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSW {
            style: CS_OWNDC, lpfnWndProc: proc, hInstance: instance, hIcon: icon(), hCursor: LoadCursorW(None, IDC_ARROW)?, lpszClassName: class,
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(windows::Win32::Graphics::Gdi::GetStockObject(windows::Win32::Graphics::Gdi::BLACK_BRUSH).0),
            ..Default::default()
        };
        RegisterClassW(&wc); // fails harmlessly when the class is already there
        CreateWindowExW(ex, class, &HSTRING::from(title), style, rect.0, rect.1, rect.2, rect.3, None, None, Some(instance), None)
    }
}

fn registry_text(key: PCWSTR, name: PCWSTR) -> Option<String> {
    let mut text = [0u16; 1024];
    let mut size = size_of_val(&text) as u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_SZ, None, Some(text.as_mut_ptr().cast()), Some(&mut size)).ok().ok()?; }
    Some(String::from_utf16_lossy(&text[..text.iter().position(|c| *c == 0)?]))
}

pub fn set_registry_text(key: PCWSTR, name: PCWSTR, text: &str) -> Result<()> {
    let text = wide(text);
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key, name, REG_SZ.0, Some(text.as_ptr().cast()), text.len() as u32 * 2).ok() }
}

/// The command Windows runs at sign-in, if it's switched on.
pub fn autostart_command() -> Option<String> { registry_text(RUN_KEY, RUN_NAME) }
pub fn autostart() -> bool { autostart_command().is_some() }

/// Starts this exe with Windows, or nothing.
pub fn set_autostart(exe: Option<HSTRING>) -> Result<()> {
    match exe {
        Some(exe) => set_registry_text(RUN_KEY, RUN_NAME, &format!("\"{exe}\" /tray")),
        None if autostart() => unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME).ok() },
        None => Ok(()),
    }
}

fn known_folder(id: &windows::core::GUID) -> PathBuf {
    unsafe {
        let Ok(path) = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) else { return PathBuf::new() };
        let text = path.to_string().unwrap_or_default();
        CoTaskMemFree(Some(path.0.cast()));
        text.into()
    }
}

pub fn desktop_icon() -> PathBuf { known_folder(&FOLDERID_Desktop).join("Sleep (shader).lnk") }
pub fn start_menu_icon() -> PathBuf { known_folder(&FOLDERID_Programs).join("Sleep Shader.lnk") }

fn new_link() -> Result<IShellLinkW> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); // already done on a window's thread
        CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
    }
}

pub fn create_shortcut(at: &Path, exe: &HSTRING, arguments: &str) -> Result<()> {
    let link = new_link()?;
    unsafe {
        link.SetPath(exe)?;
        link.SetArguments(&HSTRING::from(arguments))?;
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(at.as_os_str()), true)
    }
}

/// The program a shortcut opens.
pub fn shortcut_target(at: &Path) -> Option<PathBuf> {
    let link = new_link().ok()?;
    let mut path = [0u16; 1024];
    unsafe {
        link.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(at.as_os_str()), STGM_READ).ok()?;
        link.GetPath(&mut path, std::ptr::null_mut(), 0).ok()?;
    }
    Some(String::from_utf16_lossy(&path[..path.iter().position(|c| *c == 0)?]).into())
}

/// Closes the running app and waits until it is gone.
pub fn quit_running() -> std::result::Result<(), String> {
    let running = || unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, RUNNING).map(|h| CloseHandle(h)).is_ok() };
    if !running() { return Ok(()); }
    signal(QUIT);
    for _ in 0..50 {
        if !running() { return Ok(()); }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err("Sleep Shader is still running. Right-click its moon icon in the tray, choose Exit, then try again.".into())
}

/// Opens a web page in the person's own browser.
pub fn open_url(url: &str) {
    unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL); }
}
