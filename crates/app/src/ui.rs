//! Rendering for the editor window: top bar, source list, preview canvas,
//! and the layout inspector. Styled after the Toss design system:
//! white cards with soft elevation on a gray-50 background, gray-filled
//! controls, Toss Blue only for the main action and selections, red only for
//! errors. Every color comes from [`Theme`].

use crate::{
    assets::{Icon, LOGO, icon},
    editor::{Editor, IngestView, REFRESH_EVERY, SourceStatus},
    ingest::{FaceState, IngestState, PersonState},
    state::FaceSize,
    theme::{Theme, ThemeMode, font, size},
};
use crewcam_face::SAME_PERSON;
use crewcam_layout::{
    Aspect, CANVAS, LayoutKind, NoFace, SlotShape, compute,
    order::{self, DropAction, SortMode},
};
use crewcam_output::OutputState;
use gpui::{
    AnyView, Context, Div, ElementId, Entity, FontWeight, MouseButton, ObjectFit, Pixels, Point,
    SharedString, Stateful, Window, div, img, prelude::*, px, rgb, rgba, transparent_black,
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
        .h(px(32.0))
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
        .h(px(28.0))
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

/// Solid Toss Blue button: the one main action on screen.
fn primary_button(
    t: &Theme,
    id: impl Into<ElementId>,
    leading: Icon,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let hover = t.accent_hover;
    div()
        .id(id)
        .h(px(40.0))
        .pl(px(14.0))
        .pr(px(18.0))
        .flex()
        .flex_none()
        .items_center()
        .gap_1p5()
        .rounded(px(8.0))
        .bg(rgb(t.accent))
        .text_color(rgb(t.on_accent))
        .text_size(size::body())
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(hover)))
        .child(icon(leading, px(18.0), t.on_accent))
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
    let weak = t.accent_weak;
    div()
        .id(id)
        .h(px(34.0))
        .pl(px(10.0))
        .pr(px(14.0))
        .flex()
        .flex_none()
        .items_center()
        .gap_1p5()
        .rounded(px(8.0))
        .bg(rgb(weak))
        .text_color(rgb(t.accent_weak_text))
        .text_size(size::caption())
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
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
    div()
        .id(id)
        .h(px(34.0))
        .px(px(14.0))
        .flex()
        .flex_none()
        .items_center()
        .rounded(px(8.0))
        .bg(rgb(t.elevated))
        .border_1()
        .border_color(rgb(t.border))
        .text_color(rgb(t.text_sub))
        .text_size(size::caption())
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(hover)))
        .child(label.into())
}

/// Square icon-only button (gray fill) with a tooltip.
fn icon_button(
    t: &Theme,
    id: impl Into<ElementId>,
    glyph: Icon,
    tooltip: &'static str,
) -> Stateful<Div> {
    let hover = t.fill_hover;
    div()
        .id(id)
        .size(px(28.0))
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
        .h(px(60.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_1()
        .rounded(px(10.0))
        .text_size(size::tiny())
        .text_color(rgb(fg))
        .cursor_pointer()
        .child(icon(kind_icon(kind), px(24.0), fg))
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
    }
}

fn kind_label(kind: LayoutKind) -> &'static str {
    match kind {
        LayoutKind::Bottom => "하단 바",
        LayoutKind::Top => "상단 바",
        LayoutKind::Left => "좌측 열",
        LayoutKind::Right => "우측 열",
        LayoutKind::Grid => "그리드",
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
fn describe_ingest(view: &IngestView) -> String {
    match &view.state {
        IngestState::Connecting => "영상 연결 중…".into(),
        IngestState::Receiving => {
            let route = match view.stats.p2p {
                Some(true) => " · P2P",
                Some(false) => " · CDN",
                None => "",
            };
            let face = match (&view.stats.person, &view.stats.face) {
                (_, FaceState::Off | FaceState::Starting) => String::new(),
                (PersonState::Matched(s), _) => format!("우선 얼굴 {:.0}% · ", s * 100.0),
                (PersonState::Searching, _) => "우선 얼굴 안 보임 · ".into(),
                (PersonState::Unavailable(_), _) => "얼굴 인식 불가 · ".into(),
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
            .when(self.guide, |d| d.child(self.guide_overlay(&t, cx)))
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
                    .h(px(40.0))
                    .gap_1p5()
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
                            .w(px(34.0))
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
            let status = self.status_of(&s.id);
            let (mut meta, label) = describe(status);
            if let Some(view) = self.ingest_view(&s.id) {
                meta = format!("{} · {meta}", describe_ingest(view));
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
            let has_face = self.has_target(&s.id);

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
                            "우선 얼굴 정해짐 (눌러서 바꾸기)"
                        } else {
                            "우선 얼굴 정하기 (여러 명이 나올 때)"
                        },
                    )
                    .when(has_face, |d| d.bg(rgb(t.accent_weak)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select(&face_id, cx);
                        this.open_picker(&face_id, cx)
                    })),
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
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_visible(&vis_id, cx))),
                )
                .child(
                    icon_button(t, ("del", i), Icon::Close, "소스 삭제").on_click(
                        cx.listener(move |this, _, _, cx| this.remove_source(&del_id, cx)),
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
                    .child(caption(t, "1920×1080 · 투명 배경"))
                    .child(div().flex_1())
                    .child(caption(t, "슬롯 크기"))
                    .child(
                        segmented(t)
                            .items_center()
                            .child(
                                segment(t, "size-down", Some(Icon::Minus), "", false)
                                    .w(px(28.0))
                                    .px_0()
                                    .tooltip(tip("슬롯 작게"))
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.nudge_size(-20.0, cx)),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(56.0))
                                    .flex()
                                    .justify_center()
                                    .text_size(size::caption())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(if layout.kind == LayoutKind::Grid {
                                        "자동".to_string()
                                    } else {
                                        format!("{}px", layout.slot_size)
                                    }),
                            )
                            .child(
                                segment(t, "size-up", Some(Icon::Plus), "", false)
                                    .w(px(28.0))
                                    .px_0()
                                    .tooltip(tip("슬롯 크게"))
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.nudge_size(20.0, cx)),
                                    ),
                            ),
                    ),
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

    fn inspector(&self, t: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let layout = &self.layout;
        let kinds = [
            LayoutKind::Bottom,
            LayoutKind::Top,
            LayoutKind::Left,
            LayoutKind::Right,
            LayoutKind::Grid,
        ];
        let aspects = [
            Aspect::SQUARE,
            Aspect::FOUR_THREE,
            Aspect::SIXTEEN_NINE,
            Aspect::THREE_FOUR,
        ];

        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display);
        let rects = compute(layout, air.len());
        let selected = self
            .selected
            .as_deref()
            .and_then(|id| air.iter().position(|s| s.id == id))
            .map(|ix| (air[ix].name.clone(), air[ix].id.clone(), rects[ix]));

        card(t)
            .id("inspector")
            .w(px(INSPECTOR_W))
            .flex_none()
            .flex()
            .flex_col()
            .gap_5()
            .p(px(CARD_PAD))
            .overflow_y_scroll()
            .child(heading("레이아웃"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(caption(t, "배치"))
                    .child(div().flex().gap_1p5().children(kinds.into_iter().enumerate().map(
                        |(i, kind)| {
                            kind_tile(t, i, kind, layout.kind == kind).on_click(
                                cx.listener(move |this, _, _, cx| this.set_kind(kind, cx)),
                            )
                        },
                    ))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(caption(t, "모양"))
                    .child(
                        segmented(t)
                            .children(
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
            .when(layout.shape == SlotShape::Rect, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(caption(t, "슬롯 비율"))
                        .child(segmented(t).children(aspects.into_iter().enumerate().map(
                            |(i, aspect)| {
                                segment(
                                    t,
                                    ("aspect", i),
                                    None,
                                    format!("{}:{}", aspect.w, aspect.h),
                                    layout.aspect == aspect,
                                )
                                .flex_1()
                                .px_0()
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.set_aspect(aspect, cx)),
                                )
                            },
                        ))),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(caption(t, "이름 표시"))
                    .child(switch(t, "names", None, "", layout.names).on_click(cx.listener(
                        |this, _, _, cx| {
                            let on = !this.layout.names;
                            this.set_names(on, cx)
                        },
                    ))),
            )
            .child(divider(t))
            .child(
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
                            .child(switch(t, "face", None, "", self.face_follow).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.set_face_follow(!this.face_follow, cx)
                                }),
                            )),
                    )
                    .when(self.face_follow, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(caption(t, "얼굴 크기"))
                                .child(segmented(t).children(FaceSize::ALL.into_iter().map(
                                    |size| {
                                        segment(
                                            t,
                                            ("face-size", size as usize),
                                            None,
                                            size.label(),
                                            self.face_size == size,
                                        )
                                        .flex_1()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.set_face_size(size, cx)
                                        }))
                                    },
                                ))),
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
                                            segment(
                                                t,
                                                ("no-face", i),
                                                None,
                                                label,
                                                layout.no_face == mode,
                                            )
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
                            (false, _) => {
                                "방송 화면 전체를 슬롯 비율에 맞춰 가운데를 잘라 보여줘요."
                            }
                        },
                    )),
            )
            .child(divider(t))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(heading("선택한 슬롯"))
                    .child(match selected {
                        Some((name, id, r)) => div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .p_4()
                            .rounded(px(12.0))
                            .bg(rgb(t.fill))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(icon(Icon::Crop, px(16.0), t.accent))
                                    .child(div().font_weight(FontWeight::SEMIBOLD).child(name)),
                            )
                            .child(caption(t, format!("ch.sooplive.co.kr/{id}")))
                            .child(caption(
                                t,
                                format!("크롭 출력 {:.0}×{:.0}px", r.w, r.h),
                            ))
                            .child(self.person_block(t, &id, cx)),
                        None => hint(t, "미리보기에서 슬롯을 클릭하세요"),
                    }),
            )
            .child(divider(t))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(heading("출력"))
                    .child(self.spout_row(t, cx))
                    .child(
                        output_row(
                            t,
                            Icon::Globe,
                            "웹 소스",
                            "http://localhost:7777/out/main".into(),
                            false,
                        )
                        .child(badge("준비 중", t.fill, t.text_muted)),
                    ),
            )
    }

    /// Spout2 output: status line, on/off switch and how to add it in OBS.
    fn spout_row(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let (status, sending, failed) = match &self.output_state {
            None => (
                "GPU 장치를 만들지 못해 쓸 수 없어요".to_string(),
                false,
                true,
            ),
            Some(OutputState::Off) => ("꺼짐".to_string(), false, false),
            Some(OutputState::Starting) => ("준비 중…".to_string(), false, false),
            Some(OutputState::Sending {
                name: _,
                width,
                height,
                fps,
            }) => (
                if *fps >= 0.5 {
                    format!("{width}×{height} · {fps:.0}fps")
                } else {
                    format!("{width}×{height} · 변화 없음")
                },
                true,
                false,
            ),
            Some(OutputState::Failed(e)) => (format!("오류: {e}"), false, true),
        };
        let available = self.output_state.is_some();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                output_row(t, Icon::Broadcast, "OBS · Spout2", status.into(), sending)
                    .when(available, |d| {
                        d.child(switch(t, "spout", None, "", self.spout).on_click(cx.listener(
                            |this, _, _, cx| this.set_spout(!this.spout, cx),
                        )))
                    })
                    .when(!available, |d| {
                        d.child(badge("사용 불가", t.error_bg, t.error))
                    }),
            )
            .when(failed && available, |d| {
                d.child(hint(t, "5초 뒤에 다시 시도해요.").text_color(rgb(t.error)))
            })
            .when(self.spout && available, |d| {
                // The real name: another program may already use the default.
                let name = self.sender_label();
                d.child(hint(
                    t,
                    format!(
                        "OBS에서 소스 추가 → Spout2 Capture → {name} 을 고르고, Composite mode를 Default로 바꿔야 투명·반투명이 적용돼요. (기본값 Opaque는 검은 배경이 돼요.)"
                    ),
                ))
            })
    }

    /// Who this slot follows, with buttons to pick a person or go back to auto.
    fn person_block(&self, t: &Theme, id: &str, cx: &mut Context<Self>) -> Div {
        let picked = self.has_target(id);
        let status = match (picked, self.person_state(id)) {
            (false, _) => "우선 얼굴 없음: 가장 크게 보이는 얼굴".to_string(),
            (true, Some(PersonState::Matched(s))) => {
                format!("우선 얼굴 따라가는 중 · 일치 {:.0}%", s * 100.0)
            }
            (true, Some(PersonState::Searching)) => {
                "우선 얼굴이 안 보여서 다른 얼굴을 보여주는 중".to_string()
            }
            (true, Some(PersonState::Unavailable(e))) => format!("얼굴 인식 불가: {e}"),
            (true, _) => "우선 얼굴 따라가기".to_string(),
        };
        let (pick_id, clear_id) = (id.to_string(), id.to_string());
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(icon(Icon::Users, px(16.0), t.text_sub))
                    .child(
                        div()
                            .text_size(size::caption())
                            .text_color(rgb(if picked {
                                t.accent_weak_text
                            } else {
                                t.text_sub
                            }))
                            .child(status),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_1p5()
                    .child(
                        weak_button(
                            t,
                            "pick-person",
                            Icon::FaceScan,
                            if picked {
                                "다시 정하기"
                            } else {
                                "우선 얼굴 정하기"
                            },
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.open_picker(&pick_id, cx)),
                        ),
                    )
                    .when(picked, |d| {
                        d.child(plain_button(t, "auto-person", "우선 얼굴 해제").on_click(
                            cx.listener(move |this, _, _, cx| this.clear_target(&clear_id, cx)),
                        ))
                    }),
            )
    }

    /// Dialog over everything: a captured frame of the source with its faces
    /// boxed; clicking one makes that person the one to follow.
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
        // Frame size that fits the window with the dialog's chrome around it.
        let max_w = (vw - 160.0).clamp(320.0, 960.0);
        let max_h = (vh - 260.0).max(180.0);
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

        let frame = div()
            .relative()
            .w(px(fw))
            .h(px(fh))
            .rounded(px(12.0))
            .overflow_hidden()
            .bg(rgb(t.fill))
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
                        let usable = f.embedding.is_some();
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
                            })
                            .tooltip(tip(if usable {
                                "이 얼굴을 우선으로"
                            } else {
                                "얼굴이 작거나 가려져서 알아볼 수 없어요"
                            }))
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
            });

        let message: Option<(String, bool)> = match (&picker.error, &picker.view) {
            (Some(e), _) => Some((e.to_string(), true)),
            (None, Some(v)) if v.error.is_some() => Some((
                format!(
                    "얼굴 인식을 쓸 수 없어요: {}",
                    v.error.clone().unwrap_or_default()
                ),
                true,
            )),
            (None, Some(v)) if v.faces.is_empty() => {
                Some(("얼굴을 찾지 못했어요. 다시 캡처해 보세요.".into(), false))
            }
            _ => None,
        };

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x00000066))
            .occlude()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p_6()
                    .rounded(px(16.0))
                    .bg(rgb(t.surface))
                    .shadow_2xl()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
                                    .child("우선 얼굴 정하기"),
                            )
                            .child(caption(t, name))
                            .child(div().flex_1())
                            .child(icon_button(t, "picker-close", Icon::Close, "닫기").on_click(
                                cx.listener(|this, _, _, cx| this.close_picker(cx)),
                            )),
                    )
                    .child(frame)
                    .when_some(message, |d, (text, error)| {
                        d.child(
                            div()
                                .text_size(size::caption())
                                .text_color(rgb(if error { t.error } else { t.text_muted }))
                                .child(text),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().child(hint(
                                t,
                                "먼저 보여줄 사람의 얼굴을 누르세요. 그 사람이 보이면 그 얼굴을, 안 보이면 다른 얼굴을 따라가요.",
                            )))
                            .when(picked, |d| {
                                let id = picker.id.clone();
                                d.child(plain_button(t, "picker-auto", "우선 얼굴 해제").on_click(
                                    cx.listener(move |this, _, _, cx| this.clear_target(&id, cx)),
                                ))
                            })
                            .child(
                                weak_button(t, "picker-retake", Icon::Refresh, "다시 캡처")
                                    .on_click(cx.listener(|this, _, _, cx| this.recapture(cx))),
                            ),
                    ),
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

    /// How to get crewcam into OBS, shown when starting.
    fn guide_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let steps: [(&str, String); 4] = [
            (
                "방송인 추가",
                "왼쪽 소스의 「+ 추가」를 누르고 방송국 URL이나 아이디를 넣어요. 방송 중인 사람만 화면에 나와요."
                    .into(),
            ),
            (
                "OBS에 소스 추가",
                format!(
                    "OBS 소스 목록의 「+」 → 「Spout2 Capture」 → Spout Senders에서 「{}」을 골라요.",
                    self.sender_label()
                ),
            ),
            (
                "투명 배경 켜기",
                "같은 속성 창에서 Composite mode를 「Default」로 바꿔요. 기본값(Opaque)이면 배경이 검게 나와요."
                    .into(),
            ),
            (
                "얼굴 설정",
                "여러 명이 나오는 방송은 소스 줄의 얼굴 버튼으로 우선 얼굴을 정해요. 얼굴이 안 보이는 슬롯을 숨길지 검은 화면으로 둘지는 오른쪽 「얼굴 맞춤」에서 골라요."
                    .into(),
            ),
        ];
        let accent = t.accent;
        Self::dialog(
            t,
            520.0,
            div()
                .child(Self::dialog_title(
                    t,
                    Icon::Play,
                    "시작했어요",
                    icon_button(t, "guide-close", Icon::Close, "닫기")
                        .on_click(cx.listener(|this, _, _, cx| this.close_guide(cx))),
                ))
                .child(caption(
                    t,
                    "방송을 받아 OBS로 보내는 중이에요. OBS에 이렇게 추가하세요.",
                ))
                .children(steps.into_iter().enumerate().map(|(i, (title, body))| {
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
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id("skip-guide")
                                .flex()
                                .items_center()
                                .gap_2()
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_skip_guide(cx)))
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
                                .child(caption(t, "다음부터 보지 않기")),
                        )
                        .child(div().flex_1())
                        .child(
                            primary_button(t, "guide-ok", Icon::Check, "확인")
                                .on_click(cx.listener(|this, _, _, cx| this.close_guide(cx))),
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
