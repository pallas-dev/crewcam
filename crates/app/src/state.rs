//! Persisted editor state: `%APPDATA%\crewcam\state.json`.

use crate::theme::ThemeMode;
use crewcam_art::{EffectPreset, FramePreset, Scene};
use crewcam_layout::{
    LightStyle, LightStyles, Motion, SlotLayout,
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
    pub face_size: FaceSize,
    /// Publish the composited canvas as a Spout2 sender for OBS.
    pub spout: bool,
    /// Priority region per source: x, y, w, h normalized to its video frame.
    pub regions: HashMap<String, [f32; 4]>,
    /// Sources whose region is shown as is while no face is found in it.
    pub fixed: HashSet<String>,
    /// Don't switch to a face that just popped up (a video donation), or to
    /// one seen next to the followed one (a collab guest).
    #[serde(alias = "ignore_pop_ups")]
    pub ignore_others: bool,
    /// Kind of faces to look for per source; [`Faces::default`] when missing.
    pub faces: HashMap<String, Faces>,
    /// Laid over every slot: a built-in frame, or else the user's (crewcam's
    /// copy of it, see [`crate::gallery`]).
    pub frame_preset: Option<FramePreset>,
    pub frame: Option<PathBuf>,
    /// Likewise, what slots show without a face if the layout says a picture.
    pub scene: Option<Scene>,
    pub picture: Option<PathBuf>,
    /// What slots of those speaking on Discord are lit with, and the colour.
    pub effects: LightStyles,
    /// Pictures shown on them too: crewcam's, and the user's.
    pub effect_pictures: Vec<EffectPreset>,
    pub own_effects: Vec<PathBuf>,
    pub light_color: u32,
    /// How those slots move.
    pub motion: Motion,
    /// The user's own Discord application, see [`crewcam_discord`].
    pub discord_app: Option<String>,
    /// Who the broadcasters are on Discord, where the user said so.
    pub voices: HashMap<String, Voice>,
    /// The tour of the window was shown.
    pub toured: bool,
}

/// The Discord user the user picked for a source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Voice {
    /// `None`: nobody, also not by name.
    pub id: Option<String>,
    /// Their name then, for while they are not in the channel.
    pub name: String,
}

/// Discord's green, a little brighter.
pub const LIGHT_COLOR: u32 = 0x3BE37F;

impl Default for Saved {
    fn default() -> Self {
        Self {
            sources: Vec::new(),
            sort: SortMode::Manual,
            layout: SlotLayout::default(),
            theme: ThemeMode::System,
            next_seq: 0,
            receive: true,
            face_size: FaceSize::default(),
            spout: true,
            regions: HashMap::new(),
            fixed: HashSet::new(),
            ignore_others: true,
            faces: HashMap::new(),
            frame_preset: None,
            frame: None,
            scene: None,
            picture: None,
            effects: LightStyle::default().into(),
            effect_pictures: Vec::new(),
            own_effects: Vec::new(),
            light_color: LIGHT_COLOR,
            motion: Motion::default(),
            discord_app: None,
            voices: HashMap::new(),
            toured: false,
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

/// How big the face is in a face-following crop: 100 is the usual size.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(from = "SavedFaceSize")]
pub struct FaceSize(f32);

/// Smallest (shoulders and background) and biggest (close-up).
const FACE_SIZE_RANGE: (f32, f32) = (50.0, 200.0);

impl Default for FaceSize {
    fn default() -> Self {
        Self(100.0)
    }
}

impl FaceSize {
    pub fn new(percent: f32) -> Self {
        Self(percent.round().clamp(FACE_SIZE_RANGE.0, FACE_SIZE_RANGE.1))
    }

    pub fn percent(self) -> f32 {
        self.0
    }

    /// Face box height as a fraction of the crop height.
    pub fn face_height(self) -> f32 {
        0.34 * self.0 / 100.0
    }
}

/// Older versions had three sizes by name.
#[derive(Deserialize)]
#[serde(untagged)]
enum SavedFaceSize {
    Percent(f32),
    Name(String),
}

impl From<SavedFaceSize> for FaceSize {
    fn from(saved: SavedFaceSize) -> Self {
        match saved {
            SavedFaceSize::Percent(p) => Self::new(p),
            SavedFaceSize::Name(n) if n == "small" => Self::new(70.0),
            SavedFaceSize::Name(n) if n == "large" => Self::new(135.0),
            SavedFaceSize::Name(_) => Self::default(),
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

/// Folder of the saved state, for files kept next to it.
pub fn dir() -> Option<PathBuf> {
    path()?.parent().map(PathBuf::from)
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
    // One distance between slots, both ways.
    if let Some(layout) = v.get_mut("layout").and_then(Value::as_object_mut)
        && let Some(gap) = layout.remove("gap")
    {
        for axis in ["gap_x", "gap_y"] {
            layout.entry(axis).or_insert_with(|| gap.clone());
        }
    }
    // And one distance for names, also where they are centred.
    if let Some(layout) = v.get_mut("layout").and_then(Value::as_object_mut)
        && !layout.contains_key("name_y")
        && let Some(gap) = layout.remove("name_gap").and_then(|g| g.as_f64())
    {
        let mut l: SlotLayout = serde_json::from_value(Value::Object(layout.clone()))?;
        (l.name_x, l.name_y) = (gap as f32, gap as f32);
        l.move_name(l.name_pos, l.name_side);
        layout.insert("name_x".into(), l.name_x.into());
        layout.insert("name_y".into(), l.name_y.into());
    }
    // There used to be one light, switched on and off.
    if let Some(obj) = v.as_object_mut()
        && !obj.contains_key("effects")
        && let Some(style) = obj.remove("light_style")
    {
        let on = obj.get("light") != Some(&Value::Bool(false));
        let styles = if on { vec![style] } else { Vec::new() };
        obj.insert("effects".into(), styles.into());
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
    fn one_distance_between_slots_becomes_two() {
        let read = |layout: &str| {
            let l = parse(&format!(r#"{{"layout":{{{layout}}}}}"#))
                .unwrap()
                .layout;
            (l.gap_x, l.gap_y)
        };
        assert_eq!(read(r#""gap":4.0"#), (4.0, 4.0));
        assert_eq!(read(r#""gap_x":30.0,"gap_y":0.0"#), (30.0, 0.0));
    }

    #[test]
    fn one_name_distance_becomes_two() {
        let read = |pos: &str, side: &str| {
            let text = format!(
                r#"{{"layout":{{"name_pos":"{pos}","name_side":"{side}","name_gap":8.0}}}}"#
            );
            let l = parse(&text).unwrap().layout;
            (l.name_x, l.name_y)
        };
        assert_eq!(read("bottom", "outside"), (0.0, 8.0));
        assert_eq!(read("bottom_left", "outside"), (0.0, 8.0));
        assert_eq!(read("left", "outside"), (8.0, 0.0));
        assert_eq!(read("top_right", "inside"), (8.0, 8.0));
        assert_eq!(read("bottom", "inside"), (0.0, 8.0));
    }

    #[test]
    fn older_face_settings_carry_over() {
        let size = |json: &str| parse(json).unwrap().face_size.percent();
        assert_eq!(size(r#"{"face_size":"small"}"#), 70.0);
        assert_eq!(size(r#"{"face_size":"medium","sharpen":"low"}"#), 100.0);
        assert_eq!(size(r#"{"face_size":"large"}"#), 135.0);
        assert_eq!(size(r#"{"face_size":85.0}"#), 85.0);
        assert_eq!(size(r#"{"face_size":9000}"#), 200.0);
        // The usual size is what it was.
        assert_eq!(FaceSize::default().face_height(), 0.34);

        let old = r#"{"ignore_pop_ups":false,"ignore_guests":true}"#;
        assert!(!parse(old).unwrap().ignore_others);
        assert!(parse("{}").unwrap().ignore_others);
    }

    #[test]
    fn the_one_light_becomes_the_list_of_effects() {
        let effects = |json: &str| parse(json).unwrap().effects;
        assert_eq!(
            effects(r#"{"light_style":"wave"}"#),
            LightStyle::Wave.into()
        );
        assert!(effects(r#"{"light":false,"light_style":"wave"}"#).is_empty());
        assert!(effects(r#"{"effects":[],"light_style":"wave"}"#).is_empty());

        let s = Saved {
            effects: vec![LightStyle::Glow, LightStyle::Wave].into(),
            effect_pictures: vec![EffectPreset::Hearts],
            own_effects: vec!["C:/e/a.png".into()],
            ..Default::default()
        };
        let back = parse(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(
            (back.effects, &back.effect_pictures, &back.own_effects),
            (s.effects, &s.effect_pictures, &s.own_effects)
        );
    }

    #[test]
    fn chosen_pictures_persist() {
        let mut s = parse(r#"{"frame":"C:/f/a.png"}"#).unwrap();
        assert_eq!((s.frame_preset, s.frame.is_some()), (None, true));
        s.frame_preset = Some(FramePreset::Neon);
        s.scene = Some(Scene::Coffee);
        s.face_size = FaceSize::new(115.0);
        let back = parse(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.frame_preset, Some(FramePreset::Neon));
        assert_eq!(back.scene, Some(Scene::Coffee));
        assert_eq!(back.face_size.percent(), 115.0);
    }

    #[test]
    fn renamed_sources_persist() {
        let old = r#"{"sources":[{"id":"abc","name":"abc","live":true,"added_seq":1,"visible":true}],"offline":"keep"}"#;
        let mut s = parse(old).unwrap();
        assert!(!s.sources[0].renamed);
        s.sources[0].name = "민교".into();
        s.sources[0].renamed = true;
        let back = parse(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.sources[0].name, "민교");
        assert!(back.sources[0].renamed);
    }
}
