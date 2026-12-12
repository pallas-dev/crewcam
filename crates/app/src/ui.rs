//! Rendering for the editor window: top bar, source list, preview canvas,
//! and the layout inspector. Styled after the Toss design system:
//! white cards with soft elevation on a gray-50 background, gray-filled
//! controls, Toss Blue only for the main action and selections, red only for
//! errors. Every color comes from [`Theme`].

use crate::{
    assets::{Icon, LOGO, icon},
    editor::{Editor, IngestView, Link, PickMode, REFRESH_EVERY, SourceStatus},
    ingest::{FaceState, IngestState, PersonState},
    state::{FaceSize, Faces},
    text_input::TextInput,
    theme::{Theme, ThemeMode, font, size},
};
use crewcam_face::SAME_PERSON;
use crewcam_layout::{
    Aspect, CANVAS, LayoutKind, NoFace, SlotShape, compute,
    order::{self, DropAction, SortMode},
};
use crewcam_output::OutputState;
use gpui::{
    AnyView, Context, Div, ElementId, Entity, FontWeight, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ObjectFit, Pixels, Point, SharedString, Stateful, Window, canvas,
    div, img, prelude::*, px, rgb, rgba, transparent_black,
};

/// Payload while dragging a row in the source list (reorders).
#[derive(Clone)]
struct RowDrag {
    id: String,
    name: SharedString,
}

/// Payload while dragging a slot on the preview canvas (swaps).
#[derive(Clone)]
struct SlotDrag {
    id: String,
    name: SharedString,
}

/// Little label that follows the cursor during a drag.
struct DragGhost {
    label: SharedString,
    position: Point<Pixels>,
    theme: Theme,
}

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        div()
            .pl(self.position.x - px(40.0))
            .pt(self.position.y - px(14.0))
            .child(
                div()
                    .px_3()
                    .py_1p5()
                    .rounded(px(8.0))
                    .bg(rgb(t.accent))
                    .shadow_lg()
                    .text_color(rgb(t.on_accent))
                    .text_size(size::caption())
                    .font_weight(FontWeight::SEMIBOLD)
                    .font_family(font())
                    .child(self.label.clone()),
            )
    }
}

fn ghost(
    label: SharedString,
    position: Point<Pixels>,
    theme: Theme,
    cx: &mut gpui::App,
) -> Entity<DragGhost> {
    cx.new(|_| DragGhost {
        label,
        position,
        theme,
    })
}

// ---- building blocks --------------------------------------------------------

/// White card with Toss level-2 elevation (a border in dark mode).
fn card(t: &Theme) -> Div {
    div()
        .bg(rgb(t.surface))
        .rounded(px(16.0))
        .shadow(t.card_shadow())
        .when(t.is_dark, |d| d.border_1().border_color(rgb(t.border)))
}

/// Hover hint, Toss style: dark gray bubble with white text.
struct Tooltip {
    text: SharedString,
}

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded(px(8.0))
            .bg(rgb(0x333D4B))
            .text_color(rgb(0xFFFFFF))
            .text_size(size::tiny())
            .font_family(font())
            .child(self.text.clone())
    }
}

/// Builder for `.tooltip(...)`.
fn tip(text: &'static str) -> impl Fn(&mut Window, &mut gpui::App) -> AnyView + 'static {
    move |_, cx| cx.new(|_| Tooltip { text: text.into() }).into()
}

/// Choice chip: gray fill, tinted blue when selected.
fn chip(
    t: &Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
) -> Stateful<Div> {
    let fg = if on { t.accent_weak_text } else { t.text_sub };
    let base = div()
        .id(id)
        .h(px(CONTROL_H))
        .px(px(12.0))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap_1p5()
        .rounded(px(8.0))
        .text_size(size::caption())
        .text_color(rgb(fg))
        .cursor_pointer()
        .child(label.into());
    if on {
        base.bg(rgb(t.accent_weak))
            .font_weight(FontWeight::SEMIBOLD)
    } else {
        let hover = t.fill_hover;
        base.bg(rgb(t.fill)).hover(move |s| s.bg(rgb(hover)))
    }
}

/// Container of a segmented control.
fn segmented(t: &Theme) -> Div {
    div()
        .flex()
        .p(px(3.0))
        .gap(px(2.0))
        .rounded(px(10.0))
        .bg(rgb(t.fill))
}

/// One option of a segmented control; the selected one is raised.
fn segment(
    t: &Theme,
    id: impl Into<ElementId>,
    leading: Option<Icon>,
    label: impl Into<SharedString>,
    on: bool,
) -> Stateful<Div> {
    let fg = if on { t.text } else { t.text_muted };
    let label: SharedString = label.into();
    let base = div()
        .id(id)
        .h(px(CONTROL_H - 6.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .justify_center()
        .gap_1p5()
        .rounded(px(8.0))
        .text_size(size::caption())
        .text_color(rgb(fg))
        .cursor_pointer()
        .when_some(leading, |d, i| d.child(icon(i, px(16.0), fg)))
        .when(!label.is_empty(), |d| d.child(label));
    if on {
        base.bg(rgb(t.elevated))
            .shadow(t.raised_shadow())
            .font_weight(FontWeight::SEMIBOLD)
    } else {
        let hover = t.fill_hover;
        base.hover(move |s| s.bg(rgb(hover)))
    }
}

/// Height of every button, chip, segmented control and number field.
const CONTROL_H: f32 = 32.0;

/// Shape and type every text button shares; only the colors differ.
fn button_base(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(CONTROL_H))
        .px(px(14.0))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap_1p5()
        .rounded(px(8.0))
        .text_size(size::caption())
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
}

/// Solid Toss Blue button: the one main action on screen.
fn primary_button(
    t: &Theme,
    id: impl Into<ElementId>,
    leading: Icon,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let hover = t.accent_hover;
    button_base(id)
        .pl(px(12.0))
        .bg(rgb(t.accent))
        .text_color(rgb(t.on_accent))
        .hover(move |s| s.bg(rgb(hover)))
        .child(icon(leading, px(16.0), t.on_accent))
        .child(label.into())
}

/// Light blue Toss "weak" button: a secondary action that should still stand
/// out on a gray background.
fn weak_button(
    t: &Theme,
    id: impl Into<ElementId>,
    leading: Icon,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let hover = t.fill_hover;
    button_base(id)
        .pl(px(12.0))
        .bg(rgb(t.accent_weak))
        .text_color(rgb(t.accent_weak_text))
        .hover(move |s| s.bg(rgb(hover)))
        .child(icon(leading, px(16.0), t.accent_weak_text))
        .child(label.into())
}

/// Outlined neutral button, for the lesser choice next to a weak button.
fn plain_button(
    t: &Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let hover = t.fill_hover;
    let label: SharedString = label.into();
    button_base(id)
        .bg(rgb(t.elevated))
        .border_1()
        .border_color(rgb(t.border))
        .text_color(rgb(t.text_sub))
        .hover(move |s| s.bg(rgb(hover)))
        .when(!label.is_empty(), |d| d.child(label))
}

/// Square icon-only button (gray fill) with a tooltip, as tall as the others. The
/// same size everywhere, source rows included.
fn icon_button(
    t: &Theme,
    id: impl Into<ElementId>,
    glyph: Icon,
    tooltip: &'static str,
) -> Stateful<Div> {
    let hover = t.fill_hover;
    div()
        .id(id)
        .size(px(CONTROL_H))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(8.0))
        .bg(rgb(t.fill))
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(hover)))
        .tooltip(tip(tooltip))
        .child(icon(glyph, px(16.0), t.text_sub))
}

/// One output in the inspector: icon, name and a status line.
fn output_row(
    t: &Theme,
    glyph: Icon,
    label: &'static str,
    value: SharedString,
    active: bool,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(if active {
            icon_tile(glyph, t.accent_weak, t.accent)
        } else {
            icon_tile(glyph, t.fill, t.text_sub)
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(size::caption())
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                )
                .child(hint(t, value).truncate()),
        )
}

/// Layout choice: a picture of the layout over its name.
fn kind_tile(t: &Theme, i: usize, kind: LayoutKind, on: bool) -> Stateful<Div> {
    let fg = if on { t.accent_weak_text } else { t.text_sub };
    let hover = t.fill_hover;
    div()
        .id(("kind", i))
        .flex_1()
        .h(px(54.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_1()
        .rounded(px(10.0))
        .text_size(size::tiny())
        .text_color(rgb(fg))
        .cursor_pointer()
        .child(icon(kind_icon(kind), px(22.0), fg))
        .child(kind_label(kind))
        .map(|d| {
            if on {
                d.bg(rgb(t.accent_weak)).font_weight(FontWeight::SEMIBOLD)
            } else {
                d.bg(rgb(t.fill)).hover(move |s| s.bg(rgb(hover)))
            }
        })
}

/// Icon in a rounded tinted square, as list items lead with in Toss.
fn icon_tile(glyph: Icon, bg: u32, fg: u32) -> Div {
    div()
        .size(px(36.0))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(10.0))
        .bg(rgb(bg))
        .child(icon(glyph, px(20.0), fg))
}

/// On/off switch with a label.
fn switch(
    t: &Theme,
    id: impl Into<ElementId>,
    leading: Option<Icon>,
    label: impl Into<SharedString>,
    on: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .when_some(leading, |d, i| {
            d.child(icon(i, px(18.0), t.text_sub)).gap_1p5()
        })
        .child(
            div()
                .text_size(size::caption())
                .text_color(rgb(t.text_sub))
                .child(label.into()),
        )
        .child(
            div()
                .w(px(40.0))
                .h(px(24.0))
                .p(px(2.0))
                .flex()
                .items_center()
                .when(on, |d| d.justify_end())
                .rounded_full()
                .bg(rgb(if on { t.accent } else { t.fill_hover }))
                .child(
                    div()
                        .size(px(20.0))
                        .rounded_full()
                        .bg(rgb(0xFFFFFF))
                        .shadow(t.raised_shadow()),
                ),
        )
}

fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(size::heading())
        .font_weight(FontWeight::BOLD)
        .child(text.into())
}

fn caption(t: &Theme, text: impl Into<SharedString>) -> Div {
    div()
        .text_size(size::caption())
        .text_color(rgb(t.text_muted))
        .child(text.into())
}

fn hint(t: &Theme, text: impl Into<SharedString>) -> Div {
    div()
        .text_size(size::tiny())
        .text_color(rgb(t.text_faint))
        .line_height(px(18.0))
        .child(text.into())
}

fn badge(text: impl Into<SharedString>, bg: u32, fg: u32) -> Div {
    div()
        .flex_none()
        .h(px(20.0))
        .px(px(6.0))
        .flex()
        .items_center()
        .rounded(px(6.0))
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .text_size(size::tiny())
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}

fn divider(t: &Theme) -> Div {
    div().h(px(1.0)).flex_none().bg(rgb(t.border))
}

fn kind_icon(kind: LayoutKind) -> Icon {
    match kind {
        LayoutKind::Bottom => Icon::LayoutBottom,
        LayoutKind::Top => Icon::LayoutTop,
        LayoutKind::Left => Icon::LayoutLeft,
        LayoutKind::Right => Icon::LayoutRight,
        LayoutKind::Grid => Icon::LayoutGrid,
        LayoutKind::TopLeft => Icon::LayoutTopLeft,
        LayoutKind::TopRight => Icon::LayoutTopRight,
        LayoutKind::BottomLeft => Icon::LayoutBottomLeft,
        LayoutKind::BottomRight => Icon::LayoutBottomRight,
    }
}

fn kind_label(kind: LayoutKind) -> &'static str {
    match kind {
        LayoutKind::TopLeft => "좌측 위",
        LayoutKind::Top => "상단",
        LayoutKind::TopRight => "우측 위",
        LayoutKind::Left => "좌측",
        LayoutKind::Grid => "그리드",
        LayoutKind::Right => "우측",
        LayoutKind::BottomLeft => "좌측 아래",
        LayoutKind::Bottom => "하단",
        LayoutKind::BottomRight => "우측 아래",
    }
}

/// Short status line and badge for a source row.
fn describe(status: &SourceStatus) -> (String, &'static str) {
    match status {
        SourceStatus::Checking => ("SOOP에서 확인 중…".into(), "확인 중"),
        SourceStatus::Live {
            title,
            resolution,
            password,
        } => {
            let res =
                resolution.map_or("해상도 미상".to_string(), |(w, h)| format!("{w}×{h}"));
            let lock = if *password { " · 비밀번호" } else { "" };
            (format!("{res}{lock} · {title}"), "LIVE")
        }
        SourceStatus::LoginRequired => ("방송 중 · 로그인 필요 (연령 제한 등)".into(), "LIVE"),
        SourceStatus::Offline => ("방송 대기 중".into(), "OFF"),
        SourceStatus::Error(e) => (format!("조회 실패: {e}"), "오류"),
    }
}

/// Short video-ingest line for a source row, e.g. "수신 60fps · P2P".
fn describe_ingest(view: &IngestView, region: bool) -> String {
    match &view.state {
        IngestState::Connecting => "영상 연결 중…".into(),
        IngestState::Receiving => {
            let route = match view.stats.p2p {
                Some(true) => " · P2P",
                Some(false) => " · CDN",
                None => "",
            };
            let face = match (&view.stats.person, &view.stats.face) {
                (_, FaceState::Fixed) => "구역 고정 · ".into(),
                (_, FaceState::Off | FaceState::Starting) => String::new(),
                (PersonState::Matched(s), _) => format!("우선 얼굴 {:.0}% · ", s * 100.0),
                (PersonState::Searching, _) => "우선 얼굴 안 보임 · ".into(),
                (PersonState::Unavailable(_), _) => "얼굴 인식 불가 · ".into(),
                (PersonState::Auto, FaceState::Found) if region => "구역 얼굴 추적 · ".into(),
                (PersonState::Auto, FaceState::NotFound) if region => "구역에 얼굴 없음 · ".into(),
                (PersonState::Auto, FaceState::Found) => "얼굴 추적 · ".into(),
                (PersonState::Auto, FaceState::NotFound) => "얼굴 없음 · ".into(),
                (PersonState::Auto, FaceState::Unavailable(_)) => "얼굴 감지 불가 · ".into(),
            };
            format!(
                "{face}{:.0}fps · {:.1}Mbps{route}",
                view.stats.fps, view.stats.mbps
            )
        }
        IngestState::Retrying(e) => format!("영상 재연결 대기 ({e})"),
        IngestState::Ended => "영상 없음 · 다시 확인 예정".into(),
    }
}

/// Widths of the fixed side cards.
const SOURCE_PANEL_W: f32 = 360.0;
const INSPECTOR_W: f32 = 300.0;
/// Outer padding and the gaps between the three cards.
const BODY_PAD: f32 = 16.0;
/// Padding inside a card.
const CARD_PAD: f32 = 20.0;
/// Padding of the gray frame around the canvas.
const FRAME_PAD: f32 = 16.0;
/// Horizontal space the center column spends around the canvas.
const CENTER_CHROME_W: f32 = BODY_PAD * 4.0 + CARD_PAD * 2.0 + FRAME_PAD * 2.0 + 2.0;
/// Vertical space taken by everything except the canvas: top bar, status
/// bar, paddings, the title row and the gap below it.
const CENTER_CHROME_H: f32 =
    57.0 + 34.0 + BODY_PAD * 2.0 + CARD_PAD * 2.0 + FRAME_PAD * 2.0 + 32.0 + 16.0;

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme(window);
        self.input.update(cx, |input, _| input.theme = t);

        let viewport = window.viewport_size();
        let preview = self.preview_size(f32::from(viewport.width), f32::from(viewport.height));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(t.bg))
            .text_color(rgb(t.text))
            .font_family(font())
            .text_size(size::body())
            .child(self.top_bar(&t, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap(px(BODY_PAD))
                    .p(px(BODY_PAD))
                    .child(self.source_panel(&t, cx))
                    .child(self.center(&t, preview, cx))
                    .child(self.inspector(&t, cx)),
            )
            .child(self.status_bar(&t))
            .relative()
            .when(self.picker.is_some(), |d| {
                d.child(self.picker_overlay(
                    &t,
                    f32::from(viewport.width),
                    f32::from(viewport.height),
                    cx,
                ))
            })
            .when(self.adding, |d| d.child(self.add_overlay(&t, cx)))
            .when(self.renaming.is_some(), |d| {
                d.child(self.rename_overlay(&t, cx))
            })
            .when(self.link.is_some(), |d| d.child(self.link_overlay(&t, cx)))
    }
}

impl Editor {
    /// Largest preview that fits the center column while keeping the canvas aspect ratio.
    fn preview_size(&self, viewport_w: f32, viewport_h: f32) -> (f32, f32) {
        let (cw, ch) = CANVAS;
        let avail_w = (viewport_w - SOURCE_PANEL_W - INSPECTOR_W - CENTER_CHROME_W).max(160.0);
        let avail_h = (viewport_h - CENTER_CHROME_H).max(160.0);
        let scale = (avail_w / cw).min(avail_h / ch);
        (cw * scale, ch * scale)
    }

    fn top_bar(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let modes = [
            (ThemeMode::System, Icon::Monitor, "시스템 설정 따르기"),
            (ThemeMode::Light, Icon::Sun, "라이트 모드"),
            (ThemeMode::Dark, Icon::Moon, "다크 모드"),
        ];

        div()
            .h(px(56.0))
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .px_5()
            .bg(rgb(t.surface))
            .border_b_1()
            .border_color(rgb(t.border))
            .child(img(LOGO).size(px(28.0)).flex_none())
            .child(
                div()
                    .text_size(px(18.0))
                    .font_weight(FontWeight::BOLD)
                    .child("crewcam"),
            )
            .child(div().flex_1())
            .child(if self.receive {
                plain_button(t, "stop", "")
                    .child(icon(Icon::Stop, px(16.0), t.text_sub))
                    .child("중지")
                    .tooltip(tip("방송 받기와 OBS 송출을 멈춰요"))
                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
            } else {
                primary_button(t, "start", Icon::Play, "시작")
                    .tooltip(tip("방송을 받아 OBS로 보내기 시작해요"))
                    .on_click(cx.listener(|this, _, _, cx| this.start(cx)))
            })
            .child(
                segmented(t).children(modes.into_iter().enumerate().map(
                    |(i, (mode, glyph, label))| {
                        segment(t, ("theme", i), Some(glyph), "", self.theme_mode == mode)
                            .w(px(CONTROL_H))
                            .px_0()
                            .tooltip(tip(label))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.set_theme_mode(mode, cx)),
                            )
                    },
                )),
            )
    }

    fn source_panel(&self, t: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display);
        let theme = *t;

        let sorts = [
            (SortMode::Manual, "수동"),
            (SortMode::NameAsc, "A→Z"),
            (SortMode::NameDesc, "Z→A"),
            (SortMode::Added, "추가순"),
            (SortMode::LiveFirst, "LIVE 우선"),
        ];

        let rows = display.iter().enumerate().map(|(i, s)| {
            let slot_no = air.iter().position(|a| a.id == s.id).map(|n| n + 1);
            let selected = self.selected.as_deref() == Some(s.id.as_str());
            let has_region = self.region(&s.id).is_some();
            let status = self.status_of(&s.id);
            let (mut meta, label) = describe(status);
            if let Some(view) = self.ingest_view(&s.id) {
                meta = format!("{} · {meta}", describe_ingest(view, has_region));
            }
            let (badge_bg, badge_fg) = match status {
                SourceStatus::Live { .. } | SourceStatus::LoginRequired => (t.live_bg, t.live_fg),
                SourceStatus::Error(_) => (t.error_bg, t.error),
                _ => (t.fill, t.text_muted),
            };
            let drag = RowDrag {
                id: s.id.clone(),
                name: s.name.clone().into(),
            };
            let (pick_id, drop_id, vis_id, del_id, name_id, face_id) = (
                s.id.clone(),
                s.id.clone(),
                s.id.clone(),
                s.id.clone(),
                s.id.clone(),
                s.id.clone(),
            );
            let (accent, hover_bg) = (t.accent, t.fill);
            let has_face = self.has_target(&s.id) || has_region;

            div()
                .id(("row", i))
                .flex()
                .items_center()
                .gap_2()
                .px(px(8.0))
                .py(px(8.0))
                .rounded(px(12.0))
                .border_1()
                .border_color(transparent_black())
                .when(selected, |d| d.bg(rgb(t.accent_weak)))
                .when(!selected, |d| d.hover(move |d| d.bg(rgb(hover_bg))))
                .when(slot_no.is_none(), |d| d.opacity(0.5))
                .cursor_grab()
                .drag_over::<RowDrag>(move |st, _, _, _| st.border_color(rgb(accent)))
                .on_drag(drag, move |d: &RowDrag, pos, _, cx| {
                    ghost(d.name.clone(), pos, theme, cx)
                })
                .on_drop(cx.listener(move |this, d: &RowDrag, _, cx| {
                    this.drop_source(&d.id, &drop_id, DropAction::Move, cx)
                }))
                .on_click(cx.listener(move |this, _, _, cx| this.select(&pick_id, cx)))
                .child(
                    div()
                        .w(px(16.0))
                        .flex_none()
                        .flex()
                        .justify_center()
                        .text_size(size::tiny())
                        .text_color(rgb(t.text_faint))
                        .child(slot_no.map_or("–".to_string(), |n| n.to_string())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(s.name.clone()),
                                )
                                .child(badge(label, badge_bg, badge_fg)),
                        )
                        .child(
                            div()
                                .text_size(size::tiny())
                                .text_color(rgb(t.text_muted))
                                .truncate()
                                .child(meta),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .gap_1()
                        .child(
                            icon_button(t, ("name", i), Icon::Pencil, "닉네임 바꾸기").on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.start_rename(&name_id, window, cx)
                                }),
                            ),
                        )
                        .child(
                            icon_button(
                                t,
                                ("face", i),
                                Icon::FaceScan,
                                if has_face {
                                    "우선 얼굴·구역 정해짐 (눌러서 바꾸기)"
                                } else {
                                    "우선 얼굴·구역 정하기 (여러 명이 나올 때)"
                                },
                            )
                            .when(has_face, |d| d.bg(rgb(t.accent_weak)))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.select(&face_id, cx);
                                    this.open_picker(&face_id, cx)
                                },
                            )),
                        )
                        .child(
                            icon_button(
                                t,
                                ("vis", i),
                                if s.visible { Icon::Eye } else { Icon::EyeOff },
                                if s.visible {
                                    "화면에 표시 중 (눌러서 숨기기)"
                                } else {
                                    "숨김 (눌러서 표시)"
                                },
                            )
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.toggle_visible(&vis_id, cx)),
                            ),
                        )
                        .child(
                            icon_button(t, ("del", i), Icon::Close, "소스 삭제").on_click(
                                cx.listener(move |this, _, _, cx| this.remove_source(&del_id, cx)),
                            ),
                        ),
                )
        });

        let empty = self.sources.is_empty();

        card(t)
            .id("source-panel")
            .w(px(SOURCE_PANEL_W))
            .flex_none()
            .flex()
            .flex_col()
            .gap_5()
            .p(px(CARD_PAD))
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(heading("소스"))
                    .child(caption(
                        t,
                        format!("{}명 중 {}명 송출", self.sources.len(), air.len()),
                    ))
                    .child(div().flex_1())
                    .child(
                        icon_button(t, "refresh", Icon::Refresh, "방송 상태 지금 새로고침")
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_all(cx))),
                    )
                    .child(
                        weak_button(t, "open-add", Icon::Plus, "추가").on_click(cx.listener(
                            |this, _, window, cx| this.open_add(window, cx),
                        )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(icon(Icon::Sort, px(14.0), t.text_muted))
                            .child(caption(t, "정렬")),
                    )
                    .child(div().flex().flex_wrap().gap_1p5().children(
                        sorts.into_iter().enumerate().map(|(i, (mode, label))| {
                            chip(t, ("sort", i), label, self.sort == mode).on_click(
                                cx.listener(move |this, _, _, cx| this.set_sort(mode, cx)),
                            )
                        }),
                    ))
                    .child(hint(
                        t,
                        "줄을 끌어서 순서를 바꿔요. 방송을 안 하는 사람은 자동으로 빠지고 나머지가 자리를 채워요.",
                    )),
            )
            .when(empty, |d| {
                d.child(
                    div()
                        .p_4()
                        .rounded(px(12.0))
                        .bg(rgb(t.fill))
                        .text_size(size::caption())
                        .text_color(rgb(t.text_muted))
                        .line_height(px(20.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_2()
                        .text_center()
                        .child(icon(Icon::Users, px(32.0), t.text_faint))
                        .child("아직 소스가 없어요. 위의 「추가」를 누르고 방송국 URL이나 아이디를 넣으세요."),
                )
            })
            .child(div().flex().flex_col().gap_1().children(rows))
    }

    fn center(&self, t: &Theme, (pw, ph): (f32, f32), cx: &mut Context<Self>) -> Div {
        let layout = &self.layout;
        let circle = layout.shape == SlotShape::Circle;
        let scale = pw / CANVAS.0;
        let theme = *t;
        // Hairline between slots that touch.
        let slot_edge = if t.is_dark { 0xFFFFFF14 } else { 0x0000001A };

        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display);
        let rects = compute(layout, air.len());

        let slots = air.iter().zip(rects).enumerate().map(|(i, (s, r))| {
            // No face in view: the output leaves the slot out or blacks it out.
            let faceless = self.faceless(&s.id);
            let blacked = faceless && layout.no_face == NoFace::Black;
            let left_out = faceless && !blacked;
            let selected = self.selected.as_deref() == Some(s.id.as_str());
            let drag = SlotDrag {
                id: s.id.clone(),
                name: s.name.clone().into(),
            };
            let (pick_id, drop_id) = (s.id.clone(), s.id.clone());
            let accent = t.accent;
            div()
                .id(("slot", i))
                .absolute()
                .left(px(r.x * scale))
                .top(px(r.y * scale))
                .w(px(r.w * scale))
                .h(px(r.h * scale))
                .overflow_hidden()
                .when(circle, |d| d.rounded_full())
                .bg(rgb(t.slot))
                .map(|d| {
                    if selected {
                        d.border_2().border_color(rgb(t.accent))
                    } else {
                        d.border_1().border_color(rgba(slot_edge))
                    }
                })
                .cursor_grab()
                .drag_over::<SlotDrag>(move |st, _, _, _| st.border_2().border_color(rgb(accent)))
                .on_drag(drag, move |d: &SlotDrag, pos, _, cx| {
                    ghost(d.name.clone(), pos, theme, cx)
                })
                .on_drop(cx.listener(move |this, d: &SlotDrag, _, cx| {
                    this.drop_source(&d.id, &drop_id, DropAction::Swap, cx)
                }))
                .when(blacked, |d| d.bg(rgb(0x000000)))
                .when(left_out, |d| {
                    d.bg(transparent_black())
                        .border_dashed()
                        .border_color(rgb(t.text_faint))
                })
                .on_click(cx.listener(move |this, _, _, cx| this.select(&pick_id, cx)))
                .map(|d| match self.previews.get(&s.id).filter(|_| !faceless) {
                    // Latest decoded frame, cropped to fill the slot.
                    Some(p) => d.child(
                        img(p.image.clone())
                            .absolute()
                            .size_full()
                            .when(circle, |i| i.rounded_full())
                            .object_fit(ObjectFit::Cover),
                    ),
                    // Left out of the output, or black, until a face shows up.
                    None if faceless => d.child(
                        div()
                            .absolute()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_center()
                            .text_size(size::tiny())
                            .text_color(rgb(t.text_muted))
                            .child(if blacked {
                                "얼굴 없음\n검은 화면"
                            } else {
                                "얼굴 없음\n송출 안 함"
                            }),
                    ),
                    // Head-and-shoulders placeholder until video frames arrive.
                    None => d.child(
                        div()
                            .absolute()
                            .size_full()
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_end()
                            // Keep the shoulders inside a round slot.
                            .when(circle, |d| d.pb(px(r.h * scale * 0.12)))
                            .child(
                                div()
                                    .size(px(r.h * scale * 0.3))
                                    .rounded_full()
                                    .bg(rgb(t.silhouette)),
                            )
                            .child(
                                div()
                                    .mt_1()
                                    .w(px(r.w * scale * 0.62))
                                    .h(px(r.h * scale * 0.3))
                                    .rounded_t_full()
                                    .bg(rgb(t.silhouette)),
                            ),
                    ),
                })
                .child(
                    div()
                        .absolute()
                        .left(px(4.0))
                        .top(px(4.0))
                        .h(px(18.0))
                        .min_w(px(18.0))
                        .px(px(5.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.0))
                        .bg(rgb(if selected { t.accent } else { t.surface }))
                        .text_color(rgb(if selected { t.on_accent } else { t.text_sub }))
                        .text_size(size::tiny())
                        .font_weight(FontWeight::SEMIBOLD)
                        .child((i + 1).to_string()),
                )
                // The name as the output draws it: bottom-left, or centred low in a circle.
                .when(layout.names && !left_out, |d| {
                    let inset = (r.h * 0.05).max(8.0) * scale;
                    let text = (r.h * 0.085).clamp(16.0, 40.0) * scale;
                    d.child(
                        div()
                            .absolute()
                            .flex()
                            .map(|d| {
                                if circle {
                                    d.left_0()
                                        .right_0()
                                        .justify_center()
                                        .bottom(px(r.h * scale * 0.12))
                                } else {
                                    d.left(px(inset)).right(px(inset)).bottom(px(inset))
                                }
                            })
                            .child(
                                div()
                                    .max_w(px(r.w * scale * if circle { 0.7 } else { 1.0 }))
                                    .px(px(4.0))
                                    .rounded(px(4.0))
                                    .bg(rgba(0x00000066))
                                    .text_color(rgb(0xFFFFFF))
                                    .text_size(px(text.max(12.0)))
                                    .font_weight(FontWeight::BOLD)
                                    .truncate()
                                    .child(s.name.clone()),
                            ),
                    )
                })
        });

        card(t)
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_4()
            .p(px(CARD_PAD))
            .child(
                div()
                    .h(px(32.0))
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_size(size::title())
                            .font_weight(FontWeight::BOLD)
                            .child("출력 화면"),
                    )
                    .child(caption(t, "1920×1080 · 투명 배경")),
            )
            .child(
                div()
                    .p(px(FRAME_PAD))
                    .rounded(px(12.0))
                    .bg(rgb(t.preview_frame))
                    .flex()
                    .justify_center()
                    .items_center()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .relative()
                            .w(px(pw))
                            .h(px(ph))
                            .overflow_hidden()
                            .bg(rgb(t.canvas))
                            .when(air.is_empty(), |d| {
                                d.flex()
                                    .items_center()
                                    .justify_center()
                                    .flex_col()
                                    .gap_2()
                                    .child(icon(Icon::Users, px(32.0), t.text_faint))
                                    .child(caption(t, "송출할 방송이 없어요"))
                            })
                            .children(slots),
                    ),
            )
    }

    fn inspector(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let layout = &self.layout;
        let circle = layout.shape == SlotShape::Circle;
        let aspects = [
            Aspect::SQUARE,
            Aspect::FOUR_THREE,
            Aspect::SIXTEEN_NINE,
            Aspect::THREE_FOUR,
        ];
        let section =
            |label: &'static str| div().flex().flex_col().gap_2().child(caption(t, label));

        let board = div().flex().flex_col().gap_1p5().children(
            LayoutKind::BOARD.chunks(3).enumerate().map(|(row, kinds)| {
                div()
                    .flex()
                    .gap_1p5()
                    .children(kinds.iter().enumerate().map(|(col, &kind)| {
                        kind_tile(t, row * 3 + col, kind, layout.kind == kind)
                            .on_click(cx.listener(move |this, _, _, cx| this.set_kind(kind, cx)))
                    }))
            }),
        );

        let size_row = div()
            .flex()
            .items_center()
            .gap_1p5()
            .child(
                chip(t, "size-auto", "자동", layout.auto_size)
                    .tooltip(tip("방송인 수에 맞춰 크기를 정해요"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let on = !this.layout.auto_size;
                        this.set_auto_size(on, cx)
                    })),
            )
            .child(self.stepper(
                t,
                "size",
                self.size_input.clone(),
                10.0,
                Self::nudge_size,
                cx,
            ));

        let body =
            div()
                .id("inspector")
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap_5()
                .p(px(CARD_PAD))
                .overflow_y_scroll()
                .child(heading("레이아웃"))
                .child(section("배치").child(board))
                .child(
                    section("슬롯 크기")
                        .child(size_row)
                        .when(layout.auto_size, |d| {
                            d.child(hint(
                            t,
                            "방송인이 늘면 작아지고 줄면 커져요. −·+나 숫자를 넣으면 직접 정해요.",
                        ))
                        }),
                )
                .child(section("슬롯 간격").child(self.stepper(
                    t,
                    "gap",
                    self.gap_input.clone(),
                    4.0,
                    Self::nudge_gap,
                    cx,
                )))
                .child(
                    section("모양").child(
                        segmented(t).children(
                            [(SlotShape::Rect, "사각형"), (SlotShape::Circle, "원형")]
                                .into_iter()
                                .map(|(shape, label)| {
                                    segment(t, label, None, label, layout.shape == shape)
                                        .flex_1()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.set_shape(shape, cx)
                                        }))
                                }),
                        ),
                    ),
                )
                .child(
                    section("슬롯 비율")
                        .child(segmented(t).children(aspects.into_iter().enumerate().map(
                            |(i, aspect)| {
                                // A circle is always 1:1; the other ratios wait for rectangles.
                                let locked = circle && aspect != Aspect::SQUARE;
                                let on = if circle {
                                    aspect == Aspect::SQUARE
                                } else {
                                    layout.aspect == aspect
                                };
                                segment(
                                    t,
                                    ("aspect", i),
                                    None,
                                    format!("{}:{}", aspect.w, aspect.h),
                                    on,
                                )
                                .flex_1()
                                .px_0()
                                .map(|d| {
                                    if locked {
                                        d.opacity(0.35)
                                            .cursor_default()
                                            .tooltip(tip("원형은 1:1만 쓸 수 있어요"))
                                    } else if circle {
                                        d
                                    } else {
                                        d.on_click(cx.listener(move |this, _, _, cx| {
                                            this.set_aspect(aspect, cx)
                                        }))
                                    }
                                })
                            },
                        )))
                        .when(circle, |d| d.child(hint(t, "원형은 1:1로만 나가요."))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(caption(t, "이름 표시"))
                        .child(
                            switch(t, "names", None, "", layout.names).on_click(cx.listener(
                                |this, _, _, cx| {
                                    let on = !this.layout.names;
                                    this.set_names(on, cx)
                                },
                            )),
                        ),
                )
                .child(divider(t))
                .child(self.face_section(t, cx));

        card(t)
            .w(px(INSPECTOR_W))
            .flex_none()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(body)
            .child(self.link_footer(t, cx))
    }

    /// − [number] + for a canvas-pixel value typed into `input`.
    fn stepper(
        &self,
        t: &Theme,
        key: &'static str,
        input: Entity<TextInput>,
        step: f32,
        nudge: fn(&mut Self, f32, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .child(
                icon_button(t, (key, 0usize), Icon::Minus, "작게")
                    .on_click(cx.listener(move |this, _, _, cx| nudge(this, -step, cx))),
            )
            .child(div().w(px(68.0)).flex_none().child(input))
            .child(
                icon_button(t, (key, 1usize), Icon::Plus, "크게")
                    .on_click(cx.listener(move |this, _, _, cx| nudge(this, step, cx))),
            )
            .child(caption(t, "px"))
    }

    fn face_section(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let layout = &self.layout;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(icon(Icon::FaceScan, px(20.0), t.text))
                            .child(heading("얼굴 맞춤")),
                    )
                    .child(switch(t, "face", None, "", self.face_follow).on_click(cx.listener(
                        |this, _, _, cx| this.set_face_follow(!this.face_follow, cx),
                    ))),
            )
            .when(self.face_follow, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(caption(t, "얼굴 크기"))
                        .child(segmented(t).children(FaceSize::ALL.into_iter().map(|size| {
                            segment(
                                t,
                                ("face-size", size as usize),
                                None,
                                size.label(),
                                self.face_size == size,
                            )
                            .flex_1()
                            .on_click(cx.listener(move |this, _, _, cx| this.set_face_size(size, cx)))
                        }))),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(caption(t, "얼굴이 없을 때"))
                        .child(segmented(t).children(
                            [(NoFace::Hide, "숨기기"), (NoFace::Black, "검은 화면")]
                                .into_iter()
                                .enumerate()
                                .map(|(i, (mode, label))| {
                                    segment(t, ("no-face", i), None, label, layout.no_face == mode)
                                        .flex_1()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.set_no_face(mode, cx)
                                        }))
                                }),
                        )),
                )
            })
            .child(hint(
                t,
                match (self.face_follow, layout.no_face) {
                    (true, NoFace::Hide) => {
                        "방송 화면에서 얼굴을 찾아 슬롯마다 따라가요. 얼굴이 몇 초 동안 안 보이면 그 슬롯은 출력에서 빠지고 자리는 비워 둬요."
                    }
                    (true, NoFace::Black) => {
                        "방송 화면에서 얼굴을 찾아 슬롯마다 따라가요. 얼굴이 몇 초 동안 안 보이면 그 슬롯을 검은 화면으로 내보내요."
                    }
                    (false, _) => "방송 화면 전체를 슬롯 비율에 맞춰 가운데를 잘라 보여줘요.",
                },
            ))
    }

    /// Spout2 output in one line: (status, sending, failed).
    fn spout_status(&self) -> (String, bool, bool) {
        match &self.output_state {
            None => ("GPU 장치를 만들지 못해 쓸 수 없어요".into(), false, true),
            Some(OutputState::Off) => ("꺼짐 · 「시작」을 누르면 보내요".into(), false, false),
            Some(OutputState::Starting) => ("준비 중…".into(), false, false),
            Some(OutputState::Sending {
                width, height, fps, ..
            }) => (
                if *fps >= 0.5 {
                    format!("보내는 중 · {width}×{height} · {fps:.0}fps")
                } else {
                    format!("보내는 중 · {width}×{height} · 변화 없음")
                },
                true,
                false,
            ),
            Some(OutputState::Failed(e)) => (format!("오류: {e} (5초 뒤 다시 시도)"), false, true),
        }
    }

    /// Pinned under the inspector: how the output is doing and the way in
    /// to connecting OBS.
    fn link_footer(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let (status, sending, failed) = self.spout_status();
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_3()
            .px(px(CARD_PAD))
            .py(px(16.0))
            .border_t_1()
            .border_color(rgb(t.border))
            .child(
                output_row(t, Icon::Broadcast, "OBS 출력", status.into(), sending)
                    .when(failed, |d| d.child(badge("오류", t.error_bg, t.error))),
            )
            .child(
                weak_button(t, "open-link", Icon::Broadcast, "연동하기")
                    .w_full()
                    .on_click(cx.listener(|this, _, _, cx| this.open_link(cx))),
            )
    }

    /// Dialog over everything: a captured frame of the source with its faces
    /// boxed. Clicking one makes that person the one to follow; on the region
    /// tab, dragging a box limits following to faces inside it.
    fn picker_overlay(&self, t: &Theme, vw: f32, vh: f32, cx: &mut Context<Self>) -> Div {
        let Some(picker) = &self.picker else {
            return div();
        };
        let name = self
            .sources
            .iter()
            .find(|s| s.id == picker.id)
            .map_or(picker.id.clone(), |s| s.name.clone());
        let picked = self.has_target(&picker.id);
        let region_mode = picker.mode == PickMode::Region;
        // The box being dragged, else the saved one.
        let region = match picker.drag {
            Some((a, b)) => Some([
                a.0.min(b.0),
                a.1.min(b.1),
                (a.0 - b.0).abs(),
                (a.1 - b.1).abs(),
            ]),
            None => self.region(&picker.id),
        };
        let has_region = self.region(&picker.id).is_some();
        let kind = self.faces(&picker.id);
        let fixed = has_region && self.is_fixed(&picker.id);
        // Frame size that fits the window with the dialog's chrome around it.
        let max_w = (vw - 160.0).clamp(320.0, 960.0);
        let max_h = (vh - 320.0).max(180.0);
        let aspect = picker
            .view
            .as_ref()
            .map_or(16.0 / 9.0, |v| v.width as f32 / v.height.max(1) as f32);
        let fw = max_w.min(max_h * aspect);
        let fh = fw / aspect;
        let accent = t.accent;
        // Only the best match is the one being followed.
        let current_ix = picker.view.as_ref().and_then(|v| {
            v.faces
                .iter()
                .enumerate()
                .filter_map(|(i, f)| f.similarity.filter(|&s| s >= SAME_PERSON).map(|s| (i, s)))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(i, _)| i)
        });
        let bounds = picker.bounds.clone();

        let frame = div()
            .relative()
            .w(px(fw))
            .h(px(fh))
            .rounded(px(12.0))
            .overflow_hidden()
            .bg(rgb(t.fill))
            // Where the frame ends up on screen, for turning drags into frame positions.
            .child(
                canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .map(|d| match &picker.view {
                None => d.flex().items_center().justify_center().child(caption(
                    t,
                    if picker.error.is_some() {
                        ""
                    } else {
                        "방송 화면을 캡처하는 중…"
                    },
                )),
                Some(view) => d
                    .child(img(view.image.clone()).absolute().size_full())
                    .children(view.faces.iter().enumerate().map(|(i, f)| {
                        let usable = f.embedding.is_some() && !region_mode;
                        let current = current_ix == Some(i);
                        let color = if current { t.accent } else { 0xFFFFFF };
                        div()
                            .id(("face", i))
                            .absolute()
                            .left(px(f.rect.x * fw))
                            .top(px(f.rect.y * fh))
                            .w(px(f.rect.w * fw))
                            .h(px(f.rect.h * fh))
                            .rounded(px(8.0))
                            .border_2()
                            .border_color(rgb(color))
                            .when(!usable, |d| d.border_dashed().opacity(0.6))
                            .when(usable, |d| {
                                d.cursor_pointer()
                                    .hover(move |s| {
                                        s.border_color(rgb(accent)).bg(rgba((accent << 8) | 0x33))
                                    })
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.pick_face(i, cx)),
                                    )
                                    .tooltip(tip("이 얼굴을 우선으로"))
                            })
                            .when(!usable && !region_mode, |d| {
                                d.tooltip(tip("이 얼굴은 알아볼 수 없어요 (작거나 가려졌거나 버추얼 얼굴). 버추얼은 「우선 구역」을 쓰세요"))
                            })
                            .child(
                                div()
                                    .absolute()
                                    .left(px(-2.0))
                                    .top(px(-22.0))
                                    .h(px(20.0))
                                    .px(px(6.0))
                                    .flex()
                                    .items_center()
                                    .rounded(px(6.0))
                                    .bg(rgb(color))
                                    .text_color(rgb(if current { t.on_accent } else { 0x191F28 }))
                                    .text_size(size::tiny())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(if current {
                                        format!("{} · 우선 얼굴", i + 1)
                                    } else {
                                        (i + 1).to_string()
                                    }),
                            )
                    })),
            })
            .when_some(region, |d, [x, y, w, h]| {
                d.child(
                    div()
                        .absolute()
                        .left(px(x * fw))
                        .top(px(y * fh))
                        .w(px(w * fw))
                        .h(px(h * fh))
                        .border_2()
                        .border_color(rgb(t.accent))
                        .bg(rgba((t.accent << 8) | 0x22))
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .h(px(20.0))
                                .px(px(6.0))
                                .flex()
                                .items_center()
                                .bg(rgb(t.accent))
                                .text_color(rgb(t.on_accent))
                                .text_size(size::tiny())
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(if fixed {
                                    "고정 구역"
                                } else {
                                    "우선 구역"
                                }),
                        ),
                )
            })
            // Region tab: the whole frame is a drawing surface.
            .when(region_mode && picker.view.is_some(), |d| {
                d.cursor_crosshair()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, e: &MouseDownEvent, _, cx| {
                            this.region_down(e.position, cx)
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                        this.region_move(e.position, cx)
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, e: &MouseUpEvent, _, cx| this.region_up(e.position, cx)),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, e: &MouseUpEvent, _, cx| this.region_up(e.position, cx)),
                    )
            });

        let message: Option<(String, bool)> = match (&picker.error, &picker.view) {
            (Some(e), _) => Some((e.to_string(), true)),
            (None, Some(v)) if v.error.is_some() && !region_mode => Some((
                format!(
                    "얼굴 인식을 쓸 수 없어요: {}",
                    v.error.clone().unwrap_or_default()
                ),
                true,
            )),
            (None, Some(v)) if v.faces.is_empty() && !region_mode => Some((
                "얼굴을 찾지 못했어요. 버추얼이면 「얼굴 종류」를 버추얼로 바꾸고, 아니면 다시 캡처하거나 「우선 구역」으로 찾을 곳을 정해 보세요."
                    .into(),
                false,
            )),
            _ => None,
        };

        let tabs = segmented(t).w(px(260.0)).children(
            [
                (PickMode::Face, "우선 얼굴"),
                (PickMode::Region, "우선 구역"),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, (mode, label))| {
                segment(t, ("pick-mode", i), None, label, picker.mode == mode)
                    .flex_1()
                    .on_click(cx.listener(move |this, _, _, cx| this.set_pick_mode(mode, cx)))
            }),
        );

        let id = picker.id.clone();
        // For broadcasters the detector cannot see, e.g. VTuber avatars.
        let fixed_row = {
            let id = id.clone();
            div()
                .flex()
                .items_center()
                .gap_3()
                .p_3()
                .rounded(px(12.0))
                .bg(rgb(t.fill))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(size::caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("얼굴을 찾지 않고 구역 그대로 보여주기"),
                        )
                        .child(hint(
                            t,
                            "버추얼(아바타)처럼 얼굴 인식이 안 되는 방송용이에요. 이 구역을 슬롯 모양에 맞춰 늘 그대로 내보내요.",
                        )),
                )
                .child(switch(t, "region-fixed", None, "", fixed).on_click(cx.listener(
                    move |this, _, _, cx| this.toggle_fixed(&id, cx),
                )))
        };
        let actions = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_1().min_w_0().child(hint(
                t,
                if region_mode {
                    "따라갈 사람이 있는 곳을 끌어서 상자로 정하세요. 그 안의 얼굴만 더 자세히 찾아 따라가고, 밖의 얼굴은 쓰지 않아요. 버추얼이면 아바타를 감싸게 그려요."
                } else {
                    "먼저 보여줄 사람의 얼굴을 누르세요. 그 사람이 보이면 그 얼굴을, 안 보이면 다른 얼굴을 따라가요."
                },
            )))
            .when(region_mode && has_region, |d| {
                let id = id.clone();
                d.child(plain_button(t, "region-clear", "구역 지우기").on_click(
                    cx.listener(move |this, _, _, cx| this.clear_region(&id, cx)),
                ))
            })
            .when(!region_mode && picked, |d| {
                let id = id.clone();
                d.child(plain_button(t, "picker-auto", "우선 얼굴 해제").on_click(
                    cx.listener(move |this, _, _, cx| this.clear_target(&id, cx)),
                ))
            })
            .child(
                weak_button(t, "picker-retake", Icon::Refresh, "다시 캡처")
                    .on_click(cx.listener(|this, _, _, cx| this.recapture(cx))),
            );

        Self::dialog(
            t,
            fw + 48.0,
            div()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(icon(Icon::Users, px(22.0), t.text))
                        .child(
                            div()
                                .text_size(size::title())
                                .font_weight(FontWeight::BOLD)
                                .child("우선 얼굴 · 구역"),
                        )
                        .child(caption(t, name))
                        .child(div().flex_1())
                        .child(
                            icon_button(t, "picker-close", Icon::Close, "닫기")
                                .on_click(cx.listener(|this, _, _, cx| this.close_picker(cx))),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(tabs)
                        .child(div().flex_1())
                        .child(caption(t, "얼굴 종류"))
                        .child(segmented(t).children(Faces::ALL.into_iter().enumerate().map(
                            |(i, faces)| {
                                let id = picker.id.clone();
                                segment(t, ("faces", i), None, faces.label(), kind == faces)
                                    .tooltip(tip(match faces {
                                        Faces::Human => "실제 사람 얼굴을 찾아요",
                                        Faces::Anime => {
                                            "버추얼 아바타 같은 그림체 얼굴을 찾아요 (CPU를 더 써요)"
                                        }
                                        Faces::Both => "사람과 버추얼 얼굴을 모두 찾아요 (CPU를 더 써요)",
                                    }))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_faces(&id, faces, cx)
                                    }))
                            },
                        ))),
                )
                .child(frame)
                .when(region_mode && has_region, |d| d.child(fixed_row))
                .when_some(message, |d, (text, error)| {
                    d.child(
                        div()
                            .text_size(size::caption())
                            .text_color(rgb(if error { t.error } else { t.text_muted }))
                            .child(text),
                    )
                })
                .child(actions),
        )
    }

    /// Dimmed layer over the window with `content` in a centred dialog card.
    fn dialog(t: &Theme, width: f32, content: Div) -> Div {
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x00000066))
            .occlude()
            .child(
                content
                    .w(px(width))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p_6()
                    .rounded(px(16.0))
                    .bg(rgb(t.surface))
                    .shadow_2xl()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
            )
    }

    fn dialog_title(t: &Theme, glyph: Icon, title: &'static str, close: Stateful<Div>) -> Div {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(icon(glyph, px(22.0), t.text))
            .child(
                div()
                    .text_size(size::title())
                    .font_weight(FontWeight::BOLD)
                    .child(title),
            )
            .child(div().flex_1())
            .child(close)
    }

    /// Adds broadcasters: one URL or id per Enter, as many as wanted. Those
    /// added while it is open are listed as their SOOP lookups come back.
    fn add_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let input = self.input.clone();
        let added: Vec<_> = self
            .added_now
            .iter()
            .filter_map(|id| self.sources.iter().find(|s| &s.id == id))
            .collect();
        Self::dialog(
            t,
            460.0,
            div()
                .child(Self::dialog_title(
                    t,
                    Icon::Plus,
                    "방송인 추가",
                    icon_button(t, "add-close", Icon::Close, "닫기 (Esc)")
                        .on_click(cx.listener(|this, _, _, cx| this.close_add(cx))),
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(caption(t, "방송국 URL 또는 아이디"))
                        .child(self.input.clone())
                        .map(|d| match self.input_error.clone() {
                            Some(err) => d.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(icon(Icon::Alert, px(16.0), t.error))
                                    .text_size(size::caption())
                                    .text_color(rgb(t.error))
                                    .child(err),
                            ),
                            None => d.child(hint(
                                t,
                                "예: ch.sooplive.co.kr/아이디 또는 아이디만. Enter로 추가하고 이어서 더 넣을 수 있어요.",
                            )),
                        }),
                )
                .when(!added.is_empty(), |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(caption(t, "추가한 방송인"))
                            .children(added.into_iter().map(|s| {
                                let status = self.status_of(&s.id);
                                let (_, label) = describe(status);
                                let (bg, fg) = match status {
                                    SourceStatus::Live { .. } | SourceStatus::LoginRequired => {
                                        (t.live_bg, t.live_fg)
                                    }
                                    SourceStatus::Error(_) => (t.error_bg, t.error),
                                    _ => (t.fill, t.text_muted),
                                };
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .px(px(12.0))
                                    .py(px(8.0))
                                    .rounded(px(10.0))
                                    .bg(rgb(t.fill))
                                    .child(icon(Icon::Check, px(16.0), t.accent))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(s.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .px(px(6.0))
                                            .rounded(px(6.0))
                                            .bg(rgb(bg))
                                            .text_color(rgb(fg))
                                            .text_size(size::tiny())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(label),
                                    )
                            })),
                    )
                })
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            plain_button(t, "add-done", "닫기")
                                .on_click(cx.listener(|this, _, _, cx| this.close_add(cx))),
                        )
                        .child(primary_button(t, "add", Icon::Plus, "추가").on_click(
                            cx.listener(move |this, _, _, cx| {
                                let text = input.read(cx).text();
                                this.add_from_input(text, cx);
                            }),
                        )),
                ),
        )
    }

    /// Asks for a new display name for one source.
    fn rename_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let id = self.renaming.clone().unwrap_or_default();
        let input = self.rename_input.clone();
        Self::dialog(
            t,
            420.0,
            div()
                .child(Self::dialog_title(
                    t,
                    Icon::Pencil,
                    "닉네임 바꾸기",
                    icon_button(t, "rename-close", Icon::Close, "닫기 (Esc)")
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_rename(cx))),
                ))
                .child(caption(t, format!("ch.sooplive.co.kr/{id}")))
                .child(self.rename_input.clone())
                .child(hint(
                    t,
                    "출력 화면의 이름표에도 이 이름이 나가요. 비우고 저장하면 SOOP 닉네임으로 돌아가요.",
                ))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            plain_button(t, "rename-cancel", "취소")
                                .on_click(cx.listener(|this, _, _, cx| this.cancel_rename(cx))),
                        )
                        .child(primary_button(t, "rename-save", Icon::Pencil, "저장").on_click(
                            cx.listener(move |this, _, _, cx| {
                                let text = input.read(cx).text();
                                this.finish_rename(text, cx)
                            }),
                        )),
                ),
        )
    }

    /// The name OBS lists: the one actually in use once sending started
    /// (another program may already hold the default).
    fn sender_label(&self) -> &str {
        match &self.output_state {
            Some(OutputState::Sending { name, .. }) => name.as_str(),
            _ => crate::ingest::sender_name(),
        }
    }

    /// How to get crewcam into OBS: pick a method, then its steps. Opens
    /// from 「연동하기」 and, unless turned off, when starting.
    fn link_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let link = self.link.unwrap_or(Link::Spout);
        let accent = t.accent;
        let method =
            |i: usize, which: Link, glyph: Icon, title: &'static str, sub: &'static str| {
                let on = link == which;
                let hover = t.fill_hover;
                div()
                    .id(("link", i))
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap_3()
                    .p_3()
                    .rounded(px(12.0))
                    .border_1()
                    .cursor_pointer()
                    .map(|d| {
                        if on {
                            d.bg(rgb(t.accent_weak)).border_color(rgb(accent))
                        } else {
                            d.bg(rgb(t.fill))
                                .border_color(transparent_black())
                                .hover(move |s| s.bg(rgb(hover)))
                        }
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.set_link(which, cx)))
                    .child(if on {
                        icon_tile(glyph, t.surface, accent)
                    } else {
                        icon_tile(glyph, t.surface, t.text_sub)
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(if on { t.accent_weak_text } else { t.text }))
                                    .child(title),
                            )
                            .child(hint(t, sub)),
                    )
            };

        let step = |i: usize, title: &'static str, body: String| {
            div()
                .flex()
                .gap_3()
                .child(
                    div()
                        .size(px(24.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(rgb(t.accent_weak))
                        .text_color(rgb(accent))
                        .text_size(size::caption())
                        .font_weight(FontWeight::BOLD)
                        .child((i + 1).to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                        .child(
                            div()
                                .text_size(size::caption())
                                .text_color(rgb(t.text_sub))
                                .line_height(px(20.0))
                                .child(body),
                        ),
                )
        };

        let body = match link {
            Link::Spout => {
                let (status, sending, failed) = self.spout_status();
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .p_3()
                            .rounded(px(12.0))
                            .bg(rgb(t.fill))
                            .child(
                                output_row(t, Icon::Broadcast, "지금 상태", status.into(), sending)
                                    .when(failed, |d| d.child(badge("오류", t.error_bg, t.error))),
                            ),
                    )
                    .child(step(
                        0,
                        "Spout2 플러그인",
                        "OBS 소스 목록에 「Spout2 Capture」가 없으면 obs-spout2-plugin을 먼저 설치하고 OBS를 다시 켜요."
                            .into(),
                    ))
                    .child(step(
                        1,
                        "소스 추가",
                        format!(
                            "OBS 소스 목록의 「+」 → 「Spout2 Capture」 → Spout Senders에서 「{}」을 골라요.",
                            self.sender_label()
                        ),
                    ))
                    .child(step(
                        2,
                        "투명 배경 켜기",
                        "같은 속성 창에서 Composite mode를 「Default」로 바꿔요. 기본값(Opaque)이면 배경이 검게 나와요."
                            .into(),
                    ))
                    .child(step(
                        3,
                        "화면 맞추기",
                        "소스는 1920×1080이에요. 캔버스가 같은 크기면 그대로 두고, 다르면 소스를 우클릭 → 변환 → 화면에 맞추기."
                            .into(),
                    ))
            }
            Link::Web => div()
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .rounded(px(12.0))
                .bg(rgb(t.fill))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(icon(Icon::Globe, px(18.0), t.text_sub))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("아직 준비 중이에요"))
                        .child(badge("준비 중", t.surface, t.text_muted)),
                )
                .child(
                    div()
                        .text_size(size::caption())
                        .text_color(rgb(t.text_sub))
                        .line_height(px(20.0))
                        .child("OBS 「브라우저」 소스에 crewcam 주소를 넣어 연결하는 방식이에요. 다른 PC의 OBS나 Spout2 플러그인을 못 쓰는 환경을 위한 것인데, 아직 crewcam이 화면을 웹으로 내보내지 못해요."),
                )
                .child(hint(
                    t,
                    "지금은 같은 PC의 OBS라면 Spout2로 연결하세요. 지연이 가장 적고 투명 배경도 그대로 나가요.",
                )),
        };

        Self::dialog(
            t,
            560.0,
            div()
                .child(Self::dialog_title(
                    t,
                    Icon::Broadcast,
                    "OBS 연동하기",
                    icon_button(t, "link-close", Icon::Close, "닫기")
                        .on_click(cx.listener(|this, _, _, cx| this.close_link(cx))),
                ))
                .when(self.link_on_start, |d| {
                    d.child(caption(
                        t,
                        "방송을 받아 OBS로 보내기 시작했어요. 연결 방법을 골라요.",
                    ))
                })
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(method(
                            0,
                            Link::Spout,
                            Icon::Broadcast,
                            "Spout2",
                            "같은 PC의 OBS · 추천",
                        ))
                        .child(method(
                            1,
                            Link::Web,
                            Icon::Globe,
                            "웹 브라우저 소스",
                            "주소로 연결 · 준비 중",
                        )),
                )
                .child(body)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .when(self.link_on_start, |d| {
                            d.child(
                                div()
                                    .id("skip-guide")
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .cursor_pointer()
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.toggle_skip_guide(cx)),
                                    )
                                    .child(
                                        div()
                                            .size(px(18.0))
                                            .rounded(px(5.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .map(|d| {
                                                if self.skip_guide {
                                                    d.bg(rgb(accent)).child(icon(
                                                        Icon::Check,
                                                        px(14.0),
                                                        t.on_accent,
                                                    ))
                                                } else {
                                                    d.border_1().border_color(rgb(t.text_faint))
                                                }
                                            }),
                                    )
                                    .child(caption(t, "시작할 때 다시 보지 않기")),
                            )
                        })
                        .child(div().flex_1())
                        .child(
                            primary_button(t, "link-ok", Icon::Check, "확인")
                                .on_click(cx.listener(|this, _, _, cx| this.close_link(cx))),
                        ),
                ),
        )
    }

    fn status_bar(&self, t: &Theme) -> Div {
        let live = self.status.values().filter(|s| s.is_live()).count();
        let checking = self
            .status
            .values()
            .filter(|s| matches!(s, SourceStatus::Checking))
            .count();
        let faint = t.text_faint;
        let item = move |glyph: Icon, text: String| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(icon(glyph, px(14.0), faint))
                .child(text)
        };
        div()
            .flex()
            .items_center()
            .gap_5()
            .h(px(34.0))
            .px_5()
            .bg(rgb(t.surface))
            .border_t_1()
            .border_color(rgb(t.border))
            .text_size(size::tiny())
            .text_color(rgb(t.text_muted))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(div().size(px(6.0)).rounded_full().bg(rgb(if live > 0 {
                        t.live_fg
                    } else {
                        t.text_faint
                    })))
                    .child(format!("LIVE {live}/{}", self.sources.len())),
            )
            .when(checking > 0, |d| {
                d.child(format!("SOOP 조회 중 {checking}"))
            })
            .child(item(
                Icon::Refresh,
                format!("{}초마다 상태 갱신", REFRESH_EVERY.as_secs()),
            ))
            .child(item(
                Icon::Landscape,
                format!(
                    "출력 1920×1080 · {} · {}",
                    kind_label(self.layout.kind),
                    match self.layout.shape {
                        SlotShape::Rect => "사각형",
                        SlotShape::Circle => "원형",
                    }
                ),
            ))
            .child(item(
                Icon::Video,
                if !self.receive {
                    "영상 수신 꺼짐".to_string()
                } else {
                    match self.ingest_totals() {
                        (0, _, _) => "영상 수신 대기".to_string(),
                        (n, mbps, _) => format!("영상 수신 {n}개 · {mbps:.1}Mbps"),
                    }
                },
            ))
            .when(self.receive && self.ingest_totals().0 > 0, |d| {
                d.child(item(
                    Icon::Cpu,
                    if self.ingest_totals().2 {
                        "GPU 디코딩"
                    } else {
                        "CPU 디코딩"
                    }
                    .to_string(),
                ))
            })
            .when_some(self.face_detector(), |d, name| {
                d.child(item(Icon::FaceScan, format!("얼굴 감지 {name}")))
            })
    }
}
