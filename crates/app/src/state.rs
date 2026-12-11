//! Persisted editor state: `%APPDATA%\crewcam\state.json`.

use crate::theme::ThemeMode;
use crewcam_layout::{
    Preset, default_presets,
    order::{OfflinePolicy, SortMode, Source},
};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, fs, io, path::PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub sources: Vec<Source>,
    pub sort: SortMode,
    pub offline: OfflinePolicy,
    pub presets: Vec<Preset>,
    pub active_preset: String,
    pub theme: ThemeMode,
    pub next_seq: u64,
    /// Receive video for live sources through the SOOP Grid agent.
    pub receive: bool,
    /// Crop each slot around the broadcaster's face.
    pub face_follow: bool,
    pub face_size: FaceSize,
    /// Publish the composited canvas as a Spout2 sender for OBS.
    pub spout: bool,
    /// Opacity of the slots in the output (0..1); the rest is transparent.
    pub opacity: f32,
    /// Picked person per source: their face feature (SFace, 128 numbers).
    pub targets: HashMap<String, Vec<f32>>,
}

impl Default for Saved {
    fn default() -> Self {
        let presets = default_presets();
        Self {
            sources: Vec::new(),
            sort: SortMode::Manual,
            offline: OfflinePolicy::Hide,
            active_preset: presets[0].id.clone(),
            presets,
            theme: ThemeMode::System,
            next_seq: 0,
            receive: true,
            face_follow: true,
            face_size: FaceSize::Medium,
            spout: true,
            opacity: 0.8,
            targets: HashMap::new(),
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
    match serde_json::from_str::<Saved>(&text) {
        Ok(mut saved) => {
            if saved.presets.is_empty() {
                saved.presets = default_presets();
            }
            saved
        }
        Err(e) => {
            eprintln!("crewcam: ignoring unreadable {}: {e}", path.display());
            Saved::default()
        }
    }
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
