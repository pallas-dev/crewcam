//! Editor state: sources, their live status, presets and settings.

use crate::{
    state::{self, Saved},
    text_input::{InputEvent, TextInput},
    theme::{Theme, ThemeMode},
};
use crewcam_layout::{
    Aspect, LayoutKind, Orientation, Preset, SLOT_SIZE_RANGE,
    order::{self, DropAction, OfflinePolicy, SortMode, Source},
};
use crewcam_source_soop::{Broadcast, LookupError, SoopClient, parse_station};
use gpui::{Context, Entity, SharedString, Subscription, Window, prelude::*};
use std::{collections::HashMap, time::Duration};

/// How often live status is refreshed.
pub const REFRESH_EVERY: Duration = Duration::from_secs(30);

/// Live status of one source as last reported by SOOP.
#[derive(Debug, Clone, PartialEq)]
pub enum SourceStatus {
    Checking,
    Live {
        title: String,
        resolution: Option<(u32, u32)>,
        password: bool,
    },
    /// Broadcasting, but details need a logged-in SOOP account.
    LoginRequired,
    Offline,
    Error(String),
}

impl SourceStatus {
    pub fn is_live(&self) -> bool {
        matches!(
            self,
            SourceStatus::Live { .. } | SourceStatus::LoginRequired
        )
    }
}

pub struct Editor {
    pub sources: Vec<Source>,
    pub status: HashMap<String, SourceStatus>,
    pub sort: SortMode,
    pub offline: OfflinePolicy,
    pub presets: Vec<Preset>,
    pub active: usize,
    pub selected: Option<String>,
    pub theme_mode: ThemeMode,
    pub input: Entity<TextInput>,
    pub input_error: Option<SharedString>,
    next_seq: u64,
    client: SoopClient,
    _subscriptions: Vec<Subscription>,
}

impl Editor {
    pub fn new(start_preset: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let saved = state::load();
        let theme = Theme::resolve(saved.theme, window.appearance());
        let input = cx.new(|cx| {
            TextInput::new(
                "방송국 URL 또는 아이디를 붙여넣고 Enter (예: ch.sooplive.co.kr/아이디)",
                theme,
                cx,
            )
        });

        let subscriptions = vec![
            cx.subscribe(
                &input,
                |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::Submit(text) => this.add_from_input(text.clone(), cx),
                },
            ),
            cx.observe_window_appearance(window, |_, _, cx| cx.notify()),
        ];

        let wanted = start_preset.unwrap_or(saved.active_preset);
        let active = saved
            .presets
            .iter()
            .position(|p| p.id == wanted)
            .unwrap_or(0);
        let status = saved
            .sources
            .iter()
            .map(|s| (s.id.clone(), SourceStatus::Checking))
            .collect();
        let mut sources = saved.sources;
        // Live state is never trusted from disk; it is refreshed right away.
        sources.iter_mut().for_each(|s| s.live = false);

        let editor = Self {
            sources,
            status,
            sort: saved.sort,
            offline: saved.offline,
            presets: saved.presets,
            active,
            selected: None,
            theme_mode: saved.theme,
            input,
            input_error: None,
            next_seq: saved.next_seq,
            client: SoopClient::new(),
            _subscriptions: subscriptions,
        };
        editor.start_refresh_loop(cx);
        editor
    }

    pub fn theme(&self, window: &Window) -> Theme {
        Theme::resolve(self.theme_mode, window.appearance())
    }

    pub fn preset(&self) -> &Preset {
        &self.presets[self.active]
    }

    fn preset_mut(&mut self) -> &mut Preset {
        &mut self.presets[self.active]
    }

    pub fn status_of(&self, id: &str) -> &SourceStatus {
        self.status.get(id).unwrap_or(&SourceStatus::Checking)
    }

    // ---- persistence -------------------------------------------------------

    fn persist(&self) {
        let saved = Saved {
            sources: self.sources.clone(),
            sort: self.sort,
            offline: self.offline,
            presets: self.presets.clone(),
            active_preset: self.preset().id.clone(),
            theme: self.theme_mode,
            next_seq: self.next_seq,
        };
        if let Err(e) = state::save(&saved) {
            eprintln!("crewcam: failed to save state: {e}");
        }
    }

    /// Call after any user change: saves and re-renders.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.persist();
        cx.notify();
    }

    // ---- adding / removing sources ----------------------------------------

    pub fn add_from_input(&mut self, text: String, cx: &mut Context<Self>) {
        if text.trim().is_empty() {
            return;
        }
        let station = match parse_station(&text) {
            Ok(s) => s,
            Err(e) => {
                self.input_error = Some(e.to_string().into());
                cx.notify();
                return;
            }
        };
        self.input_error = None;
        self.input.update(cx, |input, cx| input.clear(cx));

        if self.sources.iter().any(|s| s.id == station.id) {
            self.selected = Some(station.id);
            cx.notify();
            return;
        }

        self.sources.push(Source {
            id: station.id.clone(),
            name: station.id.clone(),
            live: false,
            added_seq: self.next_seq,
            visible: true,
        });
        self.next_seq += 1;
        self.status
            .insert(station.id.clone(), SourceStatus::Checking);
        self.selected = Some(station.id.clone());
        self.changed(cx);
        self.lookup(station.id, true, cx);
    }

    pub fn remove_source(&mut self, id: &str, cx: &mut Context<Self>) {
        self.sources.retain(|s| s.id != id);
        self.status.remove(id);
        if self.selected.as_deref() == Some(id) {
            self.selected = None;
        }
        self.changed(cx);
    }

    // ---- SOOP lookups ------------------------------------------------------

    /// Fetches live status for `id` off the UI thread. `just_added` removes the
    /// source again if the station does not exist.
    fn lookup(&mut self, id: String, just_added: bool, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let lookup_id = id.clone();
            let result = cx
                .background_executor()
                .spawn(async move { client.lookup(&lookup_id) })
                .await;
            this.update(cx, |this, cx| {
                this.apply_lookup(&id, result, just_added, cx)
            })
            .ok();
        })
        .detach();
    }

    fn apply_lookup(
        &mut self,
        id: &str,
        result: Result<crewcam_source_soop::StationStatus, LookupError>,
        just_added: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.sources.iter().position(|s| s.id == id) else {
            return;
        };
        let status = match result {
            Ok(st) => {
                if let Some(nick) = st.nickname {
                    self.sources[ix].name = nick;
                }
                match st.broadcast {
                    Broadcast::Live(info) => SourceStatus::Live {
                        title: info.title,
                        resolution: info.resolution,
                        password: info.password_protected,
                    },
                    Broadcast::LoginRequired => SourceStatus::LoginRequired,
                    Broadcast::Offline => SourceStatus::Offline,
                }
            }
            Err(LookupError::NotFound) if just_added => {
                self.input_error = Some(format!("'{id}': 없는 방송국이에요").into());
                self.remove_source(id, cx);
                return;
            }
            Err(e) => SourceStatus::Error(e.to_string()),
        };
        self.sources[ix].live = status.is_live();
        self.status.insert(id.to_string(), status);
        self.changed(cx);
    }

    pub fn refresh_all(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self.sources.iter().map(|s| s.id.clone()).collect();
        for id in ids {
            self.lookup(id, false, cx);
        }
    }

    fn start_refresh_loop(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                if this.update(cx, |this, cx| this.refresh_all(cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(REFRESH_EVERY).await;
            }
        })
        .detach();
    }

    // ---- settings ----------------------------------------------------------

    pub fn set_theme_mode(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        self.theme_mode = mode;
        self.changed(cx);
    }

    pub fn set_sort(&mut self, sort: SortMode, cx: &mut Context<Self>) {
        self.sort = sort;
        self.changed(cx);
    }

    pub fn set_offline(&mut self, policy: OfflinePolicy, cx: &mut Context<Self>) {
        self.offline = policy;
        self.changed(cx);
    }

    pub fn select(&mut self, id: &str, cx: &mut Context<Self>) {
        self.selected = Some(id.to_string());
        cx.notify();
    }

    pub fn activate_preset(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.presets.len() {
            self.active = ix;
            self.changed(cx);
        }
    }

    /// Selects the first preset of `orientation` unless the active one already matches.
    pub fn set_orientation(&mut self, orientation: Orientation, cx: &mut Context<Self>) {
        if self.preset().orientation != orientation
            && let Some(ix) = self
                .presets
                .iter()
                .position(|p| p.orientation == orientation)
        {
            self.active = ix;
            self.changed(cx);
        }
    }

    pub fn set_kind(&mut self, kind: LayoutKind, cx: &mut Context<Self>) {
        self.preset_mut().kind = kind;
        self.changed(cx);
    }

    pub fn set_aspect(&mut self, aspect: Aspect, cx: &mut Context<Self>) {
        self.preset_mut().aspect = aspect;
        self.changed(cx);
    }

    pub fn nudge_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        let p = self.preset_mut();
        p.slot_size = (p.slot_size + delta).clamp(SLOT_SIZE_RANGE.0, SLOT_SIZE_RANGE.1);
        self.changed(cx);
    }

    pub fn toggle_visible(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(s) = self.sources.iter_mut().find(|s| s.id == id) {
            s.visible = !s.visible;
        }
        self.changed(cx);
    }

    pub fn clone_preset(&mut self, cx: &mut Context<Self>) {
        let mut copy = self.preset().clone();
        copy.id = format!("{}-{}", copy.id, self.presets.len());
        copy.name = format!("{} 복사본", copy.name);
        self.presets.push(copy);
        self.active = self.presets.len() - 1;
        self.changed(cx);
    }

    /// Applies a drag-and-drop. Dropping while sorted freezes the displayed
    /// order and switches to manual sorting.
    pub fn drop_source(
        &mut self,
        from: &str,
        to: &str,
        action: DropAction,
        cx: &mut Context<Self>,
    ) {
        if let Some(next) = order::apply_drop(&self.sources, self.sort, from, to, action) {
            self.sources = next;
            self.sort = SortMode::Manual;
            self.changed(cx);
        }
    }
}
