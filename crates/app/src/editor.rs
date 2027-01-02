//! Editor state: sources, their live status, the slot layout and settings.

use crate::{
    assets::Icon,
    color::{Hsv, parse_hex},
    cutout::Cutouts,
    desktop::{self, Tray, TrayAction},
    frame::{self, LoadedFrame},
    gallery::{self, LoadedPicture, Own, Pick, Shelf, Source as MadeFrom},
    ingest::{FaceState, Ingest, IngestState, Stats, local_time},
    lights::Lights,
    names::Names,
    prompts::{self, Ai},
    state::{self, FaceSize, Faces, Saved, Voice},
    text_input::{InputEvent, TextInput},
    theme::{Theme, ThemeMode},
    update,
};
use crewcam_art::{EffectPreset, Fit, FramePreset, Scene};
use crewcam_decode::PreviewFrame;
use crewcam_discord::{Discord, Member, Status as DiscordStatus};
use crewcam_face::{Ignore, Rect as FaceRect};
use crewcam_layout::{
    Around, Aspect, CANVAS, FrameInfo, LayoutKind, LightStyle, LightStyles, MAX_SLOTS, Motion,
    NAME_PX_RANGE, NameColor, NamePos, NameWeight, NoFace, Placement, SLOT_SIZE_RANGE, SlotLayout,
    SlotShape, arrange, name_length, name_px_auto, name_px_max,
    order::{self, DropAction, SortMode, Source},
    size_max,
};
use crewcam_output::{
    Faceless, LabelStyle, Layout as OutputLayout, Light, LightView, OutputState, Painter, Shape,
    Slot as OutputSlot,
};
use crewcam_source_soop::{Broadcast, LookupError, SoopClient, parse_station};
use gpui::{
    Bounds, ClipboardItem, Context, Entity, FocusHandle, Focusable, PathPromptOptions, Pixels,
    Point, RenderImage, SharedString, Subscription, Window, prelude::*,
};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

/// [`name_px_max`] or [`name_px_auto`].
type PickNamePx = fn(&SlotLayout, usize, Option<FrameInfo>, &dyn Fn(f32) -> f32) -> f32;

/// How often live status is refreshed.
pub const REFRESH_EVERY: Duration = Duration::from_secs(30);
/// How often previews are picked up from the ingest workers.
const PREVIEW_POLL: Duration = Duration::from_millis(16);

/// Where the Discord connection goes. Debug builds can be pointed at a
/// stand-in (`cargo run -p crewcam-discord --example fake_discord`).
fn discord_config() -> crewcam_discord::Config {
    let mut config = crewcam_discord::Config::new(state::dir().map(|d| d.join("discord.token")));
    if cfg!(debug_assertions) {
        let var = |key| std::env::var(key).ok();
        config.pipe = var("CREWCAM_DISCORD_PIPE").unwrap_or(config.pipe);
        config.token_url = var("CREWCAM_DISCORD_TOKEN_URL").unwrap_or(config.token_url);
    }
    config
}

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

/// Where copies of the user's frames and pictures go.
fn frames_dir() -> Option<PathBuf> {
    state::dir().map(|d| d.join("frames"))
}

fn pictures_dir() -> Option<PathBuf> {
    state::dir().map(|d| d.join("pictures"))
}

fn effects_dir() -> Option<PathBuf> {
    state::dir().map(|d| d.join("effects"))
}

fn remove_copy(path: &PathBuf) {
    if let Err(e) = std::fs::remove_file(path) {
        eprintln!("crewcam: {}: {e}", path.display());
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
    /// Faces found in the frame, normalized, once it was searched.
    pub faces: Option<Vec<FaceRect>>,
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

/// What the tools in the top bar (and the small buttons) set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tool {
    Layout,
    Name,
    Frame,
    Face,
    Discord,
    Order,
    More,
}

/// The colours there are to choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paint {
    Name,
    Outline,
    Light,
}

/// What an open panel is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Show {
    Tool(Tool),
    /// One broadcaster, by id.
    Person(String),
}

/// What a panel opens next to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Spot {
    /// The button of a tool.
    Tool(Tool),
    /// A broadcaster in the row at the bottom.
    Chip(String),
    /// A slot in the preview.
    Slot(String),
    /// What else the tour points at: the field for the first broadcaster, and
    /// the buttons for more, for connecting and for starting.
    Welcome,
    Add,
    Link,
    Start,
}

/// The small settings panel next to what was pressed; one at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Panel {
    pub show: Show,
    pub at: Spot,
}

pub struct Editor {
    pub sources: Vec<Source>,
    pub status: HashMap<String, SourceStatus>,
    pub sort: SortMode,
    pub layout: SlotLayout,
    pub panel: Option<Panel>,
    /// Where buttons and chips were last drawn, for panels to open next to.
    pub spots: Rc<RefCell<HashMap<Spot, Bounds<Pixels>>>>,
    /// Turns of the wheel over the preview that are not a whole step yet.
    pub wheel: f32,
    /// Has the focus when no field does.
    pub focus: FocusHandle,
    pub theme_mode: ThemeMode,
    pub input: Entity<TextInput>,
    pub input_error: Option<SharedString>,
    /// The add-a-source dialog is open.
    pub adding: bool,
    /// Sources added since the dialog opened, listed in it.
    pub added_now: Vec<String>,
    /// Source whose panel is open, and the name field in it.
    pub renaming: Option<String>,
    pub rename_input: Entity<TextInput>,
    /// The 「연동하기」 dialog (how to receive the output) is open.
    pub link_open: bool,
    /// It shows the browser source rather than Spout2.
    pub link_browser: bool,
    /// The browser source's address was just copied.
    pub link_copied: bool,
    /// Programs showing the browser source, and what keeps it from working.
    pub browser_view: (usize, Option<String>),
    /// The license notice is open.
    pub about_open: bool,
    /// The step of the tour being shown, and whether it was seen before.
    pub tour: Option<usize>,
    toured: bool,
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
    /// Laid over every slot.
    pub frames: Shelf<FramePreset, LoadedFrame>,
    /// Shown in slots without a face, if the layout says a picture.
    pub scenes: Shelf<Scene, LoadedPicture>,
    /// Names as the preview shows them.
    pub names: Names,
    /// The user's effects in use; `None` while loading.
    /// Cuts slots in the preview to the shape of the frame.
    pub cutouts: Cutouts,
    kept: HashMap<Pick<EffectPreset>, Option<LoadedPicture>>,
    /// Installed font families, for the name font.
    pub fonts: Vec<SharedString>,
    /// The font list is open, and the search in it.
    pub font_open: bool,
    /// The list of movements is open.
    pub motion_open: bool,
    pub font_input: Entity<TextInput>,
    /// Name size and distance fields.
    pub name_px_input: Entity<TextInput>,
    /// Across and down.
    pub name_gap_inputs: [Entity<TextInput>; 2],
    /// Which colour of names is being chosen.
    pub style_open: Option<Paint>,
    /// The custom colour picker: what it is open for, its handles, its
    /// `#RRGGBB` field, the part being dragged and where the parts were drawn.
    pub picking: Option<Paint>,
    pub hsv: Hsv,
    pub hex_input: Entity<TextInput>,
    pub color_drag: Option<ColorDrag>,
    pub square_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub hue_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// 「AI 프롬프트 생성」 open for this, its concept field, and whether it was
    /// just copied.
    pub ai_prompt_open: Option<Ai>,
    /// What the concept typed in is for.
    ai_prompt_last: Option<Ai>,
    pub concept_input: Entity<TextInput>,
    pub ai_prompt_copied: bool,
    /// Native window handle, for hiding to the tray and back.
    hwnd: Option<isize>,
    tray: Option<Tray>,
    /// A second start of crewcam asked for this window.
    show_requests: Option<desktop::ShowRequests>,
    /// Slot size and gap fields.
    pub size_input: Entity<TextInput>,
    /// Most slots next to each other and on top of each other.
    pub most_inputs: [Entity<TextInput>; 2],
    /// Between slots, along X and Y.
    pub gap_inputs: [Entity<TextInput>; 2],
    pub face_size_input: Entity<TextInput>,
    /// Receive video for live sources.
    pub receive: bool,
    pub face_size: FaceSize,
    /// Don't switch to faces that popped up or are someone else's.
    pub ignore_others: bool,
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
    /// What slots of those speaking on Discord are lit with.
    pub effects: LightStyles,
    /// Pictures to show on them, crewcam's and the user's, and those in use.
    pub effect_thumbs: Vec<Arc<RenderImage>>,
    pub own_effects: Vec<Own>,
    pub effects_on: Vec<Pick<EffectPreset>>,
    pub effect_error: Option<String>,
    pub light_color: u32,
    /// How those slots move.
    pub motion: Motion,
    pub lights: Lights,
    /// Device pixels per canvas pixel in the preview, and per pixel.
    pub scales: Cell<(f32, f32)>,
    /// The colour of empty slots there.
    pub slot_color: Cell<u32>,
    discord: Discord,
    /// What the Discord connection last reported.
    pub voice: crewcam_discord::Snapshot,
    /// The user's Discord application, and the field for it.
    pub discord_app: Option<String>,
    pub discord_input: Entity<TextInput>,
    pub discord_error: Option<SharedString>,
    /// The Discord dialog is open, and the source being matched in it.
    pub discord_open: bool,
    pub matching: Option<String>,
    /// Who the user said the broadcasters are.
    voices: HashMap<String, Voice>,
    /// Sources speaking now.
    speaking: HashSet<String>,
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
        let rename_input = cx.new(|cx| TextInput::new("비우면 SOOP 닉네임", theme, cx));
        let number = |unit: &'static str, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut input = TextInput::new("", theme, cx);
                input.compact = true;
                input.unit = unit.into();
                input
            })
        };
        let (size_input, face_size_input) = (number("px", cx), number("%", cx));
        let gap_inputs = [number("px", cx), number("px", cx)];
        let most_inputs = [number("명", cx), number("명", cx)];
        let name_px_input = number("px", cx);
        let name_gap_inputs = [number("px", cx), number("px", cx)];
        let hex_input = number("", cx);
        let font_input = cx.new(|cx| {
            let mut input = TextInput::new("폰트 이름으로 찾기", theme, cx);
            input.leading = Some(Icon::Search);
            input.compact = true;
            input
        });
        let concept_input = cx.new(|cx| TextInput::new("", theme, cx));
        let discord_input = cx.new(|cx| TextInput::new("Client ID (숫자)", theme, cx));
        let mut fonts: Vec<SharedString> = cx
            .text_system()
            .all_font_names()
            .into_iter()
            .filter(|f| !f.starts_with('@') && !f.starts_with('.'))
            .map(SharedString::from)
            .collect();
        fonts.sort_by_key(|f| font_order(f));
        fonts.dedup();

        let mut subscriptions = vec![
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
                    InputEvent::Submit(_) => this.take_name(cx),
                    InputEvent::Cancel => this.cancel_field(cx),
                    InputEvent::Changed => {}
                },
            ),
            cx.subscribe(
                &size_input,
                |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::Submit(text) => this.type_size(text, cx),
                    InputEvent::Cancel => this.cancel_field(cx),
                    InputEvent::Changed => {}
                },
            ),
            cx.subscribe(
                &face_size_input,
                |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::Submit(text) => this.type_face_size(text, cx),
                    InputEvent::Cancel => this.cancel_field(cx),
                    InputEvent::Changed => {}
                },
            ),
            cx.subscribe(
                &name_px_input,
                |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::Submit(text) => this.type_name_px(text, cx),
                    InputEvent::Cancel => this.cancel_field(cx),
                    InputEvent::Changed => {}
                },
            ),
            cx.subscribe(
                &hex_input,
                |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::Submit(text) => this.type_hex(text, cx),
                    InputEvent::Cancel => this.cancel_field(cx),
                    InputEvent::Changed => {}
                },
            ),
            // Leaving a field takes what was typed.
            cx.on_blur(&rename_input.focus_handle(cx), window, |this, _, cx| {
                this.take_name(cx)
            }),
            cx.on_blur(&name_px_input.focus_handle(cx), window, |this, _, cx| {
                let text = this.name_px_input.read(cx).text();
                this.type_name_px(&text, cx)
            }),
            cx.on_blur(&hex_input.focus_handle(cx), window, |this, _, cx| {
                let text = this.hex_input.read(cx).text();
                this.type_hex(&text, cx)
            }),
            cx.on_blur(&size_input.focus_handle(cx), window, |this, _, cx| {
                let text = this.size_input.read(cx).text();
                this.type_size(&text, cx)
            }),
            cx.on_blur(&face_size_input.focus_handle(cx), window, |this, _, cx| {
                let text = this.face_size_input.read(cx).text();
                this.type_face_size(&text, cx)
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
            cx.subscribe(
                &discord_input,
                |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::Submit(_) => this.connect_discord(cx),
                    InputEvent::Cancel => this.close_discord(cx),
                    InputEvent::Changed => {
                        this.discord_error = None;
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
        for (axis, input) in most_inputs.iter().enumerate() {
            subscriptions.push(cx.subscribe(
                input,
                move |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::Submit(text) => this.type_most(axis, text, cx),
                    InputEvent::Cancel => this.cancel_field(cx),
                    InputEvent::Changed => {}
                },
            ));
            let handle = input.focus_handle(cx);
            subscriptions.push(cx.on_blur(&handle, window, move |this, _, cx| {
                let text = this.most_inputs[axis].read(cx).text();
                this.type_most(axis, &text, cx)
            }));
        }
        for (axis, input) in gap_inputs.iter().enumerate() {
            subscriptions.push(cx.subscribe(
                input,
                move |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::Submit(text) => this.type_gap(axis, text, cx),
                    InputEvent::Cancel => this.cancel_field(cx),
                    InputEvent::Changed => {}
                },
            ));
            let handle = input.focus_handle(cx);
            subscriptions.push(cx.on_blur(&handle, window, move |this, _, cx| {
                let text = this.gap_inputs[axis].read(cx).text();
                this.type_gap(axis, &text, cx)
            }));
        }
        for (axis, input) in name_gap_inputs.iter().enumerate() {
            subscriptions.push(cx.subscribe(
                input,
                move |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::Submit(text) => this.type_name_gap(axis, text, cx),
                    InputEvent::Cancel => this.cancel_field(cx),
                    InputEvent::Changed => {}
                },
            ));
            let handle = input.focus_handle(cx);
            subscriptions.push(cx.on_blur(&handle, window, move |this, _, cx| {
                let text = this.name_gap_inputs[axis].read(cx).text();
                this.type_name_gap(axis, &text, cx)
            }));
        }

        let status = saved
            .sources
            .iter()
            .map(|s| (s.id.clone(), SourceStatus::Checking))
            .collect();
        let mut sources = saved.sources;
        // Live state is never trusted from disk; it is refreshed right away.
        sources.iter_mut().for_each(|s| s.live = false);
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
            panel: None,
            spots: Rc::default(),
            wheel: 0.0,
            focus: cx.focus_handle(),
            theme_mode: saved.theme,
            adding: false,
            added_now: Vec::new(),
            input,
            input_error: None,
            renaming: None,
            rename_input,
            link_open: false,
            link_browser: false,
            link_copied: false,
            browser_view: (0, None),
            about_open: false,
            tour: (!saved.toured).then_some(0),
            toured: saved.toured,
            close_prompt: false,
            soop_missing: false,
            soop_still_missing: false,
            update: None,
            updating: false,
            update_error: None,
            frames: Shelf::new(saved.frame_preset, saved.frame),
            scenes: Shelf::new(saved.scene, saved.picture),
            names: Names::default(),
            cutouts: Cutouts::default(),
            kept: HashMap::new(),
            fonts,
            font_open: false,
            motion_open: false,
            font_input,
            name_px_input,
            name_gap_inputs,
            style_open: None,
            picking: None,
            hsv,
            hex_input,
            color_drag: None,
            square_bounds: Rc::default(),
            hue_bounds: Rc::default(),
            ai_prompt_open: None,
            ai_prompt_last: None,
            concept_input,
            ai_prompt_copied: false,
            hwnd: None,
            tray: None,
            show_requests: None,
            size_input,
            most_inputs,
            gap_inputs,
            face_size_input,
            receive: saved.receive,
            face_size: saved.face_size,
            ignore_others: saved.ignore_others,
            spout: saved.spout,
            output_state: None,
            regions: saved.regions,
            fixed: saved.fixed,
            faces: saved.faces,
            picker: None,
            previews: HashMap::new(),
            ingest_views: HashMap::new(),
            ingest: Ingest::new(),
            effects: saved.effects,
            effect_thumbs: Vec::new(),
            own_effects: Vec::new(),
            effects_on: (saved.effect_pictures.into_iter().map(Pick::Preset))
                .chain(saved.own_effects.into_iter().map(Pick::Own))
                .collect(),
            effect_error: None,
            light_color: saved.light_color,
            motion: saved.motion,
            lights: Lights::new(),
            scales: Cell::new((0.5, 1.0)),
            slot_color: Cell::new(theme.slot),
            discord: Discord::start(discord_config()),
            voice: Default::default(),
            discord_app: saved.discord_app,
            discord_input,
            discord_error: None,
            discord_open: false,
            matching: None,
            voices: saved.voices,
            speaking: HashSet::new(),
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
        editor.load_choices(cx);
        editor.load_lights(cx);
        editor.sync_pictures(cx);
        if let Some(app) = &editor.discord_app {
            editor.discord.resume(app);
        }
        editor
    }

    /// Typing starts in the field for the first broadcaster while there is none.
    pub fn first_focus(&self, cx: &gpui::App) -> FocusHandle {
        match self.sources.is_empty() && self.tour.is_none() {
            true => self.input.focus_handle(cx),
            false => self.focus.clone(),
        }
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
            ignore_others: self.ignore_others,
            spout: self.spout,
            regions: self.regions.clone(),
            fixed: self.fixed.clone(),
            faces: self.faces.clone(),
            frame_preset: self.frames.preset(),
            frame: self.frames.own_path().cloned(),
            scene: self.scenes.preset(),
            picture: self.scenes.own_path().cloned(),
            effects: self.effects,
            effect_pictures: (self.effects_on.iter())
                .filter_map(|e| match e {
                    Pick::Preset(p) => Some(*p),
                    Pick::Own(_) => None,
                })
                .collect(),
            own_effects: (self.effects_on.iter())
                .filter_map(|e| match e {
                    Pick::Preset(_) => None,
                    Pick::Own(path) => Some(path.clone()),
                })
                .collect(),
            light_color: self.light_color,
            motion: self.motion,
            discord_app: self.discord_app.clone(),
            voices: self.voices.clone(),
            toured: self.toured,
        };
        if let Err(e) = state::save(&saved) {
            eprintln!("crewcam: failed to save state: {e}");
        }
    }

    /// Call after any user change: saves and re-renders.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.fit_names();
        self.persist();
        self.sync_ingest(cx);
        self.sync_speaking();
        // Auto size follows the slot count, so its number may have moved.
        self.show_numbers(false, cx);
        cx.notify();
    }

    // ---- video ingest ------------------------------------------------------

    /// Starts receiving every visible live source and stops the rest.
    fn sync_ingest(&mut self, cx: &mut Context<Self>) {
        self.fit_names();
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
            Ignore {
                pop_ups: self.ignore_others,
                guests: self.ignore_others,
            },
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
        self.sync_pictures(cx);
        self.sync_cutouts(cx);
        self.paint_names(cx);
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
        arrange(&self.layout, names.len(), &self.around(names))
    }

    /// What `names` and the frame need around the videos.
    fn around(&self, names: &[&str]) -> Around {
        Around {
            name_len: self.longest(names, self.layout.name_px),
            frame: self.frames.loaded.as_ref().map(|f| f.output.info()),
        }
    }

    /// The names on air, in order; one without letters if there are none.
    fn names_on_air(&self) -> Vec<&str> {
        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display);
        let mut names: Vec<&str> = air.iter().map(|s| s.name.as_str()).collect();
        if names.is_empty() {
            names.push("");
        }
        names
    }

    /// Keeps the size of names at the most that fits, if it is automatic.
    fn fit_names(&mut self) {
        if self.layout.auto_name_px {
            self.layout.name_px = self.fitting_name_px(name_px_auto);
        }
    }

    fn fitting_name_px(&self, pick: PickNamePx) -> f32 {
        let names = self.names_on_air();
        let frame = self.frames.loaded.as_ref().map(|f| f.output.info());
        pick(&self.layout, names.len(), frame, &|px| {
            self.longest(&names, px)
        })
    }

    fn longest(&self, names: &[&str], px: f32) -> f32 {
        let down = self.layout.name_vertical;
        names
            .iter()
            .map(|n| name_length(n, px, down))
            .fold(0.0, f32::max)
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
                // Black until it is loaded.
                NoFace::Picture => match &self.scenes.loaded {
                    Some(p) => Faceless::Picture(p.output.clone()),
                    None => Faceless::Black,
                },
            },
            sharpen: 1.0,
            label: self.label_style(),
            align: placed.align,
            split: placed.split,
            frame: self.frames.loaded.as_ref().map(|f| f.output.clone()),
            light: self.light_look(),
            effects: self.effect_pictures().map(|p| p.output.clone()).collect(),
            motion: self.motion,
        });
        output.set_enabled(self.spout);
    }

    /// How names look.
    fn label_style(&self) -> LabelStyle {
        let layout = &self.layout;
        LabelStyle {
            color: layout.name_color.0,
            outline: layout.name_outline.map(|c| c.0),
            font: layout.name_font.clone(),
            weight: layout.name_weight,
            size: layout.name_px,
            vertical: layout.name_vertical,
        }
    }

    pub fn set_shape(&mut self, shape: SlotShape, cx: &mut Context<Self>) {
        self.layout.shape = shape;
        self.changed(cx);
    }

    pub fn set_names(&mut self, on: bool, cx: &mut Context<Self>) {
        self.layout.names = on;
        self.changed(cx);
    }

    /// Puts names at `pos`, inside or on the side `side` stands for.
    /// Puts names at `pos`, over the video or past its edge.
    pub fn set_name_spot(&mut self, pos: NamePos, outside: bool, cx: &mut Context<Self>) {
        self.layout.put_name(pos, outside);
        self.changed(cx);
    }

    fn set_name_px(&mut self, px: f32, cx: &mut Context<Self>) {
        // (No smaller than now, where a name is cut off already.)
        let most = self.fitting_name_px(name_px_max).max(self.layout.name_px);
        self.layout.name_px = px.round().clamp(NAME_PX_RANGE.0, most);
        self.layout.auto_name_px = false;
        self.changed(cx);
    }

    pub fn set_auto_name_px(&mut self, on: bool, cx: &mut Context<Self>) {
        self.layout.auto_name_px = on;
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

    /// The least and most names can be moved across and down.
    fn name_range(&self) -> [(f32, f32); 2] {
        let range = self.placement(&self.names_on_air()).name_range;
        range.map(|(least, most)| (least.ceil(), most.floor()))
    }

    /// How far they are now.
    fn shown_name_gaps(&self) -> [f32; 2] {
        let [x, y] = self.name_range();
        [
            self.layout.name_x.clamp(x.0, x.1),
            self.layout.name_y.clamp(y.0, y.1),
        ]
    }

    /// Across (`axis` 0) or down (1).
    fn set_name_gap(&mut self, axis: usize, gap: f32, cx: &mut Context<Self>) {
        let (least, most) = self.name_range()[axis];
        let gap = gap.round().clamp(least, most);
        match axis {
            0 => self.layout.name_x = gap,
            _ => self.layout.name_y = gap,
        }
        self.changed(cx);
    }

    pub fn nudge_name_x(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.set_name_gap(0, self.shown_name_gaps()[0] + delta, cx);
    }

    pub fn nudge_name_y(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.set_name_gap(1, self.shown_name_gaps()[1] + delta, cx);
    }

    fn type_name_gap(&mut self, axis: usize, text: &str, cx: &mut Context<Self>) {
        if self.name_gap_inputs[axis].read(cx).is_editing()
            && let Some(v) = parse_px(text)
        {
            self.set_name_gap(axis, v, cx);
        }
        self.show_numbers(true, cx);
    }

    /// Writes names across, or downwards.
    pub fn set_name_vertical(&mut self, on: bool, cx: &mut Context<Self>) {
        let l = &mut self.layout;
        l.name_vertical = on;
        // At a corner that decides which edge names are past.
        if l.name_strip().is_some() {
            l.put_name(l.name_pos, true);
        }
        self.changed(cx);
    }

    /// Most slots next to each other (`axis` 0) or on top of each other (1);
    /// `None` leaves it to crewcam.
    fn set_most(&mut self, axis: usize, most: Option<f32>, cx: &mut Context<Self>) {
        let most = most.map(|n| n.round().clamp(1.0, f32::from(MAX_SLOTS)) as u8);
        match axis {
            0 => self.layout.max_x = most,
            _ => self.layout.max_y = most,
        }
        self.changed(cx);
    }

    /// The most set, or as many as there are now.
    fn shown_most(&self) -> [f32; 2] {
        let now = self.placement(&self.names_on_air()).lines;
        let set = [self.layout.max_x, self.layout.max_y];
        [0, 1].map(|i| set[i].map_or(now[i] as f32, f32::from))
    }

    /// Leaves it to crewcam, or carries on from what it picked.
    pub fn set_auto_most(&mut self, axis: usize, on: bool, cx: &mut Context<Self>) {
        let now = self.shown_most()[axis];
        self.set_most(axis, (!on).then_some(now), cx);
    }

    pub fn nudge_most_x(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.set_most(0, Some(self.shown_most()[0] + delta), cx);
    }

    pub fn nudge_most_y(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.set_most(1, Some(self.shown_most()[1] + delta), cx);
    }

    fn type_most(&mut self, axis: usize, text: &str, cx: &mut Context<Self>) {
        if self.most_inputs[axis].read(cx).is_editing()
            && let Some(v) = parse_px(text.trim().trim_end_matches('명'))
        {
            self.set_most(axis, Some(v), cx);
        }
        self.show_numbers(true, cx);
    }

    // ---- colours --------------------------------------------------------------

    /// The colour `paint` has now.
    pub fn color_of(&self, paint: Paint) -> u32 {
        match paint {
            Paint::Name => self.layout.name_color.0,
            Paint::Outline => self.layout.name_outline.map_or(0x000000, |c| c.0),
            Paint::Light => self.light_color,
        }
    }

    fn put_color(&mut self, paint: Paint, color: u32) {
        match paint {
            Paint::Name => self.layout.name_color = NameColor(color),
            Paint::Outline => self.layout.name_outline = Some(NameColor(color)),
            Paint::Light => self.light_color = color,
        }
    }

    pub fn set_color(&mut self, paint: Paint, color: u32, cx: &mut Context<Self>) {
        self.put_color(paint, color);
        self.hsv = Hsv::from_rgb(color, self.hsv);
        self.changed(cx);
    }

    /// 「없음」: no outline.
    pub fn clear_outline(&mut self, cx: &mut Context<Self>) {
        self.layout.name_outline = None;
        self.picking = None;
        self.changed(cx);
    }

    /// Opens or closes the colours for a part of names.
    pub fn toggle_style(&mut self, paint: Paint, cx: &mut Context<Self>) {
        self.style_open = (self.style_open != Some(paint)).then_some(paint);
        self.picking = None;
        cx.notify();
    }

    /// 「직접 고르기」: opens or closes the picker for `paint`.
    pub fn toggle_picker(&mut self, paint: Paint, cx: &mut Context<Self>) {
        self.picking = (self.picking != Some(paint)).then_some(paint);
        self.hsv = Hsv::from_rgb(self.color_of(paint), self.hsv);
        self.show_numbers(true, cx);
        cx.notify();
    }

    fn type_hex(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.hex_input.read(cx).is_editing()
            && let Some(color) = parse_hex(text)
            && let Some(paint) = self.picking
        {
            self.set_color(paint, color, cx);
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
        if let Some(paint) = self.picking {
            self.put_color(paint, self.hsv.to_rgb());
        }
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

    pub fn toggle_bold(&mut self, cx: &mut Context<Self>) {
        self.layout.name_weight = match self.layout.name_weight {
            NameWeight::Regular => NameWeight::Bold,
            NameWeight::Bold => NameWeight::Regular,
        };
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

    // ---- AI prompts -----------------------------------------------------------

    pub fn open_ai_prompt(&mut self, what: Ai, window: &mut Window, cx: &mut Context<Self>) {
        self.ai_prompt_open = Some(what);
        self.ai_prompt_copied = false;
        // A concept for frames is none for effects.
        let other = self.ai_prompt_last.replace(what) != Some(what);
        self.concept_input.update(cx, |input, cx| {
            input.placeholder = what.example().into();
            if other {
                input.clear(cx);
            }
        });
        let focus = self.concept_input.focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub fn close_ai_prompt(&mut self, cx: &mut Context<Self>) {
        self.ai_prompt_open = None;
        cx.notify();
    }

    /// The edge names are written along over the video, see [`Fit::name`].
    fn name_over(&self) -> (i8, i8) {
        let l = &self.layout;
        let (col, row) = l.name_pos.grid();
        match (col as i8 - 1, row as i8 - 1) {
            _ if !l.names || l.name_strip().is_some() => (0, 0),
            // One written across reaches to the middle from there.
            (x, 0) => (if l.name_vertical { x } else { 0 }, 0),
            (_, y) => (0, y),
        }
    }

    /// The prompt for the concept typed in, for slots and names as they are
    /// set now.
    pub fn ai_prompt(&self, what: Ai, cx: &gpui::App) -> String {
        let concept = self.concept_input.read(cx).text();
        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display);
        let names: Vec<&str> = air.iter().map(|s| s.name.as_str()).collect();
        if what != Ai::Frame {
            let names = if names.is_empty() { vec![""] } else { names };
            let slot = self.placement(&names).slots[0];
            if what == Ai::Scene {
                let over = prompts::name_over(self.name_over(), &slot, self.layout.name_px);
                return prompts::scene(&concept, &self.layout, over);
            }
            // It goes around the frame, with the name plate that may be on it.
            let on = match self.frames.loaded.is_some() {
                true => slot.frame,
                false => slot.video,
            };
            return prompts::effect(&concept, &self.layout, (on.w, on.h));
        }
        frame::prompt(
            &concept,
            &self.layout,
            names.len(),
            self.longest(&names, self.layout.name_px),
        )
    }

    pub fn copy_ai_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(what) = self.ai_prompt_open else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(self.ai_prompt(what, cx)));
        self.ai_prompt_copied = true;
        cx.notify();
    }

    // ---- frames and pictures ---------------------------------------------------

    /// Loads what there is to choose from: the presets and the user's own.
    fn load_choices(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let (presets, scenes, lights, frames, pictures, effects) = cx
                .background_executor()
                .spawn(async {
                    const SIDE: u32 = gallery::THUMB;
                    let thumb = |rgba: Vec<u8>| gallery::thumb(SIDE, SIDE, &rgba);
                    let own = |dir: Option<PathBuf>, prepare: fn(&mut image::RgbaImage)| {
                        dir.map(|d| gallery::list(&d, prepare)).unwrap_or_default()
                    };
                    (
                        FramePreset::ALL.map(|p| match p.drawings().first() {
                            Some(d) => gallery::file_thumb(d.file),
                            None => thumb(p.draw(SIDE, SIDE, false)),
                        }),
                        Scene::ALL.map(|s| match s.file(Fit::default()) {
                            Some(f) => gallery::file_thumb(f),
                            None => thumb(s.draw(SIDE, SIDE, Fit::default())),
                        }),
                        EffectPreset::ALL.map(|e| gallery::file_thumb(e.file())),
                        own(frames_dir(), |_| ()),
                        own(pictures_dir(), |_| ()),
                        own(effects_dir(), gallery::out_of_black),
                    )
                })
                .await;
            this.update(cx, |this, cx| {
                this.frames.thumbs = presets.into_iter().flatten().collect();
                this.scenes.thumbs = scenes.into_iter().flatten().collect();
                this.effect_thumbs = lights.into_iter().flatten().collect();
                this.frames.own = frames;
                this.scenes.own = pictures;
                this.own_effects = effects;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Loads the chosen frame and picture, if they are not already, and draws
    /// presets anew when the slots have got other proportions.
    fn sync_pictures(&mut self, cx: &mut Context<Self>) {
        self.sync_kept(cx);
        let wanted = self.wanted_frame();
        if self.frames.source != wanted && !self.frames.loading {
            match wanted {
                None => self.put_frame(None, None, cx),
                Some(from) => {
                    self.frames.loading = true;
                    let source = from.clone();
                    let load = async move {
                        match source {
                            MadeFrom::Own(path) => LoadedFrame::load(&path),
                            MadeFrom::Preset(p, (w, h), fit) => {
                                LoadedFrame::new(w, h, p.draw(w, h, fit.round))
                            }
                            MadeFrom::File(f) => LoadedFrame::of(gallery::decode(f.bytes)?),
                        }
                    };
                    cx.spawn(async move |this, cx| {
                        let result = cx.background_executor().spawn(load).await;
                        this.update(cx, |this, cx| {
                            this.frames.loading = false;
                            match result {
                                Ok(f) => this.put_frame(Some(f), Some(from), cx),
                                // Something else was chosen meanwhile.
                                Err(_) if this.wanted_frame() != Some(from) => {
                                    this.sync_pictures(cx)
                                }
                                Err(e) => {
                                    // Gone or broken: go on without it.
                                    this.frames.error = Some(e);
                                    this.frames.pick = None;
                                    this.changed(cx);
                                }
                            }
                        })
                        .ok();
                    })
                    .detach();
                }
            }
        }

        let wanted = self.wanted_picture();
        if self.scenes.source != wanted && !self.scenes.loading {
            match wanted {
                None => self.put_picture(None, None, cx),
                Some(from) => {
                    self.scenes.loading = true;
                    let source = from.clone();
                    let load = async move {
                        match source {
                            MadeFrom::Own(path) => LoadedPicture::load(&path),
                            MadeFrom::Preset(s, (w, h), fit) => {
                                LoadedPicture::new(w, h, s.draw(w, h, fit))
                            }
                            MadeFrom::File(f) => LoadedPicture::of(gallery::decode(f.bytes)?),
                        }
                    };
                    cx.spawn(async move |this, cx| {
                        let result = cx.background_executor().spawn(load).await;
                        this.update(cx, |this, cx| {
                            this.scenes.loading = false;
                            match result {
                                Ok(p) => this.put_picture(Some(p), Some(from), cx),
                                Err(_) if this.wanted_picture() != Some(from) => {
                                    this.sync_pictures(cx)
                                }
                                Err(e) => {
                                    this.scenes.error = Some(e);
                                    this.scenes.pick = None;
                                    this.layout.no_face = NoFace::Black;
                                    this.changed(cx);
                                }
                            }
                        })
                        .ok();
                    })
                    .detach();
                }
            }
        }
    }

    /// Loads the pictures of effects in use, and drops those no longer.
    fn sync_kept(&mut self, cx: &mut Context<Self>) {
        let gone: Vec<Pick<EffectPreset>> = self
            .kept
            .keys()
            .filter(|k| !self.effects_on.contains(k))
            .cloned()
            .collect();
        for path in gone {
            if let Some(Some(old)) = self.kept.remove(&path) {
                old.steps.into_images().for_each(|i| cx.drop_image(i, None));
            }
        }
        for path in self.effects_on.clone() {
            if self.kept.contains_key(&path) {
                continue;
            }
            self.kept.insert(path.clone(), None);
            let from = path.clone();
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { gallery::load_effect(&from) })
                    .await;
                this.update(cx, |this, cx| {
                    // Not in use any more by now.
                    let Some(place) = this.kept.get_mut(&path) else {
                        return;
                    };
                    match result {
                        Ok(picture) => *place = Some(picture),
                        Err(e) => {
                            // Gone or broken: go on without it.
                            this.effect_error = Some(e);
                            this.effects_on.retain(|p| *p != path);
                        }
                    }
                    this.changed(cx);
                })
                .ok();
            })
            .detach();
        }
    }

    /// The pictures of effects in use, those that are loaded.
    pub fn effect_pictures(&self) -> impl Iterator<Item = &LoadedPicture> {
        self.effects_on
            .iter()
            .filter_map(|p| self.kept.get(p)?.as_ref())
    }

    fn wanted_frame(&self) -> Option<MadeFrom<FramePreset>> {
        Some(match self.frames.pick.as_ref()? {
            Pick::Own(path) => MadeFrom::Own(path.clone()),
            Pick::Preset(p) => {
                if let Some(d) = frame::drawing_for(p.drawings(), &self.layout) {
                    return Some(MadeFrom::File(d.file));
                }
                let (size, round) = frame::preset_shape(&self.layout);
                let name = (0, 0);
                MadeFrom::Preset(*p, size, Fit { round, name })
            }
        })
    }

    fn wanted_picture(&self) -> Option<MadeFrom<Scene>> {
        if self.layout.no_face != NoFace::Picture {
            return None;
        }
        Some(match self.scenes.pick.as_ref()? {
            Pick::Own(path) => MadeFrom::Own(path.clone()),
            Pick::Preset(s) => {
                let aspect = self.layout.aspect();
                let size = frame::preset_size(aspect.w as f32, aspect.h.max(1) as f32);
                let l = &self.layout;
                let round = l.shape == SlotShape::Circle;
                let name = self.name_over();
                let fit = Fit { round, name };
                match s.file(fit) {
                    Some(f) => MadeFrom::File(f),
                    None => MadeFrom::Preset(*s, size, fit),
                }
            }
        })
    }

    fn put_frame(
        &mut self,
        frame: Option<LoadedFrame>,
        from: Option<MadeFrom<FramePreset>>,
        cx: &mut Context<Self>,
    ) {
        self.frames.source = from;
        if let Some(old) = std::mem::replace(&mut self.frames.loaded, frame) {
            old.into_images().for_each(|i| cx.drop_image(i, None));
        }
        // Its plate says how far names can go.
        self.show_numbers(false, cx);
        self.sync_ingest(cx);
        cx.notify();
    }

    fn put_picture(
        &mut self,
        picture: Option<LoadedPicture>,
        from: Option<MadeFrom<Scene>>,
        cx: &mut Context<Self>,
    ) {
        self.scenes.source = from;
        if let Some(old) = std::mem::replace(&mut self.scenes.loaded, picture) {
            old.steps.into_images().for_each(|i| cx.drop_image(i, None));
        }
        self.sync_ingest(cx);
        cx.notify();
    }

    /// Uses a frame, or none. One from a file brings the slots and names it was
    /// drawn for, as close to those there are as it has any.
    pub fn pick_frame(&mut self, pick: Option<Pick<FramePreset>>, cx: &mut Context<Self>) {
        if let Some(Pick::Preset(p)) = &pick
            && let Some(d) = frame::drawing_for(p.drawings(), &self.layout)
        {
            frame::suit(&mut self.layout, d, 300.0);
            // Names as big for the slots as they were there.
            let width = self.shown_slot_size();
            frame::suit(&mut self.layout, d, width);
            self.layout.name_color = NameColor(d.slots.text);
            self.layout.name_outline = None;
        }
        self.frames.pick = pick;
        self.frames.error = None;
        self.changed(cx);
    }

    /// Shows a picture of an effect while people speak, or no longer.
    pub fn toggle_picture(&mut self, effect: Pick<EffectPreset>, cx: &mut Context<Self>) {
        match self.effects_on.iter().position(|e| *e == effect) {
            Some(i) => drop(self.effects_on.remove(i)),
            None => self.effects_on.push(effect),
        }
        self.effect_error = None;
        self.changed(cx);
    }

    pub fn add_effect(&mut self, cx: &mut Context<Self>) {
        let types = &["png", "jpg", "jpeg", "webp"];
        self.ask_picture(
            effects_dir(),
            types,
            |_| Ok(()),
            gallery::out_of_black,
            cx,
            |this, result, cx| {
                match result {
                    Ok((path, own)) => {
                        this.own_effects = own;
                        let effect = Pick::Own(path);
                        if !this.effects_on.contains(&effect) {
                            this.toggle_picture(effect, cx);
                        }
                    }
                    Err(e) => this.effect_error = Some(e),
                }
                cx.notify();
            },
        );
    }

    pub fn remove_effect(&mut self, path: &PathBuf, cx: &mut Context<Self>) {
        self.own_effects.retain(|o| o.path != *path);
        self.effects_on
            .retain(|e| !matches!(e, Pick::Own(p) if p == path));
        remove_copy(path);
        self.changed(cx);
    }

    /// Sets what slots show without a face.
    pub fn pick_no_face(
        &mut self,
        no_face: NoFace,
        pick: Option<Pick<Scene>>,
        cx: &mut Context<Self>,
    ) {
        self.layout.no_face = no_face;
        self.scenes.pick = pick;
        self.scenes.error = None;
        self.changed(cx);
    }

    /// 「+」: asks for a picture, keeps a copy of it and uses it.
    pub fn add_frame(&mut self, cx: &mut Context<Self>) {
        let check = |image: image::RgbaImage| {
            let (w, h) = image.dimensions();
            LoadedFrame::new(w, h, image.into_raw()).map(drop)
        };
        self.ask_picture(
            frames_dir(),
            &["png"],
            check,
            |_| (),
            cx,
            |this, result, cx| {
                match result {
                    Ok((path, own)) => {
                        this.frames.own = own;
                        this.pick_frame(Some(Pick::Own(path)), cx);
                    }
                    Err(e) => this.frames.error = Some(e),
                }
                cx.notify();
            },
        );
    }

    pub fn add_picture(&mut self, cx: &mut Context<Self>) {
        let types = &["png", "jpg", "jpeg", "webp"];
        self.ask_picture(
            pictures_dir(),
            types,
            |_| Ok(()),
            |_| (),
            cx,
            |this, result, cx| {
                match result {
                    Ok((path, own)) => {
                        this.scenes.own = own;
                        this.pick_no_face(NoFace::Picture, Some(Pick::Own(path)), cx);
                    }
                    Err(e) => this.scenes.error = Some(e),
                }
                cx.notify();
            },
        );
    }

    /// Asks for a file, adds it to `dir` and hands `done` the copy and all
    /// that is there now.
    fn ask_picture(
        &mut self,
        dir: Option<PathBuf>,
        types: &'static [&'static str],
        check: fn(image::RgbaImage) -> Result<(), String>,
        prepare: fn(&mut image::RgbaImage),
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Result<(PathBuf, Vec<gallery::Own>), String>, &mut Context<Self>)
        + 'static,
    ) {
        let Some(dir) = dir else {
            return done(self, Err("저장 폴더 없음".into()), cx);
        };
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("불러오기".into()),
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
                .spawn(async move {
                    let path = gallery::add(&src, &dir, types, check)?;
                    Ok((path, gallery::list(&dir, prepare)))
                })
                .await;
            this.update(cx, |this, cx| done(this, result, cx)).ok();
        })
        .detach();
    }

    /// Deletes crewcam's copy of a frame the user brought.
    pub fn remove_frame(&mut self, path: &PathBuf, cx: &mut Context<Self>) {
        self.frames.own.retain(|o| o.path != *path);
        if self.frames.own_path() == Some(path) {
            self.frames.pick = None;
        }
        remove_copy(path);
        self.changed(cx);
    }

    pub fn remove_picture(&mut self, path: &PathBuf, cx: &mut Context<Self>) {
        self.scenes.own.retain(|o| o.path != *path);
        if self.scenes.own_path() == Some(path) {
            self.scenes.pick = None;
            self.layout.no_face = NoFace::Hide;
        }
        remove_copy(path);
        self.changed(cx);
    }

    // ---- speaking light --------------------------------------------------------

    fn light_look(&self) -> Option<Light> {
        (!self.effects.is_empty()).then_some(Light {
            color: self.light_color,
            styles: self.effects,
        })
    }

    /// 「없음」: nothing but the movement.
    pub fn clear_effects(&mut self, cx: &mut Context<Self>) {
        self.effects = LightStyles::NONE;
        self.effects_on.clear();
        self.changed(cx);
    }

    /// Adds an effect to those in use, or takes it out.
    pub fn toggle_effect(&mut self, style: LightStyle, cx: &mut Context<Self>) {
        self.effects = self.effects.toggled(style);
        self.changed(cx);
    }

    /// Opens or closes the list of movements.
    pub fn toggle_motions(&mut self, cx: &mut Context<Self>) {
        self.motion_open = !self.motion_open;
        cx.notify();
    }

    pub fn set_motion(&mut self, motion: Motion, cx: &mut Context<Self>) {
        self.motion = motion;
        self.motion_open = false;
        self.changed(cx);
    }

    /// Discord was set up, whether or not it is running now.
    pub fn is_linked(&self) -> bool {
        self.discord_app.is_some()
            && matches!(
                self.voice.status,
                DiscordStatus::Ready | DiscordStatus::NoDiscord | DiscordStatus::Connecting
            )
    }

    /// Compiles the shaders for the lights in the preview.
    fn load_lights(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let painter = cx
                .background_executor()
                .spawn(async { Painter::new() })
                .await;
            let _ = this.update(cx, |this, cx| match painter {
                Ok(p) => {
                    this.lights.painter = Some(p);
                    cx.notify();
                }
                Err(e) => eprintln!("crewcam: lights in the preview: {e}"),
            });
        })
        .detach();
    }

    /// Moves the lights in the preview on; true if they look different.
    fn tick_lights(&mut self, cx: &mut Context<Self>) -> bool {
        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display);
        let changed = self.lights.tick(
            air.iter()
                .map(|s| (s.id.as_str(), self.speaking.contains(&s.id))),
        );
        let names: Vec<&str> = air.iter().map(|s| s.name.as_str()).collect();
        let (scale, dots) = self.scales.get();
        let mut old = Vec::new();
        let look = self.light_look().filter(|_| self.lights.is_on());
        let placed = look.map(|_| self.placement(&names));
        match (
            look,
            placed.as_ref().and_then(|p| Some((p, p.slots.first()?))),
        ) {
            (Some(light), Some((placed, slot))) => {
                let secs = self.lights.secs();
                old = self.lights.paint(&LightView {
                    slot,
                    align: placed.align,
                    circle: self.layout.shape == SlotShape::Circle,
                    frame: self.frames.loaded.as_ref().map(|f| &f.output),
                    split: placed.split,
                    light,
                    secs,
                    scale,
                });
            }
            _ => old.extend(self.lights.clear()),
        }
        let choosing = (self.panel.as_ref()).is_some_and(|p| p.show == Show::Tool(Tool::Discord));
        let samples = match choosing {
            true => self.lights.sample(self.light_color, dots),
            false => None,
        };
        let changed = changed || self.lights.is_on() || samples.is_some();
        for image in old.into_iter().chain(samples.into_iter().flatten()) {
            cx.drop_image(image, None);
        }
        changed
    }

    /// Gets ready to cut what slots show to the shape of the frame.
    fn sync_cutouts(&mut self, cx: &mut Context<Self>) {
        let (scale, _) = self.scales.get();
        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display);
        let names: Vec<&str> = air.iter().map(|s| s.name.as_str()).collect();
        let placed = self.placement(&names);
        let frame = self.frames.loaded.as_ref();
        let slot = placed.slots.first().zip(frame);
        let picture = self.scenes.loaded.as_ref().map(|p| p.steps.at(480.0));
        let old = self.cutouts.set(
            slot.map(|(s, f)| (s, placed.split, &f.output)),
            2.0 / scale,
            self.slot_color.get(),
            picture,
        );
        for image in old {
            cx.drop_image(image, None);
        }
    }

    /// Draws names for the preview; true if any changed.
    fn paint_names(&mut self, cx: &mut Context<Self>) -> bool {
        let (scale, _) = self.scales.get();
        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display);
        let names: Vec<&str> = air.iter().map(|s| s.name.as_str()).collect();
        let placed = self.placement(&names);
        let style = self.label_style();
        let Some(painter) = &mut self.lights.painter else {
            return false;
        };
        let mut old = Vec::new();
        let mut changed = false;
        if self.layout.names
            && let Some(slot) = placed.slots.first()
            && let Some(gone) =
                self.names
                    .paint(painter, &names, &style, style.room(&slot.name), scale)
        {
            old.extend(gone);
            changed = true;
        }

        for image in old {
            cx.drop_image(image, None);
        }
        changed
    }

    /// Whether the broadcaster of `id` is speaking on Discord.
    pub fn is_speaking(&self, id: &str) -> bool {
        self.speaking.contains(id)
    }

    /// Everyone in the user's voice channel.
    pub fn members(&self) -> &[Member] {
        self.voice.channel.as_ref().map_or(&[], |c| &c.members)
    }

    /// The Discord user of each source: as the user said, else by name.
    /// The flag tells the latter.
    pub fn matches(&self) -> HashMap<String, (String, bool)> {
        let mut found: HashMap<String, (String, bool)> = self
            .voices
            .iter()
            .filter_map(|(source, v)| Some((source.clone(), (v.id.clone()?, false))))
            .collect();
        let free: Vec<&Member> = self
            .members()
            .iter()
            .filter(|m| !found.values().any(|(id, _)| *id == m.id))
            .collect();
        let open: Vec<(&str, Vec<&str>)> = self
            .sources
            .iter()
            .filter(|s| !self.voices.contains_key(&s.id))
            .map(|s| (s.id.as_str(), vec![s.name.as_str(), s.id.as_str()]))
            .collect();
        let guessed = crewcam_discord::match_names(&open, &free);
        found.extend(guessed.into_iter().map(|(s, m)| (s, (m, true))));
        found
    }

    /// The pick made by hand for `source`, if any.
    pub fn picked_voice(&self, source: &str) -> Option<&Voice> {
        self.voices.get(source)
    }

    /// Says who `source` is on Discord; `None` goes back to going by name.
    pub fn pick_voice(&mut self, source: &str, voice: Option<Voice>, cx: &mut Context<Self>) {
        // One person, one slot.
        if let Some(id) = voice.as_ref().and_then(|v| v.id.as_ref()) {
            self.voices.retain(|_, v| v.id.as_ref() != Some(id));
        }
        match voice {
            Some(v) => self.voices.insert(source.to_string(), v),
            None => self.voices.remove(source),
        };
        self.matching = None;
        self.changed(cx);
    }

    /// Opens the choice of Discord users for `source`, or closes it.
    pub fn toggle_matching(&mut self, source: &str, cx: &mut Context<Self>) {
        self.matching = match self.matching.as_deref() == Some(source) {
            true => None,
            false => Some(source.to_string()),
        };
        cx.notify();
    }

    /// Hands the output who is speaking now.
    fn sync_speaking(&mut self) {
        let now = self.voice.channel.as_ref().map(|c| &c.speaking);
        self.speaking = match now {
            Some(now) if !now.is_empty() => self
                .matches()
                .into_iter()
                .filter(|(_, (member, _))| now.contains(member))
                .map(|(source, _)| source)
                .collect(),
            _ => HashSet::new(),
        };
        if let Some(output) = self.ingest.output() {
            output.set_speaking(self.speaking.clone());
        }
    }

    /// Picks up news from Discord; true if something to show changed.
    fn poll_discord(&mut self) -> bool {
        let voice = self.discord.snapshot();
        if voice == self.voice {
            return false;
        }
        self.voice = voice;
        self.sync_speaking();
        true
    }

    pub fn open_discord(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.discord_open = true;
        self.discord_error = None;
        self.matching = None;
        let app = self.discord_app.clone().unwrap_or_default();
        self.discord_input.update(cx, |i, cx| i.show(app, cx));
        if self.voice.status != DiscordStatus::Ready {
            let focus = self.discord_input.focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    pub fn close_discord(&mut self, cx: &mut Context<Self>) {
        self.discord_open = false;
        cx.notify();
    }

    /// 「연동」: takes the app id typed in and has Discord ask for approval.
    pub fn connect_discord(&mut self, cx: &mut Context<Self>) {
        let text = self.discord_input.read(cx).text();
        let Some(app) = crewcam_discord::parse_app_id(&text) else {
            self.discord_error = Some("잘못된 Client ID · OAuth2 페이지의 17~20자리 숫자".into());
            cx.notify();
            return;
        };
        self.discord_error = None;
        self.discord.connect(&app);
        self.discord_app = Some(app);
        self.changed(cx);
    }

    /// 「연동 끊기」: also forgets Discord's approval. The app id stays.
    pub fn disconnect_discord(&mut self, cx: &mut Context<Self>) {
        self.discord.disconnect();
        cx.notify();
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
                .flatten()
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

    /// Picks up the picker snapshot, and the faces in it, once they are there.
    fn poll_picker(&mut self) -> bool {
        let Some(picker) = &mut self.picker else {
            return false;
        };
        if let Some(view) = &mut picker.view {
            if view.faces.is_none() {
                let shared = self.ingest.shared(&picker.id);
                view.faces = shared.and_then(|s| s.lock().ok()?.snapshot_faces.take());
                return view.faces.is_some();
            }
            return false;
        }
        let Some(frame) = self
            .ingest
            .shared(&picker.id)
            .and_then(|s| s.lock().ok()?.snapshot.take())
        else {
            return false;
        };
        let (width, height) = (frame.width, frame.height);
        let Some(image) = render_image(frame) else {
            return false;
        };
        picker.view = Some(PickerView {
            image,
            width,
            height,
            faces: None,
        });
        true
    }

    fn set_face_size(&mut self, percent: f32, cx: &mut Context<Self>) {
        self.face_size = FaceSize::new(percent);
        self.changed(cx);
    }

    /// −/+ and Ctrl+wheel: steps on a grid of 5.
    pub fn nudge_face_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        let next = ((self.face_size.percent() + delta) / 5.0).round() * 5.0;
        self.set_face_size(next, cx);
    }

    fn type_face_size(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.face_size_input.read(cx).is_editing()
            && let Some(v) = parse_px(text.trim().trim_end_matches('%'))
        {
            self.set_face_size(v, cx);
        }
        self.show_numbers(true, cx);
    }

    pub fn set_ignore_others(&mut self, on: bool, cx: &mut Context<Self>) {
        self.ignore_others = on;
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

    /// Received, but without a face in view.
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
        let browser = (self.ingest.browser()).map_or((0, None), |(_, s)| (s.watchers(), s.error()));
        if browser != self.browser_view {
            self.browser_view = browser;
            dirty = true;
        }
        let mut fresh = Vec::new();
        let now = local_time();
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
            if let Some(frame) = s.previews.take(now) {
                fresh.push((id.clone(), frame));
            }
        }
        for (id, mut frame) in fresh {
            self.cutouts.cut(frame.width, frame.height, &mut frame.bgra);
            let Some(image) = render_image(frame) else {
                continue;
            };
            if let Some(old) = self.previews.insert(id, Preview { image }) {
                cx.drop_image(old.image, None);
            }
            dirty = true;
        }
        dirty
    }

    fn start_preview_loop(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            for turn in 0u64.. {
                cx.background_executor().timer(PREVIEW_POLL).await;
                let alive = this.update(cx, |this, cx| {
                    // Half as often is enough for everything but the video.
                    if turn % 2 == 1 {
                        if this.poll_ingest(cx) {
                            cx.notify();
                        }
                        return;
                    }
                    let heard = this.poll_discord();
                    let lit = this.tick_lights(cx);
                    let named = this.paint_names(cx);
                    this.sync_cutouts(cx);
                    if this.poll_ingest(cx) || heard || lit || named {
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
        let hidden = self.hwnd.is_some_and(|h| !desktop::in_sight(h));
        self.ingest.settings.set_hidden(hidden);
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
            cx.notify();
            return;
        }

        // The first one is typed into the preview itself; the dialog takes over
        // for those after it.
        self.adding = true;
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

    // ---- panels ----------------------------------------------------------------

    /// Opens a panel next to what was pressed, or closes it if it is the one
    /// already open there.
    pub fn open_panel(
        &mut self,
        show: Show,
        at: Spot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = Panel { show, at };
        let again = self.panel.as_ref() == Some(&panel);
        self.close_panel(window, cx);
        if again {
            return;
        }
        if let Show::Person(id) = &panel.show
            && let Some(s) = self.sources.iter().find(|s| s.id == *id)
        {
            let name = s.name.clone();
            self.renaming = Some(id.clone());
            self.rename_input.update(cx, |i, cx| i.show(name, cx));
        }
        self.panel = Some(panel);
    }

    /// Takes what was being typed and closes the panel.
    /// Esc: closes what lies on top, a dialog before the panel under it.
    pub fn close_top(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.close_prompt {
            self.cancel_close(cx)
        } else if self.discord_open {
            self.close_discord(cx)
        } else if self.ai_prompt_open.is_some() {
            self.close_ai_prompt(cx)
        } else if self.soop_missing {
            self.close_soop_guide(cx)
        } else if self.update.is_some() {
            self.dismiss_update(cx)
        } else if self.tour.is_some() {
            self.close_tour(window, cx)
        } else if self.about_open {
            self.show_about(false, cx)
        } else if self.link_open {
            self.close_link(cx)
        } else if self.adding {
            self.close_add(cx)
        } else if self.picker.is_some() {
            self.close_picker(cx)
        } else if self.panel.is_some() {
            self.close_panel(window, cx)
        }
    }

    pub fn close_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.focus.clone();
        window.focus(&focus, cx);
        self.take_name(cx);
        self.drop_panel();
        cx.notify();
    }

    fn drop_panel(&mut self) {
        self.panel = None;
        self.renaming = None;
        self.style_open = None;
        self.picking = None;
        self.font_open = false;
        self.motion_open = false;
    }

    /// Whose panel is open.
    pub fn selected(&self) -> Option<&str> {
        match &self.panel.as_ref()?.show {
            Show::Person(id) => Some(id),
            Show::Tool(_) => None,
        }
    }

    /// Esc in a panel's field: first undoes the typing, then closes the panel.
    fn cancel_field(&mut self, cx: &mut Context<Self>) {
        let typing = [
            &self.rename_input,
            &self.size_input,
            &self.most_inputs[0],
            &self.most_inputs[1],
            &self.gap_inputs[0],
            &self.gap_inputs[1],
            &self.face_size_input,
            &self.name_px_input,
            &self.name_gap_inputs[0],
            &self.name_gap_inputs[1],
            &self.hex_input,
        ]
        .into_iter()
        .any(|i| i.read(cx).is_editing());
        if typing {
            self.show_numbers(true, cx);
            self.show_name(cx);
        } else {
            self.drop_panel();
        }
        cx.notify();
    }

    /// Puts the name of the broadcaster whose panel is open in its field.
    fn show_name(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = &self.renaming
            && let Some(s) = self.sources.iter().find(|s| s.id == *id)
        {
            let name = s.name.clone();
            self.rename_input.update(cx, |i, cx| i.show(name, cx));
        }
    }

    /// Saves the name typed in; an empty one goes back to the SOOP nickname.
    fn take_name(&mut self, cx: &mut Context<Self>) {
        let field = self.rename_input.read(cx);
        let (typed, text) = (field.is_editing(), field.text());
        let Some(id) = self.renaming.clone().filter(|_| typed) else {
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
        self.show_name(cx);
        self.changed(cx);
    }

    // ---- start / stop -----------------------------------------------------------

    /// Starts receiving and sending over Spout2.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        self.receive = true;
        self.spout = true;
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
        self.link_copied = false;
        cx.notify();
    }

    /// Spout2 or the browser source in the 「연동하기」 dialog.
    pub fn show_link(&mut self, browser: bool, cx: &mut Context<Self>) {
        self.link_browser = browser;
        self.link_copied = false;
        cx.notify();
    }

    /// Where broadcasting programs find the browser source.
    pub fn browser_address(&self) -> Option<String> {
        let (port, _) = self.ingest.browser()?;
        Some(format!("http://127.0.0.1:{port}/"))
    }

    pub fn copy_browser_address(&mut self, cx: &mut Context<Self>) {
        if let Some(address) = self.browser_address() {
            cx.write_to_clipboard(ClipboardItem::new_string(address));
            self.link_copied = true;
            cx.notify();
        }
    }

    pub fn close_link(&mut self, cx: &mut Context<Self>) {
        self.link_open = false;
        cx.notify();
    }

    // ---- tour ------------------------------------------------------------------

    /// 「사용법」: shows the tour from the start.
    pub fn open_tour(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_panel(window, cx);
        self.tour = Some(0);
        cx.notify();
    }

    /// Goes `by` steps on; past the last one the tour is over.
    pub fn turn_tour(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.tour.and_then(|i| i.checked_add_signed(by));
        match to.filter(|&i| i < crate::ui::TOUR_STEPS) {
            Some(i) => self.tour = Some(i),
            None => self.close_tour(window, cx),
        }
        cx.notify();
    }

    pub fn close_tour(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tour = None;
        if !self.toured {
            self.toured = true;
            self.persist();
        }
        let focus = self.first_focus(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub fn show_about(&mut self, on: bool, cx: &mut Context<Self>) {
        self.about_open = on;
        cx.notify();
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
        self.voices.remove(id);
        if self.selected() == Some(id) {
            self.drop_panel();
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
        if self.renaming.as_deref() == Some(id) && !self.rename_input.read(cx).is_editing() {
            self.show_name(cx);
        }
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

    pub fn set_kind(&mut self, kind: LayoutKind, cx: &mut Context<Self>) {
        self.layout = self.layout.moved_to(kind);
        self.changed(cx);
    }

    /// Slots on top of each other, or next to each other.
    pub fn set_stacked(&mut self, on: bool, cx: &mut Context<Self>) {
        self.layout.stacked = Some(on);
        self.changed(cx);
    }

    pub fn set_aspect(&mut self, aspect: Aspect, cx: &mut Context<Self>) {
        self.layout.aspect = aspect;
        self.changed(cx);
    }

    /// Slot width the preview shows right now: auto picks it from the count,
    /// and slots too many for the size set are smaller.
    pub fn shown_slot_size(&self) -> f32 {
        self.placement(&self.names_on_air())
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
        let names = self.names_on_air();
        let most = size_max(&self.layout, names.len(), &self.around(&names)).floor();
        // (Where even the smallest is too big they shrink by themselves.)
        let most = most.max(SLOT_SIZE_RANGE.0);
        self.layout.slot_size = size.round().clamp(SLOT_SIZE_RANGE.0, most);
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

    /// Along X (`axis` 0) or Y.
    fn set_gap(&mut self, axis: usize, gap: f32, cx: &mut Context<Self>) {
        let most = self.placement(&self.names_on_air()).gap_max[axis].floor();
        let gap = gap.round().clamp(0.0, most);
        let l = &mut self.layout;
        match axis {
            0 => (l.gap_x, l.auto_gap_x) = (gap, false),
            _ => (l.gap_y, l.auto_gap_y) = (gap, false),
        }
        self.changed(cx);
    }

    /// Space between slots right now.
    fn shown_gaps(&self) -> [f32; 2] {
        self.placement(&self.names_on_air()).gap
    }

    /// Spreads the slots out as far as they go, or carries on from there.
    pub fn set_auto_gap(&mut self, axis: usize, on: bool, cx: &mut Context<Self>) {
        if !on {
            return self.set_gap(axis, self.shown_gaps()[axis].floor(), cx);
        }
        match axis {
            0 => self.layout.auto_gap_x = true,
            _ => self.layout.auto_gap_y = true,
        }
        self.changed(cx);
    }

    /// −/+ step by 4px.
    pub fn nudge_gap_x(&mut self, delta: f32, cx: &mut Context<Self>) {
        let next = ((self.shown_gaps()[0] + delta) / 4.0).round() * 4.0;
        self.set_gap(0, next, cx);
    }

    pub fn nudge_gap_y(&mut self, delta: f32, cx: &mut Context<Self>) {
        let next = ((self.shown_gaps()[1] + delta) / 4.0).round() * 4.0;
        self.set_gap(1, next, cx);
    }

    fn type_gap(&mut self, axis: usize, text: &str, cx: &mut Context<Self>) {
        if self.gap_inputs[axis].read(cx).is_editing()
            && let Some(v) = parse_px(text)
        {
            self.set_gap(axis, v, cx);
        }
        self.show_numbers(true, cx);
    }

    /// Puts the current sizes, distances and colour in their fields. Without `force`,
    /// a field being typed in is left alone.
    pub fn show_numbers(&mut self, force: bool, cx: &mut Context<Self>) {
        let size = format!("{:.0}", self.shown_slot_size());
        let [gap_x, gap_y] = self.shown_gaps().map(|g| format!("{:.0}", g.floor()));
        let [most_x, most_y] = self.shown_most().map(|n| format!("{n:.0}"));
        let face_size = format!("{:.0}", self.face_size.percent());
        let name_px = format!("{:.0}", self.layout.name_px);
        // (Without a minus for next to nothing.)
        let [name_x, name_y] = self
            .shown_name_gaps()
            .map(|g| format!("{:.0}", g.round() + 0.0));
        let hex = self.color_of(self.picking.unwrap_or(Paint::Name));
        let hex = format!("#{hex:06X}");
        for (input, text) in [
            (&self.size_input, size),
            (&self.most_inputs[0], most_x),
            (&self.most_inputs[1], most_y),
            (&self.gap_inputs[0], gap_x),
            (&self.gap_inputs[1], gap_y),
            (&self.face_size_input, face_size),
            (&self.name_px_input, name_px),
            (&self.name_gap_inputs[0], name_x),
            (&self.name_gap_inputs[1], name_y),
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
