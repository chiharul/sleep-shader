//! Saved shaders and settings.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use std::{fs, io};

pub const DEFAULT_ID: &str = "tlSXRz";

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct Hotkey { pub label: String, pub mods: u32, pub key: u32 }

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub active: String,
    pub sleep_button: bool,
    pub idle_minutes: u32,
    pub sleep_after_minutes: u32,
    pub lock: bool,
    pub hotkey: Option<Hotkey>,
}

impl Default for Settings {
    fn default() -> Self {
        let hotkey = Hotkey { label: "Ctrl + Alt + S".into(), mods: 3, key: 'S' as u32 };
        Settings { active: DEFAULT_ID.into(), sleep_button: true, idle_minutes: 0, sleep_after_minutes: 0, lock: false, hotkey: Some(hotkey) }
    }
}

pub struct Entry { pub id: String, pub name: String, pub author: String, pub thumb: Option<String> }

/// A "data" folder next to the exe if there is one, otherwise the usual per-user place.
pub fn data_dir() -> PathBuf {
    let beside = std::env::current_exe().unwrap().with_file_name("data");
    if beside.is_dir() { beside } else { local_app_data().join("SleepShader") }
}

pub fn local_app_data() -> PathBuf { std::env::var_os("LOCALAPPDATA").expect("Windows always sets LOCALAPPDATA").into() }

/// Puts the built-in default shader in the catalogue if it isn't there ("Colder Amoebas" by Mipmap, CC BY-NC-SA 4.0, see NOTICE.md).
pub fn ensure_default() {
    if !has(DEFAULT_ID) { let _ = write(path_of(DEFAULT_ID).unwrap(), include_str!("default_shader.json").into()); }
}

fn path_of(id: &str) -> io::Result<PathBuf> {
    // Ids become file names, so allow nothing that could point outside the folder.
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') { return Err(io::Error::other("Bad shader id")); }
    Ok(data_dir().join("shaders").join(format!("{id}.json")))
}

fn write(path: PathBuf, text: String) -> io::Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    let temp = path.with_extension("tmp");
    fs::write(&temp, text)?;
    fs::rename(temp, path) // a crash mid-write must not damage the saved copy
}

impl Settings {
    /// A missing or damaged file gives the defaults.
    pub fn load() -> Settings {
        fs::read(data_dir().join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    pub fn save(&self) -> io::Result<()> { write(data_dir().join("settings.json"), serde_json::to_string(self)?) }
}

pub fn has(id: &str) -> bool { path_of(id).is_ok_and(|p| p.exists()) }
pub fn read(id: &str) -> io::Result<Value> { Ok(serde_json::from_slice(&fs::read(path_of(id)?)?)?) }
pub fn save(id: &str, shader: &Value) -> io::Result<()> { write(path_of(id)?, shader.to_string()) }
pub fn delete(id: &str) -> io::Result<()> { fs::remove_file(path_of(id)?) }

/// Damaged files are skipped, so the rest stay usable.
pub fn list() -> Vec<Entry> {
    // shortcut: reads every shader file to list them, add an index file if the catalogue reaches hundreds
    let Ok(files) = fs::read_dir(data_dir().join("shaders")) else { return vec![] };
    let mut list: Vec<Entry> = files.flatten().filter(|f| f.path().extension().is_some_and(|e| e == "json")).filter_map(|f| {
        let id = f.path().file_stem()?.to_str()?.to_string();
        let s = read(&id).ok()?;
        let text = |v: &Value| v.as_str().unwrap_or("").to_string();
        Some(Entry { name: text(&s["info"]["name"]), author: text(&s["info"]["username"]), thumb: s["thumb"].as_str().map(Into::into), id })
    }).collect();
    list.sort_by(|a, b| a.id.cmp(&b.id));
    list
}

/// The shader id in a Shadertoy link, or the id on its own.
pub fn id_from_link(link: &str) -> Option<String> {
    let link = link.trim();
    let rest = ["shadertoy.com/view/", "shadertoy.com/embed/"].iter().find_map(|p| Some(link.split_once(p)?.1)).unwrap_or(link);
    let id: String = rest.chars().take_while(char::is_ascii_alphanumeric).collect();
    let whole = rest.len() == id.len() || (rest.len() < link.len() && rest[id.len()..].starts_with(['?', '/', '#', ' ']));
    (id.len() == 6 && whole).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links() {
        for good in ["https://www.shadertoy.com/view/tlSXRz", " shadertoy.com/view/tlSXRz?x=1 ", "https://www.shadertoy.com/embed/tlSXRz?gui=true", "tlSXRz"] {
            assert_eq!(id_from_link(good).as_deref(), Some("tlSXRz"), "{good}");
        }
        for bad in ["", "nope", "https://example.com/tlSXRz", "https://www.shadertoy.com/view/tlSXRz9", "../../a", "https://www.shadertoy.com/"] {
            assert_eq!(id_from_link(bad), None, "{bad}");
        }
    }

    #[test]
    fn default_shader_is_built_in() {
        let s: Value = serde_json::from_str(include_str!("default_shader.json")).unwrap();
        assert!(s["info"]["id"] == DEFAULT_ID && s["renderpass"][0]["code"].is_string());
    }

    #[test]
    fn ids_stay_in_the_folder() {
        for bad in ["", "..", "../x", "a/b", "a\\b", "c:x"] { assert!(path_of(bad).is_err(), "{bad}"); }
    }

    #[test]
    fn settings_from_the_old_version() {
        let s: Settings = serde_json::from_str(r#"{"active":"abc123","sleepButton":false,"idleMinutes":5,"hotkey":null}"#).unwrap();
        assert!(s.active == "abc123" && !s.sleep_button && s.idle_minutes == 5 && s.hotkey.is_none() && !s.lock);
        assert!(serde_json::from_str::<Settings>("{}").unwrap() == Settings::default());
    }
}
