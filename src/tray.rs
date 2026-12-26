//! The process that stays running: tray icon, sleep triggers, and waking up again.

use crate::{store::{self, Settings}, system};
use std::cell::{Cell, RefCell};
use std::process::Child;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::RemoteDesktop::{WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION};
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::SystemServices::{GUID_CONSOLE_DISPLAY_STATE, GUID_SYSTEM_AWAYMODE};
use windows::Win32::System::Threading::{CreateMutexW, WaitForMultipleObjects, INFINITE};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const TRAY: u32 = WM_APP;
const SIGNAL: u32 = WM_APP + 1; // wparam: 0 = show catalogue, 1 = play, 2 = settings changed, 3 = quit
const TIMER: usize = 1;

struct Tray {
    hwnd: HWND,
    taskbar_created: u32,
    settings: RefCell<Settings>,
    player: RefCell<Option<Child>>,
    manager: RefCell<Option<Child>>,
    mouse_start: Cell<POINT>,
    idle_floor: Cell<u32>,
    started_at: Cell<u32>,
    input_seen: Cell<u32>,
    locked: Cell<bool>,
    display_off: Cell<bool>,
}

thread_local! { static STATE: RefCell<Option<&'static Tray>> = const { RefCell::new(None) }; }

pub fn run(command: Option<&str>) {
    unsafe {
        // Only one copy runs; a second launch just tells the first one what to do.
        let _mutex = CreateMutexW(None, true, system::RUNNING);
        let first = GetLastError() != ERROR_ALREADY_EXISTS;
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        match command {
            Some("/sleep") => system::signal(system::SLEEP),
            Some("/tray") => {}
            _ => system::signal(system::SHOW),
        }
        if !first { return; }
        store::ensure_default();

        let Ok(hwnd) = system::window(w!("SleepShaderTray"), "Sleep Shader tray", WS_EX_TOOLWINDOW, WS_POPUP, (0, 0, 0, 0), Some(proc)) else { return };
        let tray: &'static Tray = Box::leak(Box::new(Tray {
            hwnd, taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")), settings: RefCell::new(Settings::load()),
            player: RefCell::default(), manager: RefCell::default(), mouse_start: Cell::default(), idle_floor: Cell::new(GetTickCount()),
            started_at: Cell::default(), input_seen: Cell::default(), locked: Cell::default(), display_off: Cell::default(),
        }));
        STATE.set(Some(tray));
        tray.icon(NIM_ADD, None);
        tray.request_power();
        tray.register_hotkey();
        for setting in [&GUID_SYSTEM_AWAYMODE, &GUID_CONSOLE_DISPLAY_STATE] { let _ = RegisterPowerSettingNotification(hwnd.into(), setting, DEVICE_NOTIFY_WINDOW_HANDLE); }
        let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
        SetTimer(Some(hwnd), TIMER, 1000, None);

        let target = hwnd.0 as isize;
        std::thread::spawn(move || {
            let events = [system::SHOW, system::SLEEP, system::RELOAD, system::QUIT].map(system::event);
            loop {
                let hit = WaitForMultipleObjects(&events, false, INFINITE).0 as usize;
                let _ = PostMessageW(Some(HWND(target as _)), SIGNAL, WPARAM(hit), LPARAM(0));
            }
        });

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() { DispatchMessageW(&msg); }
        tray.icon(NIM_DELETE, None);
        for child in [&tray.player, &tray.manager] { if let Some(mut c) = child.take() { let _ = c.kill(); let _ = c.wait(); } }
    }
}

extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if let Some(tray) = STATE.with_borrow(|t| *t) { tray.handle(msg, wp, lp); }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn running(child: &RefCell<Option<Child>>) -> bool {
    child.borrow_mut().as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)))
}

impl Tray {
    fn handle(&self, msg: u32, wp: WPARAM, lp: LPARAM) {
        match msg {
            WM_TIMER => self.tick(),
            WM_HOTKEY => self.play(),
            SIGNAL => match wp.0 {
                0 => self.show_manager(),
                1 => self.play(),
                2 => {
                    self.settings.replace(Settings::load());
                    self.request_power();
                    self.register_hotkey();
                }
                3 => unsafe { PostQuitMessage(0) },
                _ => {}
            },
            TRAY => match lp.0 as u32 { WM_LBUTTONDBLCLK => self.show_manager(), WM_RBUTTONUP => self.menu(), _ => {} },
            WM_POWERBROADCAST if wp.0 as u32 == PBT_POWERSETTINGCHANGE => {
                let change = unsafe { &*(lp.0 as *const POWERBROADCAST_SETTING) };
                let value = unsafe { std::ptr::read_unaligned(change.Data.as_ptr().cast::<u32>()) };
                if change.PowerSetting == GUID_CONSOLE_DISPLAY_STATE { self.display_off.set(value == 0); }
                if change.PowerSetting == GUID_SYSTEM_AWAYMODE && value == 1 && self.settings.borrow().sleep_button { self.play(); }
            }
            WM_POWERBROADCAST if wp.0 as u32 == PBT_APMRESUMEAUTOMATIC => self.idle_floor.set(unsafe { GetTickCount() }),
            WM_WTSSESSION_CHANGE => match wp.0 as u32 { WTS_SESSION_LOCK => self.locked.set(true), WTS_SESSION_UNLOCK => self.locked.set(false), _ => {} },
            m if m == self.taskbar_created => self.icon(NIM_ADD, None), // Explorer restarted and forgot the icon
            _ => {}
        }
    }

    fn icon(&self, action: NOTIFY_ICON_MESSAGE, warning: Option<&str>) {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.hwnd, uID: 1, uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: TRAY, hIcon: system::icon(), ..Default::default()
        };
        let put = |to: &mut [u16], text: &str| { let t = system::wide(text); let n = t.len().min(to.len() - 1); to[..n].copy_from_slice(&t[..n]); };
        put(&mut data.szTip, "Sleep Shader");
        if let Some(text) = warning {
            data.uFlags |= NIF_INFO;
            data.dwInfoFlags = NIIF_WARNING;
            put(&mut data.szInfoTitle, "Sleep Shader");
            put(&mut data.szInfo, text);
        }
        unsafe { let _ = Shell_NotifyIconW(action, &data); }
    }

    fn menu(&self) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            for (id, label) in [(1, "Sleep now"), (2, "Open catalogue"), (3, "Exit")] { let _ = AppendMenuW(menu, MF_STRING, id, &HSTRING::from(label)); }
            let mut at = POINT::default();
            let _ = GetCursorPos(&mut at);
            let _ = SetForegroundWindow(self.hwnd); // otherwise the menu stays open when you click elsewhere
            let choice = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, self.hwnd, None).0;
            let _ = DestroyMenu(menu);
            match choice { 1 => self.play(), 2 => self.show_manager(), 3 => PostQuitMessage(0), _ => {} }
        }
    }

    fn show_manager(&self) {
        if running(&self.manager) {
            unsafe {
                if let Ok(window) = FindWindowW(PCWSTR::null(), w!("Sleep Shader")) {
                    if IsIconic(window).as_bool() { let _ = ShowWindow(window, SW_RESTORE); }
                    let _ = SetForegroundWindow(window);
                }
            }
        } else {
            self.manager.replace(system::spawn("/manager"));
        }
    }

    fn register_hotkey(&self) {
        unsafe {
            let _ = UnregisterHotKey(Some(self.hwnd), 1);
            let Some(k) = &self.settings.borrow().hotkey else { return };
            if RegisterHotKey(Some(self.hwnd), 1, HOT_KEY_MODIFIERS(k.mods) | MOD_NOREPEAT, k.key).is_err() {
                self.icon(NIM_MODIFY, Some("Another program already uses your sleep shortcut. Pick a different one in the catalogue window."));
            }
        }
    }

    /// Asking for away mode makes Windows answer Start > Sleep by turning the screen off but leaving the PC running.
    /// It then reports that it entered away mode, which is the cue to turn the screen back on and play.
    fn request_power(&self) {
        let mut flags = ES_CONTINUOUS;
        if self.settings.borrow().sleep_button { flags |= ES_AWAYMODE_REQUIRED; }
        if self.player.borrow().is_some() { flags |= ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED; }
        unsafe { SetThreadExecutionState(flags); }
    }

    fn play(&self) {
        if self.player.borrow().is_some() { return; }
        if !store::has(&self.settings.borrow().active) { return self.show_manager(); }
        self.player.replace(system::spawn("/play"));
        self.request_power();
        unsafe {
            self.started_at.set(GetTickCount());
            SetTimer(Some(self.hwnd), TIMER, 100, None);
        }
    }

    fn stop(&self) {
        let Some(mut child) = self.player.take() else { return };
        self.request_power();
        unsafe {
            SetTimer(Some(self.hwnd), TIMER, 1000, None);
            self.idle_floor.set(GetTickCount());
            if self.settings.borrow().lock { let _ = LockWorkStation(); }
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    fn tick(&self) {
        let now = unsafe { GetTickCount() };
        let last_input = last_input();
        if self.player.borrow().is_none() {
            let wait = self.settings.borrow().idle_minutes * 60_000;
            let idle = now.wrapping_sub(last_input).min(now.wrapping_sub(self.idle_floor.get()));
            if wait > 0 && !self.locked.get() && idle >= wait && !screen_in_use() { self.play(); }
            return;
        }

        if !running(&self.player) { return self.stop(); }
        if self.display_off.get() { unsafe { SetThreadExecutionState(ES_DISPLAY_REQUIRED); } } // without ES_CONTINUOUS this turns the screen on, even in away mode
        let playing = now.wrapping_sub(self.started_at.get());
        let mut mouse = POINT::default();
        unsafe { let _ = GetCursorPos(&mut mouse); }
        if playing < 2000 { // ignore the click or key press that started it
            self.mouse_start.set(mouse);
            self.input_seen.set(last_input);
            return;
        }
        if last_input != self.input_seen.replace(last_input) {
            let start = self.mouse_start.get();
            let moved = (mouse.x - start.x).abs().max((mouse.y - start.y).abs());
            if moved == 0 || moved > 10 { return self.stop(); } // 1-10 px is a nudged desk, not a wake-up
        }
        let sleep_after = self.settings.borrow().sleep_after_minutes * 60_000;
        if sleep_after > 0 && playing >= sleep_after {
            self.stop();
            unsafe {
                SetThreadExecutionState(ES_CONTINUOUS); // drop the away mode request, so this sleep is a real one
                let _ = SetSuspendState(false, false, false);
            }
            self.request_power();
        }
    }
}

/// True while a video, call or full-screen game is keeping the display on.
fn screen_in_use() -> bool {
    unsafe {
        let mut state = 0u32;
        let _ = CallNtPowerInformation(SystemExecutionState, None, 0, Some((&raw mut state).cast()), 4);
        state & ES_DISPLAY_REQUIRED.0 != 0 || SHQueryUserNotificationState().is_ok_and(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN)
    }
}

fn last_input() -> u32 {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe { let _ = GetLastInputInfo(&mut info); }
    info.dwTime
}

