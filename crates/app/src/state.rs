//! Persisted editor state: `%APPDATA%\crewcam\state.json`.

use crate::theme::ThemeMode;
use crewcam_layout::{
    SlotLayout,
    order::{SortMode, Source},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::PathBuf,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub sources: Vec<Source>,
    pub sort: SortMode,
    /// Arrangement and look of the slots.
    pub layout: SlotLayout,
    pub theme: ThemeMode,
    pub next_seq: u64,
    /// Receive video for live sources through the SOOP Grid agent.
    pub receive: bool,
    /// Crop each slot around the broadcaster's face.
    pub face_follow: bool,
    pub face_size: FaceSize,
    /// Sharpening of the output video.
    pub sharpen: Sharpen,
    /// What closing the window does.
    pub on_close: OnClose,
    /// Publish the composited canvas as a Spout2 sender for OBS.
    pub spout: bool,
    /// Priority region per source: x, y, w, h normalized to its video frame.
    pub regions: HashMap<String, [f32; 4]>,
    /// Sources whose region is shown as is, without looking for faces.
    pub fixed: HashSet<String>,
    /// Kind of faces to look for per source; [`Faces::default`] when missing.
    pub faces: HashMap<String, Faces>,
    /// Don't show the how-to when starting.
    pub skip_guide: bool,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            sources: Vec::new(),
            sort: SortMode::Manual,
            layout: SlotLayout::default(),
            theme: ThemeMode::System,
            next_seq: 0,
            receive: true,
            face_follow: true,
            face_size: FaceSize::Medium,
            sharpen: Sharpen::default(),
            on_close: OnClose::default(),
            spout: true,
            regions: HashMap::new(),
            fixed: HashSet::new(),
            faces: HashMap::new(),
            skip_guide: false,
        }
    }
}

/// Kind of faces looked for in one source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Faces {
    Human,
    /// VTuber avatars and other anime-style faces.
    Anime,
    /// The default: collabs often mix webcams and avatars.
    #[default]
    Both,
}

impl Faces {
    pub const ALL: [Faces; 3] = [Faces::Human, Faces::Anime, Faces::Both];

    pub fn kind(self) -> crewcam_face::FaceKind {
        match self {
            Faces::Human => crewcam_face::FaceKind::Human,
            Faces::Anime => crewcam_face::FaceKind::Anime,
            Faces::Both => crewcam_face::FaceKind::Both,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Faces::Human => "사람",
            Faces::Anime => "버추얼",
            Faces::Both => "둘 다",
        }
    }
}

/// How big the face is in a face-following crop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FaceSize {
    /// More shoulders and background.
    Small,
    #[default]
    Medium,
    /// Close-up.
    Large,
}

impl FaceSize {
    pub const ALL: [FaceSize; 3] = [FaceSize::Small, FaceSize::Medium, FaceSize::Large];

    /// Face box height as a fraction of the crop height.
    pub fn face_height(self) -> f32 {
        match self {
            FaceSize::Small => 0.24,
            FaceSize::Medium => 0.34,
            FaceSize::Large => 0.46,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            FaceSize::Small => "작게",
            FaceSize::Medium => "보통",
            FaceSize::Large => "크게",
        }
    }
}

/// Sharpening of the output, mostly for webcams enlarged to fill a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sharpen {
    Off,
    Low,
    #[default]
    High,
}

impl Sharpen {
    pub const ALL: [Sharpen; 3] = [Sharpen::Off, Sharpen::Low, Sharpen::High];

    /// Strength handed to the compositor, 0 (off) to 1.
    pub fn amount(self) -> f32 {
        match self {
            Sharpen::Off => 0.0,
            Sharpen::Low => 0.3,
            Sharpen::High => 1.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Sharpen::Off => "끄기",
            Sharpen::Low => "약하게",
            Sharpen::High => "강하게",
        }
    }
}

/// What closing the window does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnClose {
    /// Ask each time: to the tray or quit.
    #[default]
    Ask,
    /// Hide the window; crewcam keeps sending from the tray.
    Tray,
    Quit,
}

impl OnClose {
    pub const ALL: [OnClose; 3] = [OnClose::Ask, OnClose::Tray, OnClose::Quit];

    pub fn label(self) -> &'static str {
        match self {
            OnClose::Ask => "묻기",
            OnClose::Tray => "트레이로",
            OnClose::Quit => "종료",
        }
    }
}

/// Names the running copy that owns the settings file, so a second start
/// on the same file shows that one instead (test copies on other files
/// run side by side).
pub fn instance_key() -> String {
    let path = path().map(|p| p.to_string_lossy().to_lowercase());
    fnv1a(path.as_deref().unwrap_or("default").as_bytes())
}

fn fnv1a(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// `CREWCAM_STATE` overrides the location (handy for testing with throwaway state).
fn path() -> Option<PathBuf> {
    if let Some(custom) = std::env::var_os("CREWCAM_STATE") {
        return Some(PathBuf::from(custom));
    }
    let base = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(base).join("crewcam").join("state.json"))
}

/// Loads saved state, falling back to defaults if missing or unreadable.
pub fn load() -> Saved {
    let Some(path) = path() else {
        return Saved::default();
    };
    let Ok(text) = fs::read_to_string(&path) else {
        return Saved::default();
    };
    match parse(&text) {
        Ok(saved) => saved,
        Err(e) => {
            eprintln!("crewcam: ignoring unreadable {}: {e}", path.display());
            Saved::default()
        }
    }
}

/// Reads saved state, carrying over the slot layout from the older format
/// that kept several presets (landscape ones only: the canvas no longer turns).
fn parse(text: &str) -> serde_json::Result<Saved> {
    // Editors on Windows like to save with a byte-order mark.
    let mut v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
    if let Some(obj) = v.as_object_mut()
        && !obj.contains_key("layout")
        && let Some(Value::Array(presets)) = obj.remove("presets")
    {
        let active = obj.remove("active_preset");
        let preset = presets
            .iter()
            .find(|p| Some(&p["id"]) == active.as_ref())
            .filter(|p| p["orientation"] != "portrait")
            .or_else(|| presets.iter().find(|p| p["orientation"] == "landscape"));
        if let Some(p) = preset {
            obj.insert("layout".into(), p.clone());
        }
    }
    serde_json::from_value(v)
}

/// Writes state atomically (temp file + rename).
pub fn save(saved: &Saved) -> io::Result<()> {
    let path =
        path().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "APPDATA is not set"))?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(saved)?)?;
    fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crewcam_layout::{Aspect, LayoutKind, SlotShape};

    #[test]
    fn instance_keys_are_stable_and_tell_files_apart() {
        assert_eq!(fnv1a(b"a"), fnv1a(b"a"));
        assert_ne!(fnv1a(b"c:\\x\\state.json"), fnv1a(b"c:\\y\\state.json"));
        assert_eq!(fnv1a(b"").len(), 16);
    }

    #[test]
    fn keeps_the_active_landscape_preset_from_older_state() {
        let old = r#"{"presets":[
            {"id":"bottom-bar","name":"하단 바","orientation":"landscape","kind":"bottom",
             "slot_size":260.0,"gap":12.0,"margin":24.0,"aspect":{"w":1,"h":1}},
            {"id":"talk-grid","name":"토크 그리드","orientation":"landscape","kind":"grid",
             "slot_size":240.0,"gap":16.0,"margin":40.0,"aspect":{"w":4,"h":3}}],
            "active_preset":"talk-grid","opacity":0.8,"face_follow":false}"#;
        let s = parse(old).unwrap();
        assert_eq!(s.layout.kind, LayoutKind::Grid);
        assert_eq!(s.layout.aspect, Aspect::FOUR_THREE);
        assert_eq!(s.layout.shape, SlotShape::Rect);
        assert!(s.layout.names);
        assert!(!s.face_follow);
    }

    #[test]
    fn a_portrait_preset_falls_back_to_a_landscape_one() {
        let old = r#"{"presets":[
            {"id":"right-stack","orientation":"landscape","kind":"right",
             "slot_size":240.0,"gap":10.0,"margin":24.0,"aspect":{"w":4,"h":3}},
            {"id":"portrait-grid","orientation":"portrait","kind":"grid",
             "slot_size":300.0,"gap":12.0,"margin":32.0,"aspect":{"w":3,"h":4}}],
            "active_preset":"portrait-grid"}"#;
        assert_eq!(parse(old).unwrap().layout.kind, LayoutKind::Right);
    }

    #[test]
    fn saved_state_round_trips() {
        let mut s = Saved::default();
        s.layout.shape = SlotShape::Circle;
        s.layout.names = false;
        let back = parse(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.layout, s.layout);
    }

    #[test]
    fn renamed_sources_and_the_guide_choice_persist() {
        let old = r#"{"sources":[{"id":"abc","name":"abc","live":true,"added_seq":1,"visible":true}],"offline":"keep"}"#;
        let mut s = parse(old).unwrap();
        assert!(!s.sources[0].renamed);
        assert!(!s.skip_guide);
        s.sources[0].name = "민교".into();
        s.sources[0].renamed = true;
        s.skip_guide = true;
        let back = parse(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.sources[0].name, "민교");
        assert!(back.sources[0].renamed);
        assert!(back.skip_guide);
    }
}
