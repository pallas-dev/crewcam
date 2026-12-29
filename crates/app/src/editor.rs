//! Editor state: sources, their live status, the slot layout and settings.

use crate::{
    assets::Icon,
    color::{Hsv, parse_hex},
    desktop::{self, Tray, TrayAction},
    frame::{self, LoadedFrame},
    ingest::{FaceState, Ingest, IngestState, Stats},
    state::{self, FaceSize, Faces, Saved, Sharpen},
    text_input::{InputEvent, TextInput},
    theme::{Theme, ThemeMode},
    update,
};
use crewcam_decode::PreviewFrame;
use crewcam_face::{Ignore, Rect as FaceRect};
use crewcam_layout::{
    Around, Aspect, CANVAS, GAP_RANGE, LayoutKind, NAME_GAP_RANGE, NAME_PX_RANGE, NameColor,
    NamePos, NameSide, NameWeight, NoFace, Placement, SLOT_SIZE_RANGE, SlotLayout, SlotShape,
    arrange, name_width,
    order::{self, DropAction, SortMode, Source},
};
use crewcam_output::{
    Faceless, LabelStyle, Layout as OutputLayout, OutputState, Shape, Slot as OutputSlot,
};
use crewcam_source_soop::{Broadcast, LookupError, SoopClient, parse_station};
use gpui::{
    Bounds, ClipboardItem, Context, Entity, Focusable, PathPromptOptions, Pixels, Point,
    RenderImage, SharedString, Subscription, Window, prelude::*,
};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

/// How often live status is refreshed.
pub const REFRESH_EVERY: Duration = Duration::from_secs(30);
/// How often previews are picked up from the ingest workers.
const PREVIEW_POLL: Duration = Duration::from_millis(33);
/// Makes sure SOOP Live's Grid launcher is running, starting it if it is
/// installed but not running. False only when it is not installed; a
/// launcher that fails to come up is retried (and explained) by ingest.
fn soop_ready() -> bool {
    use crewcam_source_soop::{grid::GridError, launcher};
    match launcher::ensure_launcher(Duration::from_secs(15)) {
        Ok(_) => true,
        Err(GridError::NotInstalled) => false,
        Err(e) => {
            eprintln!("SOOP Live: {e}");
            true
        }
    }
}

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

/// The priority region dialog for one source: drag a box on a captured
/// frame (or click a face) and only faces inside it are followed.
pub struct Picker {
    pub id: String,
    /// The captured frame, once it arrives.
    pub view: Option<PickerView>,
    pub error: Option<SharedString>,
    /// Box being dragged: where it started and where the pointer is, normalized.
    pub drag: Option<((f32, f32), (f32, f32))>,
    /// Where the frame was drawn, to turn pointer positions into frame ones.
    pub bounds: Rc<Cell<Bounds<Pixels>>>,
}

pub struct PickerView {
    pub image: Arc<RenderImage>,
    pub width: u32,
    pub height: u32,
    /// Faces found in the frame, normalized.
    pub faces: Vec<FaceRect>,
}

/// Part of the colour picker being dragged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorDrag {
    /// The saturation/value square.
    Square,
    Hue,
}

/// Korean fonts by their English and Korean names. Windows lists a font under
/// either, depending on the font and the system language.
const FONT_LABELS: [(&str, &str); 16] = [
    ("Pretendard", "프리텐다드"),
    ("Malgun Gothic", "맑은 고딕"),
    ("Noto Sans KR", "본고딕"),
    ("NanumGothic", "나눔고딕"),
    ("NanumSquare", "나눔스퀘어"),
    ("NanumSquareRound", "나눔스퀘어라운드"),
    ("NanumBarunGothic", "나눔바른고딕"),
    ("NanumMyeongjo", "나눔명조"),
    ("Black Han Sans", "검은고딕"),
    ("Jua", "주아"),
    ("Do Hyeon", "도현"),
    ("Gmarket Sans", "지마켓 산스"),
    ("Gulim", "굴림"),
    ("Dotum", "돋움"),
    ("Batang", "바탕"),
    ("Gungsuh", "궁서"),
];

/// The English and Korean names of `family`, if it is a known Korean font.
fn font_names(family: &str) -> Option<(&'static str, &'static str)> {
    FONT_LABELS
        .into_iter()
        .find(|(en, ko)| *en == family || *ko == family)
}

/// A font family as shown: by its Korean name, if it has one.
pub fn font_label(family: &str) -> String {
    font_names(family).map_or(family, |(_, ko)| ko).to_string()
}

/// Whether `family` or its other name contains `query` (lower case).
fn font_matches(family: &str, query: &str) -> bool {
    let has = |name: &str| name.to_lowercase().contains(query);
    has(family) || font_names(family).is_some_and(|(en, ko)| has(en) || has(ko))
}

/// Korean fonts first, then by name.
fn font_order(family: &str) -> (bool, String) {
    let korean = |c: char| ('가'..='힣').contains(&c);
    let label = font_label(family);
    (!label.contains(korean), label.to_lowercase())
}

pub struct Editor {
    pub sources: Vec<Source>,
    pub status: HashMap<String, SourceStatus>,
    pub sort: SortMode,
    pub layout: SlotLayout,
    pub selected: Option<String>,
    pub theme_mode: ThemeMode,
    pub input: Entity<TextInput>,
    pub input_error: Option<SharedString>,
    /// The add-a-source dialog is open.
    pub adding: bool,
    /// Sources added since the dialog opened, listed in it.
    pub added_now: Vec<String>,
    /// Source being renamed, and its name field.
    pub renaming: Option<String>,
    pub rename_input: Entity<TextInput>,
    /// The 「연동하기」 dialog (how to receive the Spout2 output) is open.
    pub link_open: bool,
    /// The license notice is open.
    pub about_open: bool,
    /// It opened because start was pressed (offers not to show it again).
    pub link_on_start: bool,
    pub skip_guide: bool,
    /// The 「트레이로 숨길까요, 종료할까요?」 prompt is open.
    pub close_prompt: bool,
    /// SOOP Live (the Grid launcher crewcam receives through) was not
    /// found: the install guide is open.
    pub soop_missing: bool,
    /// 「다시 확인」 looked and still did not find it.
    pub soop_still_missing: bool,
    /// A newer release on GitHub; its dialog is open while set.
    pub update: Option<update::Release>,
    /// The update is being downloaded.
    pub updating: bool,
    /// Why the last update attempt failed.
    pub update_error: Option<String>,
    /// The custom frame, once decoded.
    pub frame: Option<LoadedFrame>,
    /// Its file; kept while it is still loading at start-up.
    frame_path: Option<PathBuf>,
    /// Why the last PNG could not be used.
    pub frame_error: Option<String>,
    /// Installed font families, for the name font.
    pub fonts: Vec<SharedString>,
    /// The font list is open, and the search in it.
    pub font_open: bool,
    pub font_input: Entity<TextInput>,
    /// Name size and distance fields.
    pub name_px_input: Entity<TextInput>,
    pub name_gap_input: Entity<TextInput>,
    /// The custom name colour picker: open, its handles, its `#RRGGBB` field,
    /// the part being dragged and where the parts were drawn.
    pub color_open: bool,
    pub hsv: Hsv,
    pub hex_input: Entity<TextInput>,
    pub color_drag: Option<ColorDrag>,
    pub square_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub hue_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// 「AI 생성 프롬프트」 open, its concept field, and whether it was just copied.
    pub ai_prompt_open: bool,
    pub concept_input: Entity<TextInput>,
    pub ai_prompt_copied: bool,
    /// Native window handle, for hiding to the tray and back.
    hwnd: Option<isize>,
    tray: Option<Tray>,
    /// A second start of crewcam asked for this window.
    show_requests: Option<desktop::ShowRequests>,
    /// Slot size and gap fields.
    pub size_input: Entity<TextInput>,
    pub gap_input: Entity<TextInput>,
    /// Receive video for live sources.
    pub receive: bool,
    pub face_size: FaceSize,
    pub sharpen: Sharpen,
    /// Which faces not to switch to.
    pub ignore: Ignore,
    /// Spout2 output switched on.
    pub spout: bool,
    /// What the Spout2 output last reported; `None` without a GPU device.
    pub output_state: Option<OutputState>,
    /// Priority region per source.
    regions: HashMap<String, [f32; 4]>,
    /// Sources whose region is shown while no face is found in it.
    fixed: HashSet<String>,
    /// Kind of faces looked for per source (real people when missing).
    faces: HashMap<String, Faces>,
    pub picker: Option<Picker>,
    pub previews: HashMap<String, Preview>,
    pub ingest_views: HashMap<String, IngestView>,
    ingest: Ingest,
    next_seq: u64,
    client: SoopClient,
    _subscriptions: Vec<Subscription>,
}

impl Editor {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let saved = state::load();
        let theme = Theme::resolve(saved.theme, window.appearance());
        let input = cx.new(|cx| {
            let mut input = TextInput::new("sooplive.com/station/아이디 또는 아이디", theme, cx);
            input.leading = Some(Icon::Search);
            input
        });
        let rename_input =
            cx.new(|cx| TextInput::new("비우면 SOOP 닉네임으로 돌아가요", theme, cx));
        let number = |cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut input = TextInput::new("", theme, cx);
                input.compact = true;
                input
            })
        };
        let (size_input, gap_input) = (number(cx), number(cx));
        let (name_px_input, name_gap_input) = (number(cx), number(cx));
        let hex_input = number(cx);
        let font_input = cx.new(|cx| {
            let mut input = TextInput::new("폰트 이름으로 찾기", theme, cx);
            input.leading = Some(Icon::Search);
            input.compact = true;
            input
        });
        let concept_input =
            cx.new(|cx| TextInput::new("예: 벚꽃과 파스텔 핑크 리본, 귀여운 느낌", theme, cx));
        let mut fonts: Vec<SharedString> = cx
            .text_system()
            .all_font_names()
            .into_iter()
            .filter(|f| !f.starts_with('@') && !f.starts_with('.'))
            .map(SharedString::from)
            .collect();
        fonts.sort_by_key(|f| font_order(f));
        fonts.dedup();

        let subscriptions = vec![
            cx.subscribe(
                &input,
                |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::Submit(text) => this.add_from_input(text.clone(), cx),
                    InputEvent::Cancel => this.close_add(cx),
                    InputEvent::Changed => {}
                },
            ),
            cx.subscribe(
                &rename_input,
                |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::Submit(text) => this.finish_rename(text.clone(), cx),
                    InputEvent::Cancel => this.cancel_rename(cx),
                    InputEvent::Changed => {}
                },
            ),
            cx.subscribe(
                &size_input,
                |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::Submit(text) => this.type_size(text, cx),
                    InputEvent::Cancel => this.show_numbers(true, cx),
                    InputEvent::Changed => {}
                },
            ),
            cx.subscribe(
                &gap_input,
                |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::Submit(text) => this.type_gap(text, cx),
                    InputEvent::Cancel => this.show_numbers(true, cx),
                    InputEvent::Changed => {}
                },
            ),
            cx.subscribe(
                &name_px_input,
                |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::Submit(text) => this.type_name_px(text, cx),
                    InputEvent::Cancel => this.show_numbers(true, cx),
                    InputEvent::Changed => {}
                },
            ),
            cx.subscribe(
                &name_gap_input,
                |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::Submit(text) => this.type_name_gap(text, cx),
                    InputEvent::Cancel => this.show_numbers(true, cx),
                    InputEvent::Changed => {}
                },
            ),
            cx.subscribe(
                &hex_input,
                |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::Submit(text) => this.type_hex(text, cx),
                    InputEvent::Cancel => this.show_numbers(true, cx),
                    InputEvent::Changed => {}
                },
            ),
            // Leaving a number field takes what was typed.
            cx.on_blur(&name_px_input.focus_handle(cx), window, |this, _, cx| {
                let text = this.name_px_input.read(cx).text();
                this.type_name_px(&text, cx)
            }),
            cx.on_blur(&name_gap_input.focus_handle(cx), window, |this, _, cx| {
                let text = this.name_gap_input.read(cx).text();
                this.type_name_gap(&text, cx)
            }),
            cx.on_blur(&hex_input.focus_handle(cx), window, |this, _, cx| {
                let text = this.hex_input.read(cx).text();
                this.type_hex(&text, cx)
            }),
            cx.on_blur(&size_input.focus_handle(cx), window, |this, _, cx| {
                let text = this.size_input.read(cx).text();
                this.type_size(&text, cx)
            }),
            cx.on_blur(&gap_input.focus_handle(cx), window, |this, _, cx| {
                let text = this.gap_input.read(cx).text();
                this.type_gap(&text, cx)
            }),
            cx.observe_window_appearance(window, |_, _, cx| cx.notify()),
            // The font list and the prompt follow what is typed.
            cx.subscribe(
                &font_input,
                |this: &mut Self, _, event: &InputEvent, cx| match event {
                    // Enter takes the first match.
                    InputEvent::Submit(text) => {
                        if !text.trim().is_empty()
                            && let Some(font) = this.listed_fonts(cx).into_iter().next()
                        {
                            this.pick_font(font, cx);
                        }
                    }
                    InputEvent::Cancel => this.close_fonts(cx),
                    InputEvent::Changed => cx.notify(),
                },
            ),
            cx.subscribe(
                &concept_input,
                |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::Submit(_) => this.copy_ai_prompt(cx),
                    InputEvent::Cancel => this.close_ai_prompt(cx),
                    InputEvent::Changed => {
                        this.ai_prompt_copied = false;
                        cx.notify();
                    }
                },
            ),
            // Unregister the Spout sender before the process goes away.
            cx.on_app_quit(|this: &mut Self, _| {
                this.ingest.shutdown();
                async {}
            }),
        ];

        let status = saved
            .sources
            .iter()
            .map(|s| (s.id.clone(), SourceStatus::Checking))
            .collect();
        let mut sources = saved.sources;
        // Live state is never trusted from disk; it is refreshed right away.
        sources.iter_mut().for_each(|s| s.live = false);
        let adding = sources.is_empty();
        let start = Hsv {
            h: 0.92,
            s: 0.5,
            v: 1.0,
        };
        let hsv = Hsv::from_rgb(saved.layout.name_color.0, start);

        let mut editor = Self {
            sources,
            status,
            sort: saved.sort,
            layout: saved.layout,
            selected: None,
            theme_mode: saved.theme,
            adding,
            added_now: Vec::new(),
            input,
            input_error: None,
            renaming: None,
            rename_input,
            link_open: false,
            about_open: false,
            link_on_start: false,
            skip_guide: saved.skip_guide,
            close_prompt: false,
            soop_missing: false,
            soop_still_missing: false,
            update: None,
            updating: false,
            update_error: None,
            frame: None,
            frame_path: saved.frame,
            frame_error: None,
            fonts,
            font_open: false,
            font_input,
            name_px_input,
            name_gap_input,
            color_open: false,
            hsv,
            hex_input,
            color_drag: None,
            square_bounds: Rc::default(),
            hue_bounds: Rc::default(),
            ai_prompt_open: false,
            concept_input,
            ai_prompt_copied: false,
            hwnd: None,
            tray: None,
            show_requests: None,
            size_input,
            gap_input,
            receive: saved.receive,
            face_size: saved.face_size,
            sharpen: saved.sharpen,
            ignore: Ignore {
                pop_ups: saved.ignore_pop_ups,
                guests: saved.ignore_guests,
            },
            spout: saved.spout,
            output_state: None,
            regions: saved.regions,
            fixed: saved.fixed,
            faces: saved.faces,
            picker: None,
            previews: HashMap::new(),
            ingest_views: HashMap::new(),
            ingest: Ingest::new(),
            next_seq: saved.next_seq,
            client: SoopClient::new(),
            _subscriptions: subscriptions,
        };
        for (id, r) in &editor.regions {
            editor.ingest.set_region(id, Some(face_rect(*r)));
        }
        for id in &editor.fixed {
            editor.ingest.set_fixed(id, true);
        }
        for (id, faces) in &editor.faces {
            editor.ingest.set_kind(id, faces.kind());
        }
        editor.show_numbers(true, cx);
        editor.start_refresh_loop(cx);
        editor.start_preview_loop(cx);
        editor.check_soop(false, cx);
        editor.check_update(cx);
        editor.load_saved_frame(cx);
        editor
    }

    pub fn theme(&self, window: &Window) -> Theme {
        Theme::resolve(self.theme_mode, window.appearance())
    }

    pub fn status_of(&self, id: &str) -> &SourceStatus {
        self.status.get(id).unwrap_or(&SourceStatus::Checking)
    }

    // ---- persistence -------------------------------------------------------

    fn persist(&self) {
        let saved = Saved {
            sources: self.sources.clone(),
            sort: self.sort,
            layout: self.layout.clone(),
            theme: self.theme_mode,
            next_seq: self.next_seq,
            receive: self.receive,
            face_size: self.face_size,
            sharpen: self.sharpen,
            ignore_pop_ups: self.ignore.pop_ups,
            ignore_guests: self.ignore.guests,
            spout: self.spout,
            regions: self.regions.clone(),
            fixed: self.fixed.clone(),
            faces: self.faces.clone(),
            skip_guide: self.skip_guide,
            frame: self.frame_path.clone(),
        };
        if let Err(e) = state::save(&saved) {
            eprintln!("crewcam: failed to save state: {e}");
        }
    }

    /// Call after any user change: saves and re-renders.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.persist();
        self.sync_ingest(cx);
        // Auto size follows the slot count, so its number may have moved.
        self.show_numbers(false, cx);
        cx.notify();
    }

    // ---- video ingest ------------------------------------------------------

    /// Starts receiving every visible live source and stops the rest.
    fn sync_ingest(&mut self, cx: &mut Context<Self>) {
        let aspect = self.layout.aspect();
        let covered = {
            let display = order::sorted(&self.sources, self.sort);
            let air = order::on_air(&display);
            let names: Vec<&str> = air.iter().map(|s| s.name.as_str()).collect();
            self.placement(&names).covered
        };
        self.ingest.settings.set(
            aspect.w as f32 / aspect.h.max(1) as f32,
            self.face_size.face_height(),
            // Faces go where the frame leaves them visible.
            [covered.left, covered.top, covered.right, covered.bottom],
            self.ignore,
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

    /// Where `names`, in on-air order, go on the canvas, with room for the
    /// names outside the video and the frame around them.
    pub fn placement(&self, names: &[&str]) -> Placement {
        let around = Around {
            name_width: self.widest(names),
            frame: self.frame.as_ref().map(|f| f.output.info()),
        };
        arrange(&self.layout, names.len(), &around)
    }

    fn widest(&self, names: &[&str]) -> f32 {
        // Thicker strokes take a little more room.
        let px = self.layout.name_px * (1.0 + 2.0 * self.layout.name_weight.thicken());
        names.iter().map(|n| name_width(n, px)).fold(0.0, f32::max)
    }

    /// Hands the output the current canvas: every on-air slot whose video
    /// is being received, at its place in the layout.
    fn sync_output(&self, receiving: &[String]) {
        let Some(output) = self.ingest.output() else {
            return;
        };
        let (w, h) = CANVAS;
        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display);
        let names: Vec<&str> = air.iter().map(|s| s.name.as_str()).collect();
        let placed = self.placement(&names);
        let slots = air
            .iter()
            .zip(placed.slots)
            .filter(|(s, _)| receiving.contains(&s.id))
            .map(|(s, r)| OutputSlot {
                source: s.id.clone(),
                video: r.video,
                frame: r.frame,
                name: r.name,
                label: self.layout.names.then(|| s.name.clone()),
            })
            .collect();
        output.set_layout(OutputLayout {
            width: w as u32,
            height: h as u32,
            slots,
            shape: match self.layout.shape {
                SlotShape::Rect => Shape::Rect,
                SlotShape::Circle => Shape::Circle,
            },
            faceless: match self.layout.no_face {
                NoFace::Hide => Faceless::Hide,
                NoFace::Black => Faceless::Black,
            },
            sharpen: self.sharpen.amount(),
            label: LabelStyle {
                color: self.layout.name_color.0,
                font: self.layout.name_font.clone(),
                weight: self.layout.name_weight,
                size: self.layout.name_px,
            },
            align: placed.align,
            split: placed.split,
            frame: self.frame.as_ref().map(|f| f.output.clone()),
        });
        output.set_enabled(self.spout);
    }

    pub fn set_shape(&mut self, shape: SlotShape, cx: &mut Context<Self>) {
        self.layout.shape = shape;
        self.changed(cx);
    }

    pub fn set_names(&mut self, on: bool, cx: &mut Context<Self>) {
        self.layout.names = on;
        self.changed(cx);
    }

    pub fn set_name_pos(&mut self, pos: NamePos, cx: &mut Context<Self>) {
        self.layout.name_pos = pos;
        self.changed(cx);
    }

    pub fn set_name_side(&mut self, side: NameSide, cx: &mut Context<Self>) {
        self.layout.name_side = side;
        self.changed(cx);
    }

    fn set_name_px(&mut self, px: f32, cx: &mut Context<Self>) {
        self.layout.name_px = px.round().clamp(NAME_PX_RANGE.0, NAME_PX_RANGE.1);
        self.changed(cx);
    }

    pub fn nudge_name_px(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.set_name_px(self.layout.name_px + delta, cx);
    }

    fn type_name_px(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.name_px_input.read(cx).is_editing()
            && let Some(v) = parse_px(text)
        {
            self.set_name_px(v, cx);
        }
        self.show_numbers(true, cx);
    }

    fn set_name_gap(&mut self, gap: f32, cx: &mut Context<Self>) {
        self.layout.name_gap = gap.round().clamp(NAME_GAP_RANGE.0, NAME_GAP_RANGE.1);
        self.changed(cx);
    }

    pub fn nudge_name_gap(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.set_name_gap(self.layout.name_gap + delta, cx);
    }

    fn type_name_gap(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.name_gap_input.read(cx).is_editing()
            && let Some(v) = parse_px(text)
        {
            self.set_name_gap(v, cx);
        }
        self.show_numbers(true, cx);
    }

    // ---- name colour ---------------------------------------------------------

    pub fn set_name_color(&mut self, color: u32, cx: &mut Context<Self>) {
        self.layout.name_color = NameColor(color);
        self.hsv = Hsv::from_rgb(color, self.hsv);
        self.changed(cx);
    }

    /// 「직접 고르기」: opens or closes the picker.
    pub fn toggle_color(&mut self, cx: &mut Context<Self>) {
        self.color_open = !self.color_open;
        cx.notify();
    }

    fn type_hex(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.hex_input.read(cx).is_editing()
            && let Some(color) = parse_hex(text)
        {
            self.set_name_color(color, cx);
        }
        self.show_numbers(true, cx);
    }

    /// Starts dragging in `part` of the picker, at `pos`.
    pub fn color_down(&mut self, part: ColorDrag, pos: Point<Pixels>, cx: &mut Context<Self>) {
        self.color_drag = Some(part);
        self.color_move(pos, cx);
    }

    /// Follows a drag, also outside the part it started in.
    pub fn color_move(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(part) = self.color_drag else {
            return;
        };
        let bounds = match part {
            ColorDrag::Square => &self.square_bounds,
            ColorDrag::Hue => &self.hue_bounds,
        };
        let Some((x, y)) = point_in(bounds.get(), pos) else {
            return;
        };
        match part {
            ColorDrag::Square => (self.hsv.s, self.hsv.v) = (x, 1.0 - y),
            // The far end is red again, as the near one: stop just short.
            ColorDrag::Hue => self.hsv.h = x.min(0.999),
        }
        self.layout.name_color = NameColor(self.hsv.to_rgb());
        // Shown and sent right away; saved when let go.
        self.sync_ingest(cx);
        self.show_numbers(true, cx);
        cx.notify();
    }

    pub fn color_up(&mut self, cx: &mut Context<Self>) {
        if self.color_drag.take().is_some() {
            self.changed(cx);
        }
    }

    // ---- name font -----------------------------------------------------------

    pub fn set_name_weight(&mut self, weight: NameWeight, cx: &mut Context<Self>) {
        self.layout.name_weight = weight;
        self.changed(cx);
    }

    /// Opens the font list with its search focused, or closes it.
    pub fn toggle_fonts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.font_open {
            return self.close_fonts(cx);
        }
        self.font_open = true;
        self.font_input.update(cx, |i, cx| i.clear(cx));
        let focus = self.font_input.focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn close_fonts(&mut self, cx: &mut Context<Self>) {
        self.font_open = false;
        cx.notify();
    }

    /// Uses `font` (`None` for the default one) for names and closes the list.
    pub fn pick_font(&mut self, font: Option<SharedString>, cx: &mut Context<Self>) {
        self.layout.name_font = font.map(|f| f.to_string());
        self.font_open = false;
        self.changed(cx);
    }

    /// The font list: installed families whose name (or Korean name) contains
    /// what is typed in the search; all of them, after the default one
    /// (`None`), when nothing is.
    pub fn listed_fonts(&self, cx: &gpui::App) -> Vec<Option<SharedString>> {
        let query = self.font_input.read(cx).text().trim().to_lowercase();
        let default = query.is_empty().then_some(None);
        let found = self
            .fonts
            .iter()
            .filter(|f| font_matches(f, &query))
            .cloned()
            .map(Some);
        default.into_iter().chain(found).collect()
    }

    // ---- AI frame prompt ------------------------------------------------------

    pub fn open_ai_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ai_prompt_open = true;
        self.ai_prompt_copied = false;
        let focus = self.concept_input.focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub fn close_ai_prompt(&mut self, cx: &mut Context<Self>) {
        self.ai_prompt_open = false;
        cx.notify();
    }

    /// The prompt for the concept typed in, for slots and names as they are
    /// set now.
    pub fn ai_prompt(&self, cx: &gpui::App) -> String {
        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display);
        let names: Vec<&str> = air.iter().map(|s| s.name.as_str()).collect();
        frame::prompt(
            &self.concept_input.read(cx).text(),
            &self.layout,
            names.len(),
            self.widest(&names),
        )
    }

    pub fn copy_ai_prompt(&mut self, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.ai_prompt(cx)));
        self.ai_prompt_copied = true;
        cx.notify();
    }

    // ---- custom frame ----------------------------------------------------------

    /// Decodes the frame kept from last time.
    fn load_saved_frame(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.frame_path.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { frame::load(&path) })
                .await;
            this.update(cx, |this, cx| match result {
                Ok(f) => this.set_frame(f, cx),
                Err(e) => {
                    // Gone or broken: start without it.
                    eprintln!("crewcam: frame: {e}");
                    this.frame_path = None;
                    this.changed(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// 「PNG 불러오기」: asks for a PNG and uses it as the frame.
    pub fn pick_frame(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = frame::dir() else {
            self.frame_error = Some("저장 폴더를 찾지 못했어요".into());
            cx.notify();
            return;
        };
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("프레임으로 쓰기".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(src) = paths.into_iter().next() else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { frame::import(&src, &dir) })
                .await;
            this.update(cx, |this, cx| match result {
                Ok(f) => this.set_frame(f, cx),
                Err(e) => {
                    this.frame_error = Some(e);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn set_frame(&mut self, f: LoadedFrame, cx: &mut Context<Self>) {
        self.frame_path = Some(f.path.clone());
        self.frame_error = None;
        if let Some(old) = self.frame.replace(f) {
            old.images().for_each(|i| cx.drop_image(i, None));
        }
        self.changed(cx);
    }

    /// 「없애기」: back to plain slots.
    pub fn clear_frame(&mut self, cx: &mut Context<Self>) {
        if let Some(old) = self.frame.take() {
            old.images().for_each(|i| cx.drop_image(i, None));
        }
        self.frame_path = None;
        self.frame_error = None;
        if let Some(dir) = frame::dir() {
            frame::remove_all(&dir);
        }
        self.changed(cx);
    }

    pub fn set_no_face(&mut self, no_face: NoFace, cx: &mut Context<Self>) {
        self.layout.no_face = no_face;
        self.changed(cx);
    }

    // ---- priority region ------------------------------------------------------

    /// Opens the region picker for `id` and captures a frame to draw on.
    pub fn open_picker(&mut self, id: &str, cx: &mut Context<Self>) {
        self.close_picker(cx);
        let error = (!self.ingest.request_snapshot(id))
            .then(|| SharedString::from("영상을 받는 중일 때만 고를 수 있어요."));
        self.picker = Some(Picker {
            id: id.to_string(),
            view: None,
            error,
            drag: None,
            bounds: Rc::default(),
        });
        cx.notify();
    }

    /// Captures a new frame in the open picker.
    pub fn recapture(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = &self.picker {
            let id = p.id.clone();
            self.open_picker(&id, cx);
        }
    }

    pub fn close_picker(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.picker.take().and_then(|p| p.view) {
            cx.drop_image(view.image, None);
        }
        cx.notify();
    }

    pub fn region(&self, id: &str) -> Option<[f32; 4]> {
        self.regions.get(id).copied()
    }

    /// Pointer position over the picker frame, normalized and kept inside it.
    fn frame_point(&self, pos: Point<Pixels>) -> Option<(f32, f32)> {
        point_in(self.picker.as_ref()?.bounds.get(), pos)
    }

    pub fn region_down(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(p) = self.frame_point(pos) else {
            return;
        };
        if let Some(picker) = &mut self.picker {
            picker.drag = Some((p, p));
        }
        cx.notify();
    }

    pub fn region_move(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(p) = self.frame_point(pos) else {
            return;
        };
        if let Some((_, end)) = self.picker.as_mut().and_then(|pk| pk.drag.as_mut()) {
            *end = p;
            cx.notify();
        }
    }

    /// Ends a drag: a box big enough becomes the source's priority region.
    /// A click on a found face makes a region around that face instead.
    pub fn region_up(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let end = self.frame_point(pos);
        let Some(picker) = &mut self.picker else {
            return;
        };
        let Some((a, last)) = picker.drag.take() else {
            return;
        };
        let b = end.unwrap_or(last);
        let rect = [
            a.0.min(b.0),
            a.1.min(b.1),
            (a.0 - b.0).abs(),
            (a.1 - b.1).abs(),
        ];
        let id = picker.id.clone();
        let clicked = picker.view.as_ref().and_then(|v| {
            v.faces
                .iter()
                .find(|f| (f.x..=f.x + f.w).contains(&b.0) && (f.y..=f.y + f.h).contains(&b.1))
        });
        let rect = if rect[2] >= 0.03 && rect[3] >= 0.03 {
            rect
        } else if let Some(face) = clicked {
            around_face(*face)
        } else {
            cx.notify();
            return;
        };
        self.regions.insert(id.clone(), rect);
        self.ingest.set_region(&id, Some(face_rect(rect)));
        self.changed(cx);
    }

    pub fn clear_region(&mut self, id: &str, cx: &mut Context<Self>) {
        self.regions.remove(id);
        self.ingest.set_region(id, None);
        self.fixed.remove(id);
        self.ingest.set_fixed(id, false);
        self.changed(cx);
    }

    /// Kind of faces looked for in `id`.
    pub fn faces(&self, id: &str) -> Faces {
        self.faces.get(id).copied().unwrap_or_default()
    }

    /// Looks for real faces, VTuber avatars or both in `id`, and captures
    /// the picker again so its boxes show what is found now.
    pub fn set_faces(&mut self, id: &str, faces: Faces, cx: &mut Context<Self>) {
        if faces == Faces::default() {
            self.faces.remove(id);
        } else {
            self.faces.insert(id.to_string(), faces);
        }
        self.ingest.set_kind(id, faces.kind());
        if self.picker.as_ref().is_some_and(|p| p.id == id) {
            self.recapture(cx);
        }
        self.changed(cx);
    }

    /// Whether the region of `id` is shown while no face is found in it.
    pub fn is_fixed(&self, id: &str) -> bool {
        self.fixed.contains(id)
    }

    /// Turns showing the region of `id` while no face is found on or off.
    pub fn toggle_fixed(&mut self, id: &str, cx: &mut Context<Self>) {
        let on = !self.fixed.remove(id);
        if on {
            self.fixed.insert(id.to_string());
        }
        self.ingest.set_fixed(id, on);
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
        });
        true
    }

    pub fn set_face_size(&mut self, size: FaceSize, cx: &mut Context<Self>) {
        self.face_size = size;
        self.changed(cx);
    }

    pub fn set_ignore(&mut self, ignore: Ignore, cx: &mut Context<Self>) {
        self.ignore = ignore;
        self.changed(cx);
    }

    pub fn set_sharpen(&mut self, sharpen: Sharpen, cx: &mut Context<Self>) {
        self.sharpen = sharpen;
        self.changed(cx);
    }

    /// How many times `id` is enlarged on the output (above 1 is softer than
    /// the broadcast), while it is on air.
    pub fn zoom(&self, id: &str) -> Option<f32> {
        self.ingest.output()?.zoom(id)
    }

    /// The most any source on air is enlarged.
    pub fn max_zoom(&self) -> Option<f32> {
        self.sources
            .iter()
            .filter_map(|s| self.zoom(&s.id))
            .max_by(f32::total_cmp)
    }

    pub fn ingest_view(&self, id: &str) -> Option<&IngestView> {
        self.ingest_views.get(id)
    }

    /// Received, but left out of the output because no face is in view.
    pub fn faceless(&self, id: &str) -> bool {
        self.ingest_view(id).is_some_and(|v| {
            v.state == IngestState::Receiving
                && matches!(v.stats.face, FaceState::Starting | FaceState::NotFound)
        })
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
                    this.poll_desktop(cx);
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    // ---- window, tray and quitting ------------------------------------------

    /// Hooks up the native window, the tray icon and requests from a
    /// second start of crewcam.
    pub fn attach_desktop(
        &mut self,
        hwnd: Option<isize>,
        tray: Option<Tray>,
        show_requests: desktop::ShowRequests,
    ) {
        self.hwnd = hwnd;
        self.tray = tray;
        self.show_requests = Some(show_requests);
    }

    /// Whether the window can go to the tray (and come back from it).
    pub fn has_tray(&self) -> bool {
        self.tray.is_some() && self.hwnd.is_some()
    }

    /// The window's close button: always asks whether to hide to the tray
    /// or quit. Without a tray icon there is nowhere to hide, so it quits.
    /// True lets the window (and crewcam) close.
    pub fn should_close(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.has_tray() {
            self.stop_everything();
            return true;
        }
        self.close_prompt = true;
        cx.notify();
        false
    }

    /// Hides the window; receiving and sending go on.
    pub fn hide_to_tray(&mut self, cx: &mut Context<Self>) {
        self.close_prompt = false;
        if let Some(h) = self.hwnd {
            desktop::hide(h);
        }
        cx.notify();
    }

    /// Stops receiving and sending, then exits.
    pub fn quit(&mut self, cx: &mut Context<Self>) {
        self.close_prompt = false;
        self.persist();
        self.stop_everything();
        cx.quit();
    }

    /// Ends the workers and unregisters the Spout sender right away, so
    /// receivers drop it even if the process is slow to exit.
    fn stop_everything(&mut self) {
        self.ingest.sync(&[]);
        self.ingest.shutdown();
    }

    pub fn cancel_close(&mut self, cx: &mut Context<Self>) {
        self.close_prompt = false;
        cx.notify();
    }

    pub fn show_window(&mut self) {
        if let Some(h) = self.hwnd {
            desktop::show(h);
        }
    }

    /// Acts on the tray icon and on a second start asking for the window.
    fn poll_desktop(&mut self, cx: &mut Context<Self>) {
        if self.show_requests.as_ref().is_some_and(|s| s.take()) {
            self.show_window();
        }
        match self.tray.as_ref().and_then(Tray::poll) {
            Some(TrayAction::Open) => self.show_window(),
            Some(TrayAction::Quit) => self.quit(cx),
            None => {}
        }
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

        if let Some(s) = self.sources.iter().find(|s| s.id == station.id) {
            self.input_error = Some(format!("「{}」은 이미 추가돼 있어요", s.name).into());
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
            renamed: false,
        });
        self.next_seq += 1;
        self.status
            .insert(station.id.clone(), SourceStatus::Checking);
        self.selected = Some(station.id.clone());
        self.added_now.push(station.id.clone());
        self.changed(cx);
        self.lookup(station.id, true, cx);
    }

    /// Opens the add-a-source dialog with its field focused.
    pub fn open_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.adding = true;
        self.added_now.clear();
        self.input_error = None;
        let focus = self.input.focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub fn close_add(&mut self, cx: &mut Context<Self>) {
        self.adding = false;
        self.input_error = None;
        self.input.update(cx, |input, cx| input.clear(cx));
        cx.notify();
    }

    // ---- renaming -------------------------------------------------------------

    pub fn start_rename(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.sources.iter().find(|s| s.id == id) else {
            return;
        };
        let name = s.name.clone();
        self.renaming = Some(id.to_string());
        self.rename_input
            .update(cx, |input, cx| input.set_text(name, cx));
        let focus = self.rename_input.focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Saves the new name; an empty one goes back to the SOOP nickname.
    pub fn finish_rename(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(id) = self.renaming.take() else {
            return;
        };
        let name = text.trim().to_string();
        if let Some(s) = self.sources.iter_mut().find(|s| s.id == id) {
            if name.is_empty() {
                s.renamed = false;
                s.name = s.id.clone();
                self.lookup(id, false, cx);
            } else {
                s.renamed = true;
                s.name = name;
            }
        }
        self.changed(cx);
    }

    pub fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        self.renaming = None;
        cx.notify();
    }

    // ---- start / stop -----------------------------------------------------------

    /// Starts receiving and sending over Spout2, with the how-to unless turned off.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        self.receive = true;
        self.spout = true;
        if !self.skip_guide {
            self.link_open = true;
            self.link_on_start = true;
        }
        self.changed(cx);
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.receive = false;
        self.spout = false;
        self.changed(cx);
    }

    /// Starts SOOP Live off the UI thread if it is installed but not
    /// running, and opens the install guide if it is not installed. `again`
    /// is the guide's 「다시 확인」: found closes the guide, not found says so.
    pub fn check_soop(&mut self, again: bool, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let missing = cx
                .background_executor()
                .spawn(async { !soop_ready() })
                .await;
            this.update(cx, |this, cx| {
                this.soop_missing = missing;
                this.soop_still_missing = again && missing;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Asks GitHub for a newer release off the UI thread; offers it if
    /// there is one. Failures (offline, rate limit) are only logged.
    fn check_update(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async { update::newer() })
                .await;
            match found {
                Ok(Some(release)) => {
                    this.update(cx, |this, cx| {
                        this.update = Some(release);
                        cx.notify();
                    })
                    .ok();
                }
                Ok(None) => {}
                Err(e) => eprintln!("update check: {e}"),
            }
        })
        .detach();
    }

    /// 「업데이트」: installs the new version and quits, or for a copy not
    /// installed by Setup opens the release page.
    pub fn start_update(&mut self, cx: &mut Context<Self>) {
        let Some(release) = self.update.clone() else {
            return;
        };
        if !update::installed() {
            cx.open_url(&release.page);
            self.update = None;
            cx.notify();
            return;
        }
        self.updating = true;
        self.update_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { update::install(&release) })
                .await;
            this.update(cx, |this, cx| match result {
                // Setup is running: get out of its way.
                Ok(()) => this.quit(cx),
                Err(e) => {
                    this.updating = false;
                    this.update_error = Some(e);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn dismiss_update(&mut self, cx: &mut Context<Self>) {
        if !self.updating {
            self.update = None;
            self.update_error = None;
            cx.notify();
        }
    }

    pub fn close_soop_guide(&mut self, cx: &mut Context<Self>) {
        self.soop_missing = false;
        cx.notify();
    }

    pub fn open_soop_site(&mut self, cx: &mut Context<Self>) {
        cx.open_url(crewcam_source_soop::launcher::INSTALL_URL);
    }

    /// Opens the 「연동하기」 dialog from its button.
    pub fn open_link(&mut self, cx: &mut Context<Self>) {
        self.link_open = true;
        self.link_on_start = false;
        cx.notify();
    }

    pub fn close_link(&mut self, cx: &mut Context<Self>) {
        self.link_open = false;
        cx.notify();
    }

    pub fn show_about(&mut self, on: bool, cx: &mut Context<Self>) {
        self.about_open = on;
        cx.notify();
    }

    pub fn toggle_skip_guide(&mut self, cx: &mut Context<Self>) {
        self.skip_guide = !self.skip_guide;
        self.changed(cx);
    }

    pub fn remove_source(&mut self, id: &str, cx: &mut Context<Self>) {
        self.sources.retain(|s| s.id != id);
        self.status.remove(id);
        self.regions.remove(id);
        self.ingest.set_region(id, None);
        self.fixed.remove(id);
        self.ingest.set_fixed(id, false);
        self.faces.remove(id);
        self.ingest.set_kind(id, Faces::default().kind());
        if self.renaming.as_deref() == Some(id) {
            self.renaming = None;
        }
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
                if let Some(nick) = st.nickname
                    && !self.sources[ix].renamed
                {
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

    pub fn select(&mut self, id: &str, cx: &mut Context<Self>) {
        self.selected = Some(id.to_string());
        cx.notify();
    }

    pub fn set_kind(&mut self, kind: LayoutKind, cx: &mut Context<Self>) {
        self.layout.kind = kind;
        self.changed(cx);
    }

    pub fn set_aspect(&mut self, aspect: Aspect, cx: &mut Context<Self>) {
        self.layout.aspect = aspect;
        self.changed(cx);
    }

    /// Slot width the preview shows right now (auto picks it from the count).
    pub fn shown_slot_size(&self) -> f32 {
        if !self.layout.auto_size {
            return self.layout.slot_size;
        }
        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display);
        let mut names: Vec<&str> = air.iter().map(|s| s.name.as_str()).collect();
        if names.is_empty() {
            names.push("");
        }
        self.placement(&names)
            .slots
            .first()
            .map_or(self.layout.slot_size, |s| s.video.w)
    }

    pub fn set_auto_size(&mut self, on: bool, cx: &mut Context<Self>) {
        if !on {
            // Carry on from the size auto had picked.
            self.layout.slot_size = self
                .shown_slot_size()
                .round()
                .clamp(SLOT_SIZE_RANGE.0, SLOT_SIZE_RANGE.1);
        }
        self.layout.auto_size = on;
        self.changed(cx);
    }

    fn set_slot_size(&mut self, size: f32, cx: &mut Context<Self>) {
        self.layout.slot_size = size.round().clamp(SLOT_SIZE_RANGE.0, SLOT_SIZE_RANGE.1);
        self.layout.auto_size = false;
        self.changed(cx);
    }

    /// −/+ step by 10px from what is shown, also when auto had picked it.
    pub fn nudge_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        let next = ((self.shown_slot_size() + delta) / 10.0).round() * 10.0;
        self.set_slot_size(next, cx);
    }

    fn type_size(&mut self, text: &str, cx: &mut Context<Self>) {
        // Leaving the field without typing keeps auto as it is.
        if self.size_input.read(cx).is_editing()
            && let Some(v) = parse_px(text)
        {
            self.set_slot_size(v, cx);
        }
        self.show_numbers(true, cx);
    }

    fn set_gap(&mut self, gap: f32, cx: &mut Context<Self>) {
        self.layout.gap = gap.round().clamp(GAP_RANGE.0, GAP_RANGE.1);
        self.changed(cx);
    }

    /// −/+ step by 4px.
    pub fn nudge_gap(&mut self, delta: f32, cx: &mut Context<Self>) {
        let next = ((self.layout.gap + delta) / 4.0).round() * 4.0;
        self.set_gap(next, cx);
    }

    fn type_gap(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.gap_input.read(cx).is_editing()
            && let Some(v) = parse_px(text)
        {
            self.set_gap(v, cx);
        }
        self.show_numbers(true, cx);
    }

    /// Puts the current sizes, distances and name colour in their fields. Without `force`,
    /// a field being typed in is left alone.
    pub fn show_numbers(&mut self, force: bool, cx: &mut Context<Self>) {
        let size = format!("{:.0}", self.shown_slot_size());
        let gap = format!("{:.0}", self.layout.gap);
        let name_px = format!("{:.0}", self.layout.name_px);
        let name_gap = format!("{:.0}", self.layout.name_gap);
        let hex = format!("#{:06X}", self.layout.name_color.0);
        for (input, text) in [
            (&self.size_input, size),
            (&self.gap_input, gap),
            (&self.name_px_input, name_px),
            (&self.name_gap_input, name_gap),
            (&self.hex_input, hex),
        ] {
            input.update(cx, |i, cx| {
                if (force || !i.is_editing()) && i.text() != text {
                    i.show(text, cx);
                }
            });
        }
    }

    pub fn toggle_visible(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(s) = self.sources.iter_mut().find(|s| s.id == id) {
            s.visible = !s.visible;
        }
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

/// `pos` within `bounds`, 0 to 1 both ways and kept inside.
fn point_in(bounds: Bounds<Pixels>, pos: Point<Pixels>) -> Option<(f32, f32)> {
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    if w < 1.0 || h < 1.0 {
        return None;
    }
    Some((
        (f32::from(pos.x - bounds.origin.x) / w).clamp(0.0, 1.0),
        (f32::from(pos.y - bounds.origin.y) / h).clamp(0.0, 1.0),
    ))
}

/// A number typed in a field; a trailing "px" and spaces are fine.
fn parse_px(text: &str) -> Option<f32> {
    let t = text.trim().trim_end_matches("px").trim();
    t.parse::<f32>().ok().filter(|v| v.is_finite())
}

fn face_rect([x, y, w, h]: [f32; 4]) -> FaceRect {
    FaceRect { x, y, w, h }
}

/// A priority region for a clicked face: room for the head moving about and
/// the shoulders below, kept inside the frame.
fn around_face(face: FaceRect) -> [f32; 4] {
    let (cx, cy) = face.center();
    let w = (face.w * 3.0).min(1.0);
    let h = (face.h * 3.5).min(1.0);
    // Two fifths above the face centre, the rest below it.
    let x = (cx - w / 2.0).clamp(0.0, 1.0 - w);
    let y = (cy - h * 0.4).clamp(0.0, 1.0 - h);
    [x, y, w, h]
}

#[cfg(test)]
mod tests {
    use super::{FaceRect, around_face, font_label, font_matches, font_order, parse_px};

    #[test]
    fn fonts_are_found_by_either_name() {
        for family in ["Gulim", "굴림"] {
            assert_eq!(font_label(family), "굴림");
            assert!(font_matches(family, "gul") && font_matches(family, "굴"));
        }
        assert!(font_matches("Arial", "") && !font_matches("Arial", "굴"));
        let mut list = ["Arial", "굴림", "Malgun Gothic", "궁서"];
        list.sort_by_key(|f| font_order(f));
        assert_eq!(list, ["굴림", "궁서", "Malgun Gothic", "Arial"]);
    }

    #[test]
    fn a_clicked_face_gets_a_region_with_room_around_it() {
        let face = FaceRect {
            x: 0.45,
            y: 0.2,
            w: 0.1,
            h: 0.1,
        };
        let [x, y, w, h] = around_face(face);
        assert!((w - 0.3).abs() < 1e-6 && (h - 0.35).abs() < 1e-6);
        assert!(
            x < face.x && x + w > face.x + face.w,
            "covers the face across"
        );
        assert!(
            y < face.y && y + h > face.y + face.h * 2.0,
            "and the shoulders"
        );
        // Near an edge it slides in instead of leaving the frame.
        let [x, y, w, h] = around_face(FaceRect {
            x: 0.95,
            y: 0.9,
            ..face
        });
        assert!(x >= 0.0 && x + w <= 1.0 + 1e-6 && y + h <= 1.0 + 1e-6);
    }

    #[test]
    fn typed_numbers() {
        assert_eq!(parse_px(" 260 "), Some(260.0));
        assert_eq!(parse_px("180px"), Some(180.0));
        assert_eq!(parse_px("abc"), None);
        assert_eq!(parse_px(""), None);
    }
}
