//! The catalogue window.

use crate::player::{self, Player, Target, BUFFER_IDS};
use crate::store::{self, Entry, Hotkey, Settings};
use crate::system;
use base64::Engine;
use eframe::egui::*;
use eframe::egui_glow;
use glow::HasContext;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use windows::Win32::System::Threading::{OpenEventW, SYNCHRONIZATION_SYNCHRONIZE};
use windows::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OPENFILENAMEW};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

pub const BG: Color32 = Color32::from_rgb(0x12, 0x14, 0x1c);
const PANEL: Color32 = Color32::from_rgb(0x1b, 0x1e, 0x29);
const LINE: Color32 = Color32::from_rgb(0x32, 0x37, 0x48);
const TEXT: Color32 = Color32::from_rgb(0xe8, 0xea, 0xf2);
pub const DIM: Color32 = Color32::from_rgb(0xa0, 0xa6, 0xba);
const ACCENT: Color32 = Color32::from_rgb(0x96, 0xaa, 0xff);
pub const BAD: Color32 = Color32::from_rgb(0xff, 0x9d, 0x9d);

const PARTS: [&str; 6] = ["Image", "Buffer A", "Buffer B", "Buffer C", "Buffer D", "Common"];
const CHOICES: [&str; 8] = ["Auto", "None", "Buffer A", "Buffer B", "Buffer C", "Buffer D", "Noise", IMAGE_FILE];
const IMAGE_FILE: &str = "Image file...";

pub fn run() {
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default().with_inner_size([1120.0, 780.0]).with_min_inner_size([620.0, 480.0]).with_icon(icon()),
        centered: true,
        ..Default::default()
    };
    let _ = eframe::run_native("Sleep Shader", options, Box::new(|cc| Ok(Box::new(App::new(cc)?))));
}

pub fn icon() -> IconData {
    let icon = image::load_from_memory(include_bytes!("../moon.ico")).unwrap().into_rgba8();
    IconData { width: icon.width(), height: icon.height(), rgba: icon.into_raw() }
}

// --- pasted code ---

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Channel {
    pick: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file_name: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Default)]
struct Part { code: String, channels: [Channel; 4] }

impl Default for Channel { fn default() -> Self { Channel { pick: "Auto".into(), data: None, file_name: None } } }

type Draft = HashMap<String, Part>;

struct Editor { id: Option<String>, name: String, draft: Draft, tab: &'static str }

impl Editor {
    fn new(id: Option<String>, name: String, mut draft: Draft) -> Editor {
        for p in PARTS { draft.entry(p.into()).or_default(); }
        Editor { id, name, draft, tab: "Image" }
    }

    /// Turns the editor contents into the same layout Shadertoy uses, so there is only one format to play and store.
    fn build(&self) -> Value {
        let filled: Vec<&str> = PARTS[1..5].iter().copied().filter(|b| !self.draft[*b].code.trim().is_empty()).collect();
        let buffer_id = |name: &str| PARTS[1..5].iter().position(|b| *b == name).map(|n| BUFFER_IDS[n]);
        let mut media = Map::new();
        let mut passes = vec![];
        for part in PARTS {
            let Part { code, channels } = &self.draft[part];
            if code.trim().is_empty() { continue; }
            let kind = match part { "Image" => "image", "Common" => "common", _ => "buffer" };
            let mut inputs = vec![];
            for (n, c) in channels.iter().enumerate() {
                let pick = match c.pick.as_str() {
                    "Auto" if code.contains(&format!("iChannel{n}")) => filled.get(n).copied().unwrap_or("Noise"),
                    "Auto" => "None",
                    other => other,
                };
                if kind == "common" || pick == "None" { continue; }
                inputs.push(if let Some(id) = buffer_id(pick) {
                    json!({ "channel": n, "type": "buffer", "id": id, "sampler": { "filter": "linear", "wrap": "clamp" } })
                } else {
                    let path = if pick == "Noise" { "noise".into() } else { format!("file-{part}-{n}") };
                    if let Some(data) = &c.data { media.insert(path.clone(), data.clone().into()); }
                    json!({ "channel": n, "type": "texture", "filepath": path, "sampler": { "filter": "mipmap", "wrap": "repeat", "vflip": "true" } })
                });
            }
            passes.push(json!({ "name": part, "type": kind, "code": code, "inputs": inputs, "outputs": [{ "channel": 0, "id": buffer_id(part).unwrap_or(part) }] }));
        }
        let name = if self.name.trim().is_empty() { "Pasted shader" } else { self.name.trim() };
        json!({ "info": { "name": name, "username": "" }, "renderpass": passes, "media": media, "draft": self.draft })
    }
}

// --- the window ---

enum Popup { None, Add { link: String }, Editor(Box<Editor>), Remove { id: String, name: String } }

struct Card { entry: Entry, thumb: Option<TextureHandle> }

struct App {
    gl: Arc<glow::Context>,
    blur: Blur,
    settings: Settings,
    autostart: bool,
    cards: Vec<Card>,
    target: Target,
    preview: Option<TextureId>,
    player: Result<Player, String>,
    last_frame: Instant,
    thumb_due: Option<Instant>,
    popup: Popup,
    status: (String, bool),
    importing: Option<mpsc::Receiver<(String, Result<(), String>)>>,
    /// Some = waiting for the new sleep shortcut; true once every key has been let go.
    capture: Option<bool>,
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Result<App, String> {
        let gl = cc.gl.clone().ok_or("OpenGL is not available on this PC.")?;
        style(&cc.egui_ctx);
        let mut app = App {
            blur: Blur::new(&gl)?, target: Target::new(&gl, 960, 540)?, gl, settings: Settings::load(), autostart: system::autostart(), cards: vec![],
            preview: None, player: Err(String::new()), last_frame: Instant::now(), thumb_due: None, popup: Popup::None,
            status: Default::default(), importing: None, capture: None,
        };
        app.refresh(&cc.egui_ctx);
        app.load_preview();
        Ok(app)
    }

    fn say(&mut self, text: impl Into<String>) { self.status = (text.into(), false); }
    fn fail(&mut self, text: impl ToString) { self.status = (text.to_string(), true); }

    fn refresh(&mut self, ctx: &Context) {
        self.cards = store::list().into_iter().map(|entry| {
            let picture = entry.thumb.as_deref().and_then(player::decode_data_url).and_then(|b| image::load_from_memory(&b).ok()).map(|i| i.into_rgba8());
            let thumb = picture.map(|p| ctx.load_texture(&entry.id, ColorImage::from_rgba_unmultiplied([p.width() as usize, p.height() as usize], &p), TextureOptions::LINEAR));
            Card { entry, thumb }
        }).collect();
    }

    fn save_settings(&mut self) -> bool {
        match self.settings.save() {
            Ok(()) => { system::signal(system::RELOAD); true }
            Err(e) => { self.fail(format!("Settings could not be saved: {e}")); false }
        }
    }

    /// Makes a shader the one that plays.
    fn use_shader(&mut self, ctx: &Context, id: String) {
        self.settings.active = id;
        self.save_settings();
        self.refresh(ctx);
        self.load_preview();
    }

    fn load_preview(&mut self) {
        self.player = store::read(&self.settings.active).map_err(|_| "Press + to add a shader.".to_string()).and_then(|shader| {
            let player = Player::new(self.gl.clone(), &shader, self.target.width, self.target.height).map_err(|e| format!("This shader could not run.\n\n{e}"));
            self.thumb_due = (shader["thumb"].is_null() && player.is_ok()).then(|| Instant::now() + Duration::from_millis(2500));
            player
        });
        self.last_frame = Instant::now();
    }

    fn save_thumb(&mut self, ctx: &Context) {
        let Some(mut picture) = image::RgbaImage::from_raw(self.target.width as u32, self.target.height as u32, self.target.read(&self.gl)) else { return };
        image::imageops::flip_vertical_in_place(&mut picture);
        let small = image::DynamicImage::from(image::imageops::thumbnail(&picture, 320, 180)).into_rgb8();
        let mut jpeg = std::io::Cursor::new(vec![]);
        if small.write_to(&mut jpeg, image::ImageFormat::Jpeg).is_err() { return; }
        let id = self.settings.active.clone();
        let Ok(mut shader) = store::read(&id) else { return };
        shader["thumb"] = data_url("image/jpeg", jpeg.get_ref()).into();
        if store::save(&id, &shader).is_ok() { self.refresh(ctx); }
    }

    fn import(&mut self, ctx: &Context, id: String) {
        if self.importing.is_some() { return; }
        self.say("Getting the shader from Shadertoy...");
        let (send, receive) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).args(["/import", &id]).output());
            let result = match result {
                Ok(out) if out.status.success() => Ok(()),
                Ok(out) if out.stdout.is_empty() => Err("Nothing was added.".to_string()),
                Ok(out) => Err(String::from_utf8_lossy(&out.stdout).into_owned()),
                Err(e) => Err(e.to_string()),
            };
            let _ = send.send((id, result));
            ctx.request_repaint();
        });
        self.importing = Some(receive);
    }

    fn add_link(&mut self, ctx: &Context, link: &str) -> bool {
        let Some(id) = store::id_from_link(link) else {
            self.fail("That isn't a Shadertoy link. It should look like https://www.shadertoy.com/view/tlSXRz");
            return false;
        };
        if store::has(&id) {
            self.use_shader(ctx, id);
            self.say("Already in your catalogue, so it was applied.");
            return true;
        }
        self.import(ctx, id);
        false // the popup closes when the shader arrives
    }

    // --- page ---
    fn page(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        let full = ui.available_width();
        ui.horizontal_top(|ui| {
            let width = ((full - 24.0) * 0.6).floor();
            let (rect, _) = ui.allocate_exact_size(vec2(width, (width * 9.0 / 16.0).floor()), Sense::hover());
            ui.painter().rect_filled(rect, 8.0, Color32::BLACK);
            match (&self.player, self.preview) {
                (Ok(_), Some(texture)) => Image::new((texture, rect.size())).uv(Rect::from_min_max(pos2(0.0, 1.0), pos2(1.0, 0.0))).corner_radius(8.0).paint_at(ui, rect),
                (Err(problem), _) => {
                    let mut inner = ui.new_child(UiBuilder::new().max_rect(rect.shrink(16.0)));
                    ScrollArea::vertical().show(&mut inner, |ui| ui.colored_label(BAD, problem));
                }
                _ => {}
            }
            ui.add_space(16.0);
            ui.vertical(|ui| {
                let now = self.cards.iter().find(|c| c.entry.id == self.settings.active).map(|c| (c.entry.name.clone(), by(&c.entry), c.entry.id.clone()));
                let (name, author, id) = now.unwrap_or(("No shader yet".into(), "Press + to add one.".into(), String::new()));
                ui.label(heading(&name));
                if store::id_from_link(&id).is_some() { // from Shadertoy, so link back to it
                    link(ui, &author, &format!("https://www.shadertoy.com/view/{id}"));
                } else {
                    ui.colored_label(DIM, author);
                }
                if id == store::DEFAULT_ID { link(ui, "Licensed CC BY-NC-SA 4.0", "https://creativecommons.org/licenses/by-nc-sa/4.0/"); }
                ui.add_space(4.0);
                if ui.add(primary("Sleep now")).clicked() { system::signal(system::SLEEP); }
                ui.add_space(8.0);
                if matches!(self.popup, Popup::None) { self.status_line(ui); }
            });
        });
        ui.add_space(24.0);
        ui.label(heading("Catalogue"));
        self.catalogue(ui);
        ui.add_space(24.0);
        ui.label(heading("How it goes to sleep"));
        self.settings_form(ui);
    }

    fn status_line(&self, ui: &mut Ui) {
        ui.colored_label(if self.status.1 { BAD } else { DIM }, &self.status.0);
    }

    fn catalogue(&mut self, ui: &mut Ui) {
        const GAP: f32 = 16.0;
        let full = ui.available_width();
        let columns = ((full + GAP) / (190.0 + GAP)).floor().max(1.0);
        let width = ((full + GAP) / columns - GAP).floor();
        let picture = (width * 9.0 / 16.0).floor();
        let (mut used, mut edit, mut remove, mut add) = (None, None, None, false);
        let count = self.cards.len();
        for row in (0..=count).collect::<Vec<_>>().chunks(columns as usize) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                for &n in row {
                    let Some(Card { entry, thumb }) = self.cards.get(n) else { // the + card, after the last shader
                        let (rect, hit) = ui.allocate_exact_size(vec2(width, picture), Sense::click());
                        hit.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Add a shader"));
                        let color = if hit.hovered() || hit.has_focus() { ACCENT } else { DIM };
                        let r = rect.shrink(1.0);
                        let corners = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
                        ui.painter().extend(Shape::dashed_line(&corners, Stroke::new(1.0, color), 5.0, 4.0));
                        for arm in [vec2(11.0, 0.0), vec2(0.0, 11.0)] { ui.painter().line_segment([rect.center() - arm, rect.center() + arm], Stroke::new(2.5, color)); }
                        add = hit.on_hover_text("Add a shader").clicked();
                        continue;
                    };
                    ui.vertical(|ui| {
                        ui.set_width(width);
                        let active = entry.id == self.settings.active;
                        let (rect, hit) = ui.allocate_exact_size(vec2(width, picture + 56.0), Sense::click());
                        hit.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, active, &entry.name));
                        let p = ui.painter();
                        p.rect_filled(rect, 6.0, PANEL);
                        let top = Rect::from_min_size(rect.min, vec2(width, picture));
                        let round = CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 };
                        p.rect_filled(top, round, Color32::BLACK);
                        if let Some(t) = thumb { Image::new((t.id(), top.size())).corner_radius(round).paint_at(ui, top); }
                        for (line, size, color, y) in [(&entry.name, 14.0, TEXT, 8.0), (&by(entry), 12.0, DIM, 30.0)] {
                            let mut job = text::LayoutJob::simple_singleline(line.clone(), FontId::proportional(size), color);
                            job.wrap = text::TextWrapping::truncate_at_width(width - 24.0);
                            let galley = ui.fonts(|f| f.layout_job(job));
                            p.galley(top.left_bottom() + vec2(12.0, y), galley, color);
                        }
                        let (line, color) = if active { (2.0, ACCENT) } else if hit.hovered() || hit.has_focus() { (1.0, ACCENT) } else { (1.0, LINE) };
                        p.rect_stroke(rect, 6.0, Stroke::new(line, color), StrokeKind::Inside);
                        if hit.clicked() { used = Some(entry.id.clone()); }
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let quiet = |label: &str| Button::new(RichText::new(label).color(DIM)).frame(false);
                            ui.add_space(12.0);
                            if entry.id.starts_with("pasted-") { if ui.add(quiet("Edit")).clicked() { edit = Some(entry.id.clone()); } ui.add_space(8.0); }
                            if entry.id == store::DEFAULT_ID { ui.colored_label(DIM, "Default"); }
                            else if ui.add(quiet("Remove")).clicked() { remove = Some((entry.id.clone(), entry.name.clone())); }
                        });
                    });
                }
            });
            ui.add_space(8.0);
        }
        let ctx = ui.ctx().clone();
        if let Some(id) = used { self.use_shader(&ctx, id); }
        if let Some((id, name)) = remove { self.popup = Popup::Remove { id, name }; }
        if add { self.say(""); self.popup = Popup::Add { link: String::new() }; }
        if let Some(id) = edit {
            match store::read(&id) {
                Ok(s) => {
                    let draft = serde_json::from_value(s["draft"].clone()).unwrap_or_default();
                    self.say("");
                    self.popup = Popup::Editor(Box::new(Editor::new(Some(id), s["info"]["name"].as_str().unwrap_or("").into(), draft)));
                }
                Err(e) => self.fail(e),
            }
        }
    }

    fn settings_form(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 4.0;
        let before = (self.settings.clone(), self.autostart);
        let s = &mut self.settings;
        ui.checkbox(&mut s.sleep_button, "Play the shader when I choose Sleep in Windows (the PC stays on behind it)");
        ui.horizontal(|ui| {
            ui.label("Keyboard shortcut");
            let label = match (self.capture, &s.hotkey) { (Some(_), _) => "Press the keys, or Backspace for none", (_, Some(k)) => &k.label, _ => "Off" };
            if ui.button(label).clicked() { self.capture = Some(false); }
        });
        let minutes = |ui: &mut Ui, before: &str, value: &mut u32, after: &str| ui.horizontal(|ui| {
            ui.label(before);
            ui.add(DragValue::new(value).range(0..=1440)).on_hover_text("Click to type, or drag");
            ui.label(after);
        });
        minutes(ui, "Play after", &mut s.idle_minutes, "minutes without input (0 = never)");
        minutes(ui, "Go into real sleep, with the screen off, after", &mut s.sleep_after_minutes, "minutes of shader (0 = never)");
        ui.checkbox(&mut s.lock, "Lock the PC when it wakes");
        ui.checkbox(&mut self.autostart, "Start with Windows, so all of this keeps working after a restart");
        if ui.button("Put a Sleep icon on my desktop").clicked() {
            match system::create_shortcut(&system::desktop_icon(), &system::exe(), "/sleep") { Ok(()) => self.say("Added \"Sleep (shader)\" to your desktop."), Err(e) => self.fail(e.message()) }
        }
        if self.settings != before.0 && self.save_settings() { self.say("Settings saved."); }
        if self.autostart != before.1 {
            match system::set_autostart(self.autostart.then(system::exe)) { Ok(()) => self.say("Settings saved."), Err(e) => { self.autostart = before.1; self.fail(e.message()); } }
        }
    }

    /// Reads the keyboard directly, because the window library doesn't report the Windows key or every key code.
    fn capture_hotkey(&mut self, ctx: &Context) {
        let Some(ready) = self.capture else { return };
        ctx.request_repaint();
        ctx.input_mut(|i| i.events.retain(|e| !matches!(e, Event::Key { .. } | Event::Text(_)))); // don't also press buttons
        let down = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(key.0 as i32) } < 0;
        let modifier = |k: u16| matches!(k, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5);
        let key = (8..0xFFu16).find(|k| !modifier(*k) && down(VIRTUAL_KEY(*k)));
        if !ctx.input(|i| i.focused) { self.capture = None; return; }
        let Some(key) = key else { self.capture = Some(true); return };
        if !ready { return; }
        self.capture = None;
        let held: Vec<_> = [("Ctrl", 2, down(VK_CONTROL)), ("Alt", 1, down(VK_MENU)), ("Shift", 4, down(VK_SHIFT)), ("Win", 8, down(VK_LWIN) || down(VK_RWIN))].into_iter().filter(|m| m.2).collect();
        let mods: u32 = held.iter().map(|m| m.1).sum();
        if key == VK_ESCAPE.0 && mods == 0 { return; }
        if key == VK_BACK.0 && mods == 0 {
            self.settings.hotkey = None;
        } else {
            if mods & !4 == 0 && !(0x70..=0x87).contains(&key) { return self.fail("Include Ctrl, Alt or the Windows key."); }
            let label = held.iter().map(|m| m.0.to_string()).chain([key_name(key)]).collect::<Vec<_>>().join(" + ");
            let new = Hotkey { label, mods, key: key as u32 };
            if self.settings.hotkey.as_ref().is_some_and(|k| k.mods == mods && k.key == new.key) { return; }
            unsafe { // borrow it for a moment to see whether another program has it
                if RegisterHotKey(None, 1, HOT_KEY_MODIFIERS(mods), new.key).is_err() {
                    return self.fail(format!("{} is already used by another program. Your old shortcut was kept.", new.label));
                }
                let _ = UnregisterHotKey(None, 1);
            }
            self.settings.hotkey = Some(new);
        }
        if self.save_settings() { self.say("Settings saved."); }
    }

    // --- popups ---
    fn popups(&mut self, ctx: &Context) {
        let mut popup = std::mem::replace(&mut self.popup, Popup::None);
        let width = |want: f32| want.min(ctx.screen_rect().width() - 96.0);
        let blur = self.blur;
        let mut next = None; // Some = leave this popup for that one
        match &mut popup {
            Popup::None => return,
            Popup::Add { link } => {
                let shown = blur.popup(ctx, width(470.0), |ui| {
                    ui.label(heading("Add from Shadertoy"));
                    ui.horizontal(|ui| {
                        let field = ui.add(TextEdit::singleline(link).hint_text("https://www.shadertoy.com/view/...").margin(vec2(12.0, 8.0)).desired_width(ui.available_width() - 90.0));
                        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)); // must come before taking the focus back
                        if ui.memory(|m| m.focused().is_none()) { field.request_focus(); }
                        let add = ui.add_enabled(self.importing.is_none(), Button::new("Add").min_size(vec2(56.0, 0.0))).clicked();
                        if (add || enter) && self.importing.is_none() && self.add_link(ctx, link) { next = Some(Popup::None); }
                    });
                    if ui.add_sized([ui.available_width(), 34.0], Button::new("Paste shader code instead")).clicked() {
                        self.say("");
                        next = Some(Popup::Editor(Box::new(Editor::new(None, String::new(), Draft::new()))));
                    }
                    self.status_line(ui);
                });
                if shown.should_close() { next = Some(Popup::None); }
            }
            Popup::Editor(editor) => { // stays open on Esc or a click outside, so pasted code isn't lost
                blur.popup(ctx, width(810.0), |ui| if self.editor(ui, editor) { next = Some(Popup::None); });
            }
            Popup::Remove { id, name } => {
                let shown = blur.popup(ctx, width(380.0), |ui| {
                    ui.label(heading(&format!("Remove \"{name}\"?")));
                    ui.colored_label(DIM, "It will be deleted from your catalogue.");
                    ui.horizontal(|ui| {
                        if ui.add(primary("Remove")).clicked() {
                            match store::delete(id) { Ok(()) => self.say("Removed."), Err(e) => self.fail(e) }
                            if self.settings.active == *id { self.use_shader(ctx, store::DEFAULT_ID.into()); } else { self.refresh(ctx); }
                            next = Some(Popup::None);
                        }
                        if ui.button("Cancel").clicked() { next = Some(Popup::None); }
                    });
                });
                if shown.should_close() { next = Some(Popup::None); }
            }
        }
        self.popup = next.unwrap_or(popup);
    }

    /// Returns true when the editor is done.
    fn editor(&mut self, ui: &mut Ui, editor: &mut Editor) -> bool {
        ui.label(heading("Paste shader code"));
        ui.colored_label(DIM, "Paste each part into its own tab. Most shaders only need Image. Leave the inputs on Auto unless the picture looks wrong, then copy the iChannel choices shown under the code on Shadertoy.");
        ui.add(TextEdit::singleline(&mut editor.name).hint_text("Name").char_limit(80).margin(vec2(12.0, 8.0)).desired_width(f32::INFINITY));
        ui.horizontal_wrapped(|ui| for part in PARTS {
            let label = if editor.draft[part].code.trim().is_empty() { part.to_string() } else { format!("{part} •") };
            let chosen = editor.tab == part;
            let button = Button::new(RichText::new(label).color(if chosen { ACCENT } else { TEXT })).stroke(Stroke::new(1.0, if chosen { ACCENT } else { LINE }));
            if ui.add(button).clicked() { editor.tab = part; }
        });
        let part = editor.draft.get_mut(editor.tab).unwrap();
        let height = (ui.ctx().screen_rect().height() - 420.0).clamp(100.0, 280.0);
        ScrollArea::vertical().id_salt(editor.tab).max_height(height).min_scrolled_height(height).show(ui, |ui| {
            ui.add(TextEdit::multiline(&mut part.code).id_salt(editor.tab).code_editor().margin(vec2(12.0, 8.0)).desired_width(f32::INFINITY).min_size(vec2(0.0, height)));
        });
        if editor.tab != "Common" {
            ui.horizontal_wrapped(|ui| for (n, channel) in part.channels.iter_mut().enumerate() {
                ui.label(format!("iChannel{n}"));
                let mut pick = channel.pick.clone();
                let shown = channel.file_name.clone().unwrap_or_else(|| pick.clone());
                ComboBox::from_id_salt((editor.tab, n)).width(100.0).truncate().selected_text(shown).show_ui(ui, |ui| {
                    for choice in CHOICES { if ui.selectable_label(pick == choice, choice).clicked() { pick = choice.into(); if choice == IMAGE_FILE { channel.pick.clear(); } } }
                });
                if pick == channel.pick { continue; }
                if pick != IMAGE_FILE {
                    *channel = Channel { pick, ..Default::default() };
                } else if let Some((name, data)) = choose_picture() {
                    *channel = Channel { pick, data: Some(data), file_name: Some(name) };
                } else if channel.data.is_some() {
                    channel.pick = pick; // cancelled: keep the picture that was there
                } else {
                    *channel = Channel::default();
                }
            });
        }
        ScrollArea::vertical().id_salt("problem").max_height(90.0).show(ui, |ui| self.status_line(ui));
        ui.horizontal(|ui| {
            if ui.add(primary("Save and apply")).clicked() {
                let shader = editor.build();
                // Refuse code that doesn't compile.
                let saved = Player::new(self.gl.clone(), &shader, 64, 36).map(drop).and_then(|()| {
                    let id = editor.id.clone().unwrap_or_else(|| format!("pasted-{}", std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_millis()));
                    store::save(&id, &shader).map_err(|e| e.to_string()).map(|()| id)
                });
                match saved {
                    Ok(id) => { self.say("Saved and applied."); self.use_shader(ui.ctx(), id); return true; }
                    Err(e) => self.fail(e),
                }
            }
            ui.button("Cancel").clicked()
        }).inner
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        if self.preview.is_none() { self.preview = Some(frame.register_native_glow_texture(self.target.texture)); }

        if let Some((id, result)) = self.importing.as_ref().and_then(|r| r.try_recv().ok()) {
            self.importing = None;
            match result {
                Ok(()) => {
                    self.use_shader(ctx, id);
                    self.say("Added to your catalogue and applied.");
                    if matches!(self.popup, Popup::Add { .. }) { self.popup = Popup::None; }
                }
                Err(e) => self.fail(e),
            }
        }

        // The preview stops while the full-screen shader runs, so the graphics card only draws one.
        let playing = unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, system::PLAYING) }.map(|h| unsafe { windows::Win32::Foundation::CloseHandle(h) }).is_ok();
        let hidden = playing || ctx.input(|i| i.viewport().minimized == Some(true));
        let dt = self.last_frame.elapsed().as_secs_f64().min(0.25);
        self.last_frame = Instant::now();
        if hidden {
            ctx.request_repaint_after(Duration::from_millis(500));
        } else if let Ok(p) = &mut self.player {
            p.draw(dt, Some(self.target.fbo));
            ctx.request_repaint();
            if self.thumb_due.is_some_and(|t| Instant::now() >= t) { self.thumb_due = None; self.save_thumb(ctx); }
        }

        self.capture_hotkey(ctx);
        CentralPanel::default().frame(Frame::new().fill(BG)).show(ctx, |ui| {
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| Frame::new().inner_margin(24.0).show(ui, |ui| self.page(ui)));
        });
        self.popups(ctx);
    }

    fn on_exit(&mut self, _: Option<&glow::Context>) { self.player = Err(String::new()); } // free it while OpenGL is still there
}

// --- helpers ---

fn by(e: &Entry) -> String { if e.author.is_empty() { "Pasted code".into() } else { format!("by {}", e.author) } }
fn link(ui: &mut Ui, text: &str, url: &str) {
    if ui.link(RichText::new(text).color(DIM).underline()).on_hover_text(url).clicked() { system::open_url(url); }
}
pub fn heading(text: &str) -> RichText { RichText::new(text).size(18.0).strong() }
pub fn primary(text: &str) -> Button<'static> { Button::new(RichText::new(text).color(Color32::from_rgb(0x10, 0x13, 0x1f)).strong()).fill(ACCENT) }
fn data_url(mime: &str, data: &[u8]) -> String { format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(data)) }

fn key_name(key: u16) -> String {
    if (0x30..=0x5A).contains(&key) { return (key as u8 as char).to_string(); }
    let mut name = [0u16; 32];
    let n = unsafe {
        let scan = MapVirtualKeyW(key as u32, MAPVK_VK_TO_VSC_EX);
        let extended = if scan & 0xE000 != 0 { 1 << 24 } else { 0 };
        GetKeyNameTextW(((scan & 0xFF) << 16 | extended) as i32, &mut name)
    };
    if n > 0 { String::from_utf16_lossy(&name[..n as usize]) } else { format!("Key {key}") }
}

/// Asks for a picture file. Returns its name and contents, or None if cancelled or not a picture.
fn choose_picture() -> Option<(String, String)> {
    let mut path = [0u16; 1024];
    let filter = system::wide("Pictures\0*.png;*.jpg;*.jpeg\0");
    let mut ask = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32, lpstrFilter: windows::core::PCWSTR(filter.as_ptr()),
        lpstrFile: windows::core::PWSTR(path.as_mut_ptr()), nMaxFile: path.len() as u32, Flags: OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR, ..Default::default()
    };
    unsafe { GetOpenFileNameW(&mut ask).ok().ok()?; }
    let path = std::path::PathBuf::from(String::from_utf16_lossy(&path[..path.iter().position(|c| *c == 0)?]));
    let data = std::fs::read(&path).ok()?;
    image::guess_format(&data).ok()?;
    Some((path.file_name()?.to_string_lossy().into_owned(), data_url("application/octet-stream", &data)))
}

pub fn style(ctx: &Context) {
    // Use the fonts Windows already has; the built-in ones stay as a fallback.
    let mut fonts = FontDefinitions::default();
    for (file, family) in [("segoeui.ttf", FontFamily::Proportional), ("consola.ttf", FontFamily::Monospace)] {
        if let Ok(data) = std::fs::read(format!(r"C:\Windows\Fonts\{file}")) {
            fonts.font_data.insert(file.into(), Arc::new(FontData::from_owned(data)));
            fonts.families.entry(family).or_default().insert(0, file.into());
        }
    }
    ctx.set_fonts(fonts);
    ctx.set_theme(Theme::Dark);
    ctx.style_mut(|s| {
        use FontFamily::*;
        s.text_styles = [(TextStyle::Body, FontId::new(14.0, Proportional)), (TextStyle::Button, FontId::new(14.0, Proportional)), (TextStyle::Heading, FontId::new(18.0, Proportional)),
            (TextStyle::Small, FontId::new(12.0, Proportional)), (TextStyle::Monospace, FontId::new(13.0, Monospace))].into();
        s.spacing.button_padding = vec2(12.0, 7.0);
        s.spacing.icon_width = 18.0;
        s.spacing.interact_size.y = 34.0; // rows as tall as a button, so labels line up with them
        s.interaction.selectable_labels = false;
        let v = &mut s.visuals;
        v.panel_fill = BG;
        v.window_fill = BG;
        v.extreme_bg_color = PANEL;
        v.selection.bg_fill = Color32::from_rgb(0x3a, 0x46, 0x80);
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        for (w, line) in [(&mut v.widgets.noninteractive, LINE), (&mut v.widgets.inactive, LINE), (&mut v.widgets.hovered, ACCENT), (&mut v.widgets.active, ACCENT), (&mut v.widgets.open, ACCENT)] {
            w.bg_fill = PANEL;
            w.weak_bg_fill = PANEL;
            w.bg_stroke = Stroke::new(1.0, line);
            w.fg_stroke = Stroke::new(1.5, TEXT);
            w.corner_radius = 6.0.into();
            w.expansion = 0.0;
        }
    });
}

/// Blurs and darkens everything drawn so far, for behind a popup.
#[derive(Clone, Copy)]
struct Blur { program: glow::Program, vao: glow::VertexArray, copy: glow::Texture }

impl Blur {
    fn new(gl: &glow::Context) -> Result<Blur, String> {
        // Softens an already shrunken copy of the window, so a wide blur needs few samples.
        const SOFTEN: &str = "#version 300 es
precision highp float;
uniform sampler2D screen; uniform vec2 size; out vec4 color;
void main() {
  vec3 sum = vec3(0); float total = 0.0;
  for (int x = -4; x <= 4; x++) for (int y = -4; y <= 4; y++) {
    vec2 d = vec2(x, y); float w = exp(-dot(d, d) / 8.0);
    sum += textureLod(screen, (gl_FragCoord.xy + d * 5.0) / size, 2.5).rgb * w; total += w;
  }
  color = vec4(mix(sum / total, vec3(8, 9, 14) / 255.0, 0.55), 1);
}";
        let program = player::build_program(gl, SOFTEN, "Blur")?;
        unsafe { Ok(Blur { program, vao: gl.create_vertex_array()?, copy: gl.create_texture()? }) }
    }

    fn popup<R>(&self, ctx: &Context, width: f32, contents: impl FnOnce(&mut Ui) -> R) -> ModalResponse<R> {
        let Blur { program, vao, copy } = *self;
        let paint = egui_glow::CallbackFn::new(move |info, painter| unsafe {
            let gl = painter.gl();
            let [w, h] = info.screen_size_px.map(|v| v as i32);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(copy));
            gl.copy_tex_image_2d(glow::TEXTURE_2D, 0, glow::RGB8, 0, 0, w, h, 0);
            gl.generate_mipmap(glow::TEXTURE_2D);
            for (key, value) in [(glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_LINEAR), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, key, value as i32);
            }
            gl.disable(glow::BLEND);
            gl.use_program(Some(program));
            gl.uniform_1_i32(gl.get_uniform_location(program, "screen").as_ref(), 0);
            gl.uniform_2_f32(gl.get_uniform_location(program, "size").as_ref(), w as f32, h as f32);
            gl.bind_vertex_array(Some(vao));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
        });
        let screen = ctx.screen_rect();
        ctx.layer_painter(LayerId::new(Order::Middle, Id::new("blur"))).add(PaintCallback { rect: screen, callback: Arc::new(paint) });
        let frame = Frame::new().fill(BG).stroke(Stroke::new(1.0, LINE)).corner_radius(12.0).inner_margin(24.0);
        Modal::new(Id::new("popup")).backdrop_color(Color32::TRANSPARENT).frame(frame).show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(8.0, 16.0);
            contents(ui)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasted_code_is_wired_up() {
        let mut e = Editor::new(None, " ".into(), Draft::new());
        let mut put = |part: &str, code: &str| e.draft.get_mut(part).unwrap().code = code.into();
        put("Image", "iChannel0 iChannel1 iChannel2");
        put("Buffer C", "iChannel0");
        put("Buffer A", "x");
        put("Common", "iChannel3");
        e.draft.get_mut("Buffer A").unwrap().channels[1] = Channel { pick: IMAGE_FILE.into(), data: Some("data".into()), file_name: Some("a.png".into()) };
        let s = e.build();
        assert_eq!(s["info"]["name"], "Pasted shader");
        let ids = |p: usize| s["renderpass"][p]["inputs"].as_array().unwrap().iter().map(|i| i["id"].as_str().or(i["filepath"].as_str()).unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(ids(0), [BUFFER_IDS[0], BUFFER_IDS[2], "noise"]); // Auto: iChannelN is the Nth filled buffer, then noise
        assert_eq!(ids(1), ["file-Buffer A-1"]);
        assert_eq!(ids(2), [BUFFER_IDS[0]]);
        assert!(ids(3).is_empty());
        assert_eq!(s["media"]["file-Buffer A-1"], "data");
        // A saved draft can be opened again.
        let again: Draft = serde_json::from_value(s["draft"].clone()).unwrap();
        assert_eq!(again["Buffer A"].channels[1].file_name.as_deref(), Some("a.png"));
    }
}
