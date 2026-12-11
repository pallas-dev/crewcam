//! crewcam desktop app.
//!
//! First milestone: the layout editor shell. Sources are sample data until the
//! SOOP ingest lands; the preview draws slot placeholders, not video.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod theme;
mod ui;

use crewcam_layout::{
    Aspect, LayoutKind, Orientation, Preset, SLOT_SIZE_RANGE, default_presets,
    order::{self, DropAction, OfflinePolicy, SortMode, Source},
};
use gpui::{App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, prelude::*, px, size};
use gpui_platform::application;

/// Whole-app state for the editor window.
pub struct Editor {
    pub sources: Vec<Source>,
    pub sort: SortMode,
    pub offline: OfflinePolicy,
    pub presets: Vec<Preset>,
    pub active: usize,
    pub selected: Option<String>,
}

impl Editor {
    /// `--preset <id>` picks the preset the editor opens with.
    fn from_args() -> Self {
        let mut editor = Self::new();
        let args: Vec<String> = std::env::args().collect();
        if let Some(id) = args
            .iter()
            .position(|a| a == "--preset")
            .and_then(|i| args.get(i + 1))
        {
            if let Some(ix) = editor.presets.iter().position(|p| &p.id == id) {
                editor.active = ix;
            }
        }
        editor
    }

    fn new() -> Self {
        let sample = [
            ("aria", "Aria", true),
            ("doyun", "도윤", true),
            ("kiwi", "Kiwi", true),
            ("haram", "하람", false),
            ("nova", "Nova", true),
            ("zed", "Zed", true),
        ];
        let sources = sample
            .iter()
            .enumerate()
            .map(|(i, (id, name, live))| Source {
                id: (*id).into(),
                name: (*name).into(),
                live: *live,
                added_seq: i as u64,
                visible: true,
            })
            .collect();
        Self {
            sources,
            sort: SortMode::Manual,
            offline: OfflinePolicy::Hide,
            presets: default_presets(),
            active: 0,
            selected: Some("aria".into()),
        }
    }

    pub fn preset(&self) -> &Preset {
        &self.presets[self.active]
    }

    fn preset_mut(&mut self) -> &mut Preset {
        &mut self.presets[self.active]
    }

    pub fn set_sort(&mut self, sort: SortMode) {
        self.sort = sort;
    }

    pub fn set_offline(&mut self, policy: OfflinePolicy) {
        self.offline = policy;
    }

    pub fn activate_preset(&mut self, ix: usize) {
        if ix < self.presets.len() {
            self.active = ix;
        }
    }

    /// Selects the first preset of `orientation` unless the active one already matches.
    pub fn set_orientation(&mut self, orientation: Orientation) {
        if self.preset().orientation != orientation {
            if let Some(ix) = self
                .presets
                .iter()
                .position(|p| p.orientation == orientation)
            {
                self.active = ix;
            }
        }
    }

    pub fn set_kind(&mut self, kind: LayoutKind) {
        self.preset_mut().kind = kind;
    }

    pub fn set_aspect(&mut self, aspect: Aspect) {
        self.preset_mut().aspect = aspect;
    }

    pub fn nudge_size(&mut self, delta: f32) {
        let p = self.preset_mut();
        p.slot_size = (p.slot_size + delta).clamp(SLOT_SIZE_RANGE.0, SLOT_SIZE_RANGE.1);
    }

    pub fn toggle_visible(&mut self, id: &str) {
        if let Some(s) = self.sources.iter_mut().find(|s| s.id == id) {
            s.visible = !s.visible;
        }
    }

    pub fn clone_preset(&mut self) {
        let mut copy = self.preset().clone();
        copy.id = format!("{}-copy-{}", copy.id, self.presets.len());
        copy.name = format!("{} 복사본", copy.name);
        self.presets.push(copy);
        self.active = self.presets.len() - 1;
    }

    /// Applies a drag-and-drop. Dropping while sorted freezes the displayed
    /// order and switches to manual sorting.
    pub fn drop_source(&mut self, from: &str, to: &str, action: DropAction) {
        if let Some(next) = order::apply_drop(&self.sources, self.sort, from, to, action) {
            self.sources = next;
            self.sort = SortMode::Manual;
        }
    }
}

fn main() {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1440.0), px(900.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("crewcam".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| cx.new(|_| Editor::from_args()),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
