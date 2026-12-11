//! Editor state: sources, their live status, presets and settings.

use crate::{
    assets::Icon,
    ingest::{Ingest, IngestState, PersonState, SnapshotFace, Stats},
    state::{self, FaceSize, Saved},
    text_input::{InputEvent, TextInput},
    theme::{Theme, ThemeMode},
};
use crewcam_decode::PreviewFrame;
use crewcam_face::Embedding;
use crewcam_layout::{
    Aspect, LayoutKind, Orientation, Preset, SLOT_SIZE_RANGE,
    order::{self, DropAction, OfflinePolicy, SortMode, Source},
};
use crewcam_output::{Layout as OutputLayout, OutputState, Slot as OutputSlot};
use crewcam_source_soop::{Broadcast, LookupError, SoopClient, parse_station};
use gpui::{Context, Entity, RenderImage, SharedString, Subscription, Window, prelude::*};
use std::{collections::HashMap, sync::Arc, time::Duration};

/// How often live status is refreshed.
pub const REFRESH_EVERY: Duration = Duration::from_secs(30);
/// How often previews are picked up from the ingest workers.
const PREVIEW_POLL: Duration = Duration::from_millis(33);

/// What the UI shows about one source's video ingest.
#[derive(Debug, Clone, PartialEq)]
pub struct IngestView {
    pub state: IngestState,
    pub stats: Stats,
}

/// Latest decoded preview of a source.
pub struct Preview {
    seq: u64,
    pub image: Arc<RenderImage>,
}

fn render_image(frame: PreviewFrame) -> Option<Arc<RenderImage>> {
    // GPUI expects BGRA bytes in an `Rgba` buffer, which is what we have.
    let buffer = image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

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

/// The “pick a person” dialog for one source.
pub struct Picker {
    pub id: String,
    /// The captured frame, once it arrives.
    pub view: Option<PickerView>,
    pub error: Option<SharedString>,
}

pub struct PickerView {
    pub image: Arc<RenderImage>,
    pub width: u32,
    pub height: u32,
    pub faces: Vec<SnapshotFace>,
    /// Why faces could not be told apart, if so.
    pub error: Option<String>,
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
    /// Receive video for live sources.
    pub receive: bool,
    pub face_follow: bool,
    pub face_size: FaceSize,
    /// Spout2 output switched on.
    pub spout: bool,
    /// Slot opacity in the output, 0..1.
    pub opacity: f32,
    /// What the Spout2 output last reported; `None` without a GPU device.
    pub output_state: Option<OutputState>,
    /// Picked person per source (face feature).
    targets: HashMap<String, Vec<f32>>,
    pub picker: Option<Picker>,
    pub previews: HashMap<String, Preview>,
    pub ingest_views: HashMap<String, IngestView>,
    ingest: Ingest,
    next_seq: u64,
    client: SoopClient,
    _subscriptions: Vec<Subscription>,
}

impl Editor {
    pub fn new(start_preset: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let saved = state::load();
        let theme = Theme::resolve(saved.theme, window.appearance());
        let input = cx.new(|cx| {
            let mut input = TextInput::new(
                "방송국 URL 또는 아이디를 붙여넣고 Enter (예: ch.sooplive.co.kr/아이디)",
                theme,
                cx,
            );
            input.leading = Some(Icon::Search);
            input
        });

        let subscriptions = vec![
            cx.subscribe(
                &input,
                |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::Submit(text) => this.add_from_input(text.clone(), cx),
                },
            ),
            cx.observe_window_appearance(window, |_, _, cx| cx.notify()),
            // Unregister the Spout sender before the process goes away.
            cx.on_app_quit(|this: &mut Self, _| {
                this.ingest.shutdown();
                async {}
            }),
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

        let mut editor = Self {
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
            receive: saved.receive,
            face_follow: saved.face_follow,
            face_size: saved.face_size,
            spout: saved.spout,
            opacity: saved.opacity.clamp(0.1, 1.0),
            output_state: None,
            targets: saved.targets,
            picker: None,
            previews: HashMap::new(),
            ingest_views: HashMap::new(),
            ingest: Ingest::new(),
            next_seq: saved.next_seq,
            client: SoopClient::new(),
            _subscriptions: subscriptions,
        };
        for (id, v) in &editor.targets {
            editor
                .ingest
                .set_target(id, Embedding::normalized(v.clone()));
        }
        editor.start_refresh_loop(cx);
        editor.start_preview_loop(cx);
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
            receive: self.receive,
            face_follow: self.face_follow,
            face_size: self.face_size,
            spout: self.spout,
            opacity: self.opacity,
            targets: self.targets.clone(),
        };
        if let Err(e) = state::save(&saved) {
            eprintln!("crewcam: failed to save state: {e}");
        }
    }

    /// Call after any user change: saves and re-renders.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.persist();
        self.sync_ingest(cx);
        cx.notify();
    }

    // ---- video ingest ------------------------------------------------------

    /// Starts receiving every visible live source and stops the rest.
    fn sync_ingest(&mut self, cx: &mut Context<Self>) {
        let aspect = self.preset().aspect;
        self.ingest.settings.set(
            aspect.w as f32 / aspect.h.max(1) as f32,
            self.face_follow,
            self.face_size.face_height(),
        );
        let wanted: Vec<String> = if self.receive {
            self.sources
                .iter()
                .filter(|s| s.visible && self.status_of(&s.id).is_live())
                .map(|s| s.id.clone())
                .collect()
        } else {
            Vec::new()
        };
        self.ingest.sync(&wanted);
        self.sync_output(&wanted);
        self.ingest_views.retain(|id, _| wanted.contains(id));
        let stale: Vec<String> = self
            .previews
            .keys()
            .filter(|id| !wanted.contains(id))
            .cloned()
            .collect();
        for id in stale {
            if let Some(p) = self.previews.remove(&id) {
                cx.drop_image(p.image, None);
            }
        }
    }

    /// Hands the output the current canvas: every on-air slot whose video
    /// is being received, at its place in the active preset.
    fn sync_output(&self, receiving: &[String]) {
        let Some(output) = self.ingest.output() else {
            return;
        };
        let preset = self.preset();
        let (w, h) = preset.orientation.canvas_size();
        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display, self.offline);
        let slots = air
            .iter()
            .zip(crewcam_layout::compute(preset, air.len()))
            .filter(|(s, _)| receiving.contains(&s.id))
            .map(|(s, r)| OutputSlot {
                source: s.id.clone(),
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
            })
            .collect();
        output.set_layout(OutputLayout {
            width: w as u32,
            height: h as u32,
            slots,
            opacity: self.opacity,
        });
        output.set_enabled(self.spout);
    }

    pub fn set_opacity(&mut self, opacity: f32, cx: &mut Context<Self>) {
        self.opacity = opacity.clamp(0.1, 1.0);
        self.changed(cx);
    }

    // ---- picking a person ---------------------------------------------------

    pub fn has_target(&self, id: &str) -> bool {
        self.targets.contains_key(id)
    }

    /// Opens the picker for `id` and captures a frame to pick from.
    pub fn open_picker(&mut self, id: &str, cx: &mut Context<Self>) {
        self.close_picker(cx);
        let error = (!self.ingest.request_snapshot(id))
            .then(|| SharedString::from("영상을 받는 중일 때만 고를 수 있어요."));
        self.picker = Some(Picker {
            id: id.to_string(),
            view: None,
            error,
        });
        cx.notify();
    }

    /// Captures a new frame in the open picker.
    pub fn recapture(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.picker.as_ref().map(|p| p.id.clone()) {
            self.open_picker(&id, cx);
        }
    }

    pub fn close_picker(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.picker.take().and_then(|p| p.view) {
            cx.drop_image(view.image, None);
        }
        cx.notify();
    }

    /// Follows face `ix` of the picker snapshot from now on.
    pub fn pick_face(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(picker) = &self.picker else { return };
        let Some(embedding) = picker
            .view
            .as_ref()
            .and_then(|v| v.faces.get(ix))
            .and_then(|f| f.embedding.clone())
        else {
            return;
        };
        let id = picker.id.clone();
        self.targets.insert(id.clone(), embedding.0.clone());
        self.ingest.set_target(&id, Some(embedding));
        // Following a person needs face following.
        self.face_follow = true;
        self.close_picker(cx);
        self.changed(cx);
    }

    /// Back to following whoever is biggest in `id`.
    pub fn clear_target(&mut self, id: &str, cx: &mut Context<Self>) {
        self.targets.remove(id);
        self.ingest.set_target(id, None);
        self.close_picker(cx);
        self.changed(cx);
    }

    /// Picks up the picker snapshot once the worker has made it.
    fn poll_picker(&mut self) -> bool {
        let Some(picker) = &mut self.picker else {
            return false;
        };
        if picker.view.is_some() {
            return false;
        }
        let Some(snapshot) = self
            .ingest
            .shared(&picker.id)
            .and_then(|s| s.lock().ok()?.snapshot.take())
        else {
            return false;
        };
        let (width, height) = (snapshot.frame.width, snapshot.frame.height);
        let Some(image) = render_image(snapshot.frame) else {
            return false;
        };
        picker.view = Some(PickerView {
            image,
            width,
            height,
            faces: snapshot.faces,
            error: snapshot.error,
        });
        true
    }

    /// How following the picked person of `id` is going.
    pub fn person_state(&self, id: &str) -> Option<&PersonState> {
        self.ingest_views.get(id).map(|v| &v.stats.person)
    }

    pub fn set_spout(&mut self, on: bool, cx: &mut Context<Self>) {
        self.spout = on;
        self.changed(cx);
    }

    pub fn set_receive(&mut self, on: bool, cx: &mut Context<Self>) {
        self.receive = on;
        self.changed(cx);
    }

    /// Name of the face detector the workers use, once one is running.
    pub fn face_detector(&self) -> Option<&'static str> {
        if !self.face_follow {
            return None;
        }
        self.ingest_views.values().find_map(|v| v.stats.detector)
    }

    pub fn set_face_follow(&mut self, on: bool, cx: &mut Context<Self>) {
        self.face_follow = on;
        self.changed(cx);
    }

    pub fn set_face_size(&mut self, size: FaceSize, cx: &mut Context<Self>) {
        self.face_size = size;
        self.changed(cx);
    }

    pub fn ingest_view(&self, id: &str) -> Option<&IngestView> {
        self.ingest_views.get(id)
    }

    /// Picks up new previews and stats from the workers.
    fn poll_ingest(&mut self, cx: &mut Context<Self>) -> bool {
        let mut dirty = self.poll_picker();
        let output_state = self.ingest.output().map(|o| o.state());
        if output_state != self.output_state {
            self.output_state = output_state;
            dirty = true;
        }
        let mut fresh = Vec::new();
        for (id, shared) in self.ingest.iter() {
            let Ok(mut s) = shared.lock() else { continue };
            let view = IngestView {
                state: s.state.clone(),
                stats: s.stats.clone(),
            };
            if self.ingest_views.get(id) != Some(&view) {
                self.ingest_views.insert(id.clone(), view);
                dirty = true;
            }
            let seen = self.previews.get(id).map(|p| p.seq);
            if seen != Some(s.frame_seq)
                && let Some(frame) = s.frame.take()
            {
                fresh.push((id.clone(), s.frame_seq, frame));
            }
        }
        for (id, seq, frame) in fresh {
            let Some(image) = render_image(frame) else {
                continue;
            };
            if let Some(old) = self.previews.insert(id, Preview { seq, image }) {
                cx.drop_image(old.image, None);
            }
            dirty = true;
        }
        dirty
    }

    fn start_preview_loop(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PREVIEW_POLL).await;
                let alive = this.update(cx, |this, cx| {
                    if this.poll_ingest(cx) {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Totals for the status bar: (receiving, Mbit/s, all hardware-decoded).
    pub fn ingest_totals(&self) -> (usize, f32, bool) {
        let receiving: Vec<&IngestView> = self
            .ingest_views
            .values()
            .filter(|v| v.state == IngestState::Receiving)
            .collect();
        (
            receiving.len(),
            receiving.iter().map(|v| v.stats.mbps).sum(),
            receiving.iter().all(|v| v.stats.hardware),
        )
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
        self.targets.remove(id);
        self.ingest.set_target(id, None);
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
