//! The full-screen shader: one OpenGL window per monitor.

use crate::{player::Player, store, system};
use std::sync::Arc;
use std::time::Instant;
use windows::core::{s, w, Error, Result, BOOL, HSTRING, PCSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::OpenGL::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::CreateEventW;
use windows::Win32::UI::WindowsAndMessaging::*;

pub struct GlWindow { pub hwnd: HWND, hdc: HDC, context: HGLRC, pub gl: Arc<glow::Context> }

impl GlWindow {
    pub fn new(x: i32, y: i32, width: i32, height: i32, visible: bool) -> Result<GlWindow> {
        unsafe {
            let ex = if visible { WS_EX_TOPMOST | WS_EX_TOOLWINDOW } else { WS_EX_TOOLWINDOW };
            let hwnd = system::window(w!("SleepShaderPlayer"), "Sleep Shader player", ex, WS_POPUP | WS_CLIPCHILDREN, (x, y, width, height), Some(proc))?;
            if visible {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
            }
            let hdc = GetDC(Some(hwnd));
            let format = PIXELFORMATDESCRIPTOR {
                nSize: size_of::<PIXELFORMATDESCRIPTOR>() as u16, nVersion: 1, dwFlags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
                iPixelType: PFD_TYPE_RGBA, cColorBits: 32, ..Default::default()
            };
            SetPixelFormat(hdc, ChoosePixelFormat(hdc, &format), &format)?;
            let context = wglCreateContext(hdc)?;
            wglMakeCurrent(hdc, context)?;
            let library = LoadLibraryW(w!("opengl32.dll"))?;
            let gl = glow::Context::from_loader_function_cstr(|name| {
                let name = PCSTR(name.as_ptr().cast());
                // Old functions live in opengl32.dll itself; for those, wgl answers with a small number instead of an address.
                match wglGetProcAddress(name).map_or(0, |f| f as isize) {
                    -1..=3 => GetProcAddress(library, name).map_or(std::ptr::null(), |f| f as *const _),
                    address => address as *const _,
                }
            });
            if let Some(f) = wglGetProcAddress(s!("wglSwapIntervalEXT")) {
                let _ = std::mem::transmute::<_, unsafe extern "system" fn(i32) -> BOOL>(f)(1); // wait for the monitor between frames
            }
            Ok(GlWindow { hwnd, hdc, context, gl: Arc::new(gl) })
        }
    }
}

impl Drop for GlWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = wglMakeCurrent(self.hdc, HGLRC::default());
            let _ = wglDeleteContext(self.context);
            ReleaseDC(Some(self.hwnd), self.hdc);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_SETCURSOR => { SetCursor(None); LRESULT(1) }
            // The tray process normally ends us first; this keeps the screen from getting stuck if it can't.
            WM_KEYDOWN if wp.0 != 0x1B => LRESULT(0), // only Esc: other programs may send keys
            WM_KEYDOWN | WM_LBUTTONDOWN | WM_CLOSE => { PostMessageW(Some(hwnd), WM_APP, WPARAM(0), LPARAM(0)).ok(); LRESULT(0) }
            WM_CTLCOLORSTATIC => {
                let hdc = HDC(wp.0 as _);
                SetTextColor(hdc, COLORREF(0x888888));
                SetBkColor(hdc, COLORREF(0));
                LRESULT(GetStockObject(BLACK_BRUSH).0 as isize)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

pub fn run() {
    // Tells the catalogue window to stop drawing its preview meanwhile.
    let _playing = unsafe { CreateEventW(None, true, true, system::PLAYING) };
    let shader = store::read(&store::Settings::load().active).unwrap_or_default();

    let mut screens: Vec<RECT> = vec![];
    unsafe extern "system" fn add(_: HMONITOR, _: HDC, rect: *mut RECT, list: LPARAM) -> BOOL {
        (*(list.0 as *mut Vec<RECT>)).push(*rect);
        true.into()
    }
    unsafe { let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut screens as *mut _ as isize)); }

    let shader = Arc::new(shader);
    let threads: Vec<_> = screens.into_iter().map(|r| {
        let shader = shader.clone();
        std::thread::spawn(move || play_on(r, &shader))
    }).collect();
    for t in threads { let _ = t.join(); }
}

fn play_on(r: RECT, shader: &serde_json::Value) -> Result<()> {
    let (width, height) = (r.right - r.left, r.bottom - r.top);
    let window = GlWindow::new(r.left, r.top, width, height, true)?;
    let mut player = Player::new(window.gl.clone(), shader, width, height);
    if let Err(problem) = &player {
        let message = HSTRING::from(format!("This shader could not run.\n\n{problem}"));
        unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), &message, WS_CHILD | WS_VISIBLE, 40, 40, width - 80, height - 80, Some(window.hwnd), None, None, None)?; }
    }
    let started = Instant::now();
    let mut last = started;
    loop {
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                // Ignore the key press or click that started it.
                if msg.message == WM_APP && started.elapsed().as_secs() >= 2 { std::process::exit(0); }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            // Stay above call windows and other popups that open on top.
            let _ = SetWindowPos(window.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        match &mut player {
            Ok(p) => {
                let now = Instant::now();
                p.draw((now - last).as_secs_f64().min(0.25), None);
                last = now;
                unsafe { SwapBuffers(window.hdc).map_err(|_| Error::from_win32())?; }
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    }
}
