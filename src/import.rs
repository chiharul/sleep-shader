//! Gets a shader by opening its real Shadertoy page and reading the answers that page receives.
//! If Shadertoy wants a human check or a sign-in, the person does it in this window and the page carries on.

use crate::{player::cube_faces, store, system};
use base64::Engine;
use serde_json::{Map, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    take_pwstr, CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    WebResourceResponseReceivedEventHandler, WebResourceResponseViewGetContentCompletedHandler,
};
use windows::core::{w, Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::{CoInitializeEx, IStream, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::WindowsAndMessaging::*;

const SITE: &str = "https://www.shadertoy.com";

struct Importer {
    id: String,
    window: HWND,
    controller: ICoreWebView2Controller,
    browser: ICoreWebView2,
    shader: RefCell<Option<Value>>,
    /// Pictures the page has loaded so far, by path.
    media: RefCell<HashMap<String, Vec<u8>>>,
    asked_to_sign_in: Cell<bool>,
    /// When to stop waiting for the page and fetch the next missing picture ourselves.
    patience: Cell<Option<Instant>>,
    fetching: RefCell<Option<String>>,
    result: RefCell<Option<Result<(), String>>>,
}

thread_local! { static STATE: RefCell<Option<Rc<Importer>>> = const { RefCell::new(None) }; }

/// An empty error means the person closed the window.
pub fn run(id: &str) -> Result<(), String> {
    if store::id_from_link(id).as_deref() != Some(id) { return Err("That isn't a Shadertoy id.".into()); }
    let importer = open(id).map_err(|e| match e { webview2_com::Error::TaskCanceled => String::new(), e => format!("The Shadertoy window could not open. It needs Microsoft Edge WebView2, which normally comes with Windows. ({e})") })?;
    STATE.set(Some(importer.clone()));
    importer.resize();
    unsafe {
        SetTimer(Some(importer.window), 1, 200, None);
        let _ = importer.browser.Navigate(&HSTRING::from(format!("{SITE}/view/{id}")));
        let mut msg = MSG::default();
        while importer.result.borrow().is_none() && GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = importer.controller.Close(); // lets the browser finish saving the sign-in
    }
    importer.result.take().unwrap_or(Err(String::new()))
}

fn open(id: &str) -> webview2_com::Result<Rc<Importer>> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let (w, h) = (920.min(sw), 660.min(sh));
        let title = "Getting shader... if Shadertoy asks, tick the \"Verify you are human\" box";
        let window = system::window(w!("SleepShaderImport"), title, WINDOW_EX_STYLE(0), WS_OVERLAPPEDWINDOW | WS_VISIBLE, ((sw - w) / 2, (sh - h) / 2, w, h), Some(proc))?;
        let _ = SetForegroundWindow(window);

        let made = Rc::new(RefCell::new(None));
        let folder = HSTRING::from(store::data_dir().join("browser").as_os_str());
        let out = made.clone();
        CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
            Box::new(move |done| CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &folder, None, &done).map_err(Into::into)),
            Box::new(move |status, environment| { status?; *out.borrow_mut() = environment; Ok(()) }),
        )?;
        let environment = made.take().ok_or(webview2_com::Error::TaskCanceled)?;

        let made = Rc::new(RefCell::new(None));
        let out = made.clone();
        CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
            Box::new(move |done| environment.CreateCoreWebView2Controller(window, &done).map_err(Into::into)),
            Box::new(move |status, controller| { status?; *out.borrow_mut() = controller; Ok(()) }),
        )?;
        let controller: ICoreWebView2Controller = made.take().ok_or(webview2_com::Error::TaskCanceled)?;
        let browser = controller.CoreWebView2()?;

        let importer = Rc::new(Importer {
            id: id.into(), window, controller, browser, shader: RefCell::default(), media: RefCell::default(), asked_to_sign_in: Cell::default(),
            patience: Cell::default(), fetching: RefCell::default(), result: RefCell::default(),
        });
        let me = importer.clone();
        let mut token = 0;
        importer.browser.cast::<ICoreWebView2_2>()?.add_WebResourceResponseReceived(
            &WebResourceResponseReceivedEventHandler::create(Box::new(move |_, args| { if let Some(args) = args { me.clone().response(&args)?; } Ok(()) })), &mut token)?;
        Ok(importer)
    }
}

extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let state = STATE.with_borrow(|s| s.clone());
    match (msg, state) {
        (WM_SIZE, Some(i)) => i.resize(),
        (WM_TIMER, Some(i)) => i.check(),
        (WM_DESTROY, _) => unsafe { PostQuitMessage(0) },
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

impl Importer {
    fn resize(&self) {
        let mut r = RECT::default();
        unsafe { let _ = GetClientRect(self.window, &mut r); let _ = self.controller.SetBounds(r); }
    }

    fn finish(&self, result: Result<(), String>) { self.result.replace(Some(result)); }

    /// Called for every answer the page gets; keeps the shader itself and the pictures.
    fn response(self: Rc<Self>, args: &ICoreWebView2WebResourceResponseReceivedEventArgs) -> windows::core::Result<()> {
        unsafe {
            let mut uri = PWSTR::null();
            args.Request()?.Uri(&mut uri)?;
            let uri = take_pwstr(uri);
            let Some(path) = uri.strip_prefix(SITE).map(|p| p.split('?').next().unwrap_or(p).to_string()) else { return Ok(()) };
            let is_shader = path == "/shadertoy";
            if !is_shader && !path.starts_with("/media/a/") { return Ok(()); }
            let response = args.Response()?;
            let mut status = 0;
            response.StatusCode(&mut status)?;
            if status != 200 { return Ok(()); }
            response.GetContent(&WebResourceResponseViewGetContentCompletedHandler::create(Box::new(move |status, content| {
                let (Ok(()), Some(content)) = (status, content) else { return Ok(()) };
                let data = read_all(&content);
                if is_shader { self.got_shader(&data); } else { self.media.borrow_mut().insert(path, data); }
                Ok(())
            })))
        }
    }

    fn got_shader(&self, data: &[u8]) {
        let Ok(Value::Array(mut list)) = serde_json::from_slice(data) else { return }; // some other question the page asked
        let Some(shader) = list.iter_mut().find(|s| s["info"]["id"] == self.id.as_str()).map(Value::take) else { return };
        if shader["renderpass"].as_array().is_some_and(|p| !p.is_empty()) {
            self.shader.replace(Some(shader));
            self.patience.set(Some(Instant::now() + Duration::from_secs(5)));
        } else if !self.asked_to_sign_in.replace(true) {
            // Guests get only a picture of most shaders. After signing in, the page reloads and asks again.
            unsafe {
                let _ = SetWindowTextW(self.window, w!("Shadertoy only shows this shader's code to members. Sign in here (once) and it will be added"));
                let _ = self.browser.Navigate(&HSTRING::from(format!("{SITE}/view/{}?signin=1", self.id)));
            }
        }
    }

    /// Finishes once every picture the shader uses is here too, so it plays offline.
    fn check(&self) {
        let Some(shader) = &mut *self.shader.borrow_mut() else { return };
        let mut needed = vec![];
        for input in shader["renderpass"].as_array().unwrap().iter().flat_map(|p| p["inputs"].as_array().cloned().unwrap_or_default()) {
            let path = input["filepath"].as_str().unwrap_or("");
            if !path.starts_with("/media/a/") { continue; }
            match input["type"].as_str() {
                Some("texture" | "volume") => needed.push(path.to_string()),
                Some("cubemap") => needed.extend(cube_faces(path)),
                _ => {}
            }
        }
        let media = self.media.borrow();
        let Some(missing) = needed.iter().find(|p| !media.contains_key(*p)) else {
            let encode = |p: String| { let data = base64::engine::general_purpose::STANDARD.encode(&media[&p]); (p, format!("data:application/octet-stream;base64,{data}").into()) };
            shader["media"] = needed.into_iter().map(encode).collect::<Map<_, _>>().into();
            return self.finish(store::save(&self.id, shader).map_err(|e| format!("The shader could not be saved: {e}")));
        };
        if self.patience.get().is_some_and(|t| Instant::now() < t) { return; }
        if self.fetching.borrow().as_ref() == Some(missing) { return self.finish(Err("A picture this shader needs could not be downloaded.".into())); }
        self.fetching.replace(Some(missing.clone()));
        self.patience.set(Some(Instant::now() + Duration::from_secs(8)));
        unsafe { let _ = self.browser.Navigate(&HSTRING::from(format!("{SITE}{missing}"))); }
    }
}

fn read_all(stream: &IStream) -> Vec<u8> {
    let (mut data, mut chunk) = (vec![], vec![0u8; 65536]);
    loop {
        let mut n = 0;
        let ok = unsafe { stream.Read(chunk.as_mut_ptr().cast(), chunk.len() as u32, Some(&mut n)) }.is_ok();
        data.extend_from_slice(&chunk[..n as usize]);
        if !ok || n == 0 { return data; }
    }
}
