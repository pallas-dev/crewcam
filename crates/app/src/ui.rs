//! Rendering for the editor window: top bar, source list, preview canvas,
//! and the layout inspector. Styled after the Toss design system:
//! white cards with soft elevation on a gray-50 background, gray-filled
//! controls, Toss Blue only for the main action and selections, red only for
//! errors. Every color comes from [`Theme`].

use crate::{
    assets::{Icon, LOGO, icon},
    color::Hsv,
    editor::{ColorDrag, Editor, IngestView, SourceStatus, font_label},
    ingest::IngestState,
    state::{FaceSize, Faces, Sharpen},
    text_input::TextInput,
    theme::{Theme, ThemeMode, font, size},
};
use crewcam_layout::{
    Aspect, CANVAS, LayoutKind, NamePos, NameSide, NameWeight, NoFace, Rect, Side, SlotLayout,
    SlotShape, Split,
    order::{self, DropAction, SortMode},
};
use crewcam_output::OutputState;
use gpui::{
    AnyView, Context, Div, ElementId, Entity, FontWeight, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ObjectFit, Pixels, Point, RenderImage, SharedString, Stateful,
    Window, canvas, div, img, linear_color_stop, linear_gradient, prelude::*, px, relative, rgb,
    rgba, transparent_black, uniform_list,
};
use std::{cell::Cell, ops::Range, rc::Rc, sync::Arc};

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
fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut gpui::App) -> AnyView + 'static {
    let text: SharedString = text.into();
    move |_, cx| {
        let text = text.clone();
        cx.new(|_| Tooltip { text }).into()
    }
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

/// Name colours on offer; anything else comes from the picker.
const NAME_COLORS: [(u32, &str); 7] = [
    (0xFFFFFF, "흰색"),
    (0x000000, "검은색"),
    (0xFFD43B, "노랑"),
    (0xFF8FC7, "분홍"),
    (0xFF5C5C, "빨강"),
    (0x5CC8FF, "하늘"),
    (0x4BE0B0, "민트"),
];

fn pos_label(pos: NamePos) -> &'static str {
    match pos {
        NamePos::TopLeft => "왼쪽 위",
        NamePos::Top => "위 가운데",
        NamePos::TopRight => "오른쪽 위",
        NamePos::Left => "왼쪽 가운데",
        NamePos::Center => "가운데",
        NamePos::Right => "오른쪽 가운데",
        NamePos::BottomLeft => "왼쪽 아래",
        NamePos::Bottom => "아래 가운데",
        NamePos::BottomRight => "오른쪽 아래",
    }
}

/// Puts a flex container's content at column `col` and row `row` (0 start,
/// 1 centre, 2 end).
fn align<E: Styled>(e: E, col: u8, row: u8) -> E {
    let e = match col {
        0 => e.justify_start(),
        1 => e.justify_center(),
        _ => e.justify_end(),
    };
    match row {
        0 => e.items_start(),
        1 => e.items_center(),
        _ => e.items_end(),
    }
}

/// A slot's name in the preview, aligned in `area` as the output does it
/// (`area` in canvas pixels from the enclosing element, `scale` to preview).
fn name_tag(
    layout: &SlotLayout,
    area: Rect,
    (col, row): (u8, u8),
    scale: f32,
    name: SharedString,
) -> Div {
    let color = layout.name_color.0;
    // The outline, as copies of the text around it.
    let shade = if crewcam_output::luma(color) > 0.45 {
        0x00000066
    } else {
        0xFFFFFF80
    };
    let px_size = (layout.name_px * scale).max(6.0);
    let thicken = px_size * layout.name_weight.thicken();
    let copies = |o: f32, color: gpui::Rgba| {
        [(o, 0.0), (-o, 0.0), (0.0, o), (0.0, -o)].map(|(x, y)| {
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .size_full()
                .truncate()
                .text_color(color)
                .child(name.clone())
        })
    };
    let outline = copies((px_size * 0.06).max(0.5) + thicken, rgba(shade));
    let thick = (thicken > 0.0).then(|| copies(thicken, rgb(color)));
    let text = div()
        .relative()
        .max_w_full()
        .text_size(px(px_size))
        .line_height(relative(1.3))
        .font_weight(match layout.name_weight {
            NameWeight::Regular => FontWeight::NORMAL,
            NameWeight::Bold => FontWeight::BOLD,
            NameWeight::Heavy => FontWeight::BLACK,
        })
        .when_some(layout.name_font.clone(), |d, f| d.font_family(f))
        .children(outline)
        .children(thick.into_iter().flatten())
        .child(
            div()
                .relative()
                .truncate()
                .text_color(rgb(color))
                .child(name.clone()),
        );
    align(
        div()
            .absolute()
            .left(px(area.x * scale))
            .top(px(area.y * scale))
            .w(px(area.w * scale))
            .h(px(area.h * scale))
            .flex(),
        col,
        row,
    )
    .child(text)
}

/// `image` stretched over `w`×`h`, its two parts separately if it is `split`,
/// as the output lays a frame over a slot.
fn laid_over(image: Arc<RenderImage>, split: Option<Split>, (w, h): (f32, f32)) -> Vec<Div> {
    let parts = match split {
        None => vec![((0.0, 1.0), (0.0, 1.0))],
        Some(s) => vec![((0.0, s.from), (0.0, s.to)), ((s.from, 1.0), (s.to, 1.0))],
    };
    let vertical = split.is_none_or(|s| s.vertical);
    let len = if vertical { h } else { w };
    parts
        .into_iter()
        .filter(|((a, b), _)| b > a)
        .map(|((from, until), (start, end))| {
            // Show this part's stretch of the picture through a window.
            let full = (end - start) / (until - from) * len;
            let picture = img(image.clone()).absolute().object_fit(ObjectFit::Fill);
            let window = div().absolute().overflow_hidden();
            if vertical {
                window
                    .left_0()
                    .w(px(w))
                    .top(px(start * len))
                    .h(px((end - start) * len))
                    .child(picture.left_0().w(px(w)).top(px(-from * full)).h(px(full)))
            } else {
                window
                    .top_0()
                    .h(px(h))
                    .left(px(start * len))
                    .w(px((end - start) * len))
                    .child(picture.top_0().h(px(h)).left(px(-from * full)).w(px(full)))
            }
        })
        .collect()
}

/// Remembers in `bounds` where the enclosing element was drawn.
fn track(bounds: Rc<Cell<gpui::Bounds<Pixels>>>) -> impl IntoElement {
    canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
        .absolute()
        .size_full()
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
/// A tick box with its label; the caller adds the click.
fn checkbox(t: &Theme, id: &'static str, checked: bool, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .child(
            div()
                .size(px(18.0))
                .rounded(px(5.0))
                .flex()
                .items_center()
                .justify_center()
                .map(|d| {
                    if checked {
                        d.bg(rgb(t.accent))
                            .child(icon(Icon::Check, px(14.0), t.on_accent))
                    } else {
                        d.border_1().border_color(rgb(t.text_faint))
                    }
                }),
        )
        .child(caption(t, label))
}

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

/// Badge for a source row, and a line under the name only when something
/// is wrong (the badge says the rest).
fn describe(status: &SourceStatus) -> (Option<String>, &'static str) {
    match status {
        SourceStatus::Checking => (None, "확인 중"),
        SourceStatus::Live { .. } => (None, "LIVE"),
        SourceStatus::LoginRequired => (Some("로그인 필요 (연령 제한 등)".into()), "LIVE"),
        SourceStatus::Offline => (None, "OFF"),
        SourceStatus::Error(e) => (Some(format!("조회 실패: {e}")), "오류"),
    }
}

/// From this much enlargement on, a slot looks noticeably soft.
const SOFT_ZOOM: f32 = 1.5;

/// A line under a source's name when its video is in trouble.
fn describe_ingest(view: &IngestView) -> Option<String> {
    match &view.state {
        IngestState::Connecting | IngestState::Receiving => None,
        // The reason, e.g. that SOOP Live is not installed (retried on its own).
        IngestState::Retrying(e) => Some(e.clone()),
        IngestState::Ended => Some("영상 없음".into()),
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
/// Vertical space taken by everything except the canvas: top bar,
/// paddings, the title row, the size bar and the gaps between them.
const CENTER_CHROME_H: f32 =
    57.0 + BODY_PAD * 2.0 + CARD_PAD * 2.0 + FRAME_PAD * 2.0 + 32.0 + 16.0 + CONTROL_H + 16.0;

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme(window);
        for input in [
            &self.input,
            &self.rename_input,
            &self.concept_input,
            &self.font_input,
            &self.size_input,
            &self.gap_input,
            &self.name_px_input,
            &self.name_gap_input,
            &self.hex_input,
        ] {
            input.update(cx, |input, _| input.theme = t);
        }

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
                    .child(self.center(&t, preview, window.scale_factor(), cx))
                    .child(self.inspector(&t, cx)),
            )
            .relative()
            // A drag in the colour picker goes on outside it.
            .when(self.color_drag.is_some(), |d| {
                d.on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                    if e.dragging() {
                        this.color_move(e.position, cx)
                    } else {
                        this.color_up(cx)
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.color_up(cx)),
                )
            })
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
            .when(self.link_open, |d| d.child(self.link_overlay(&t, cx)))
            .when(self.about_open, |d| d.child(self.about_overlay(&t, cx)))
            .when(self.update.is_some(), |d| {
                d.child(self.update_overlay(&t, cx))
            })
            .when(self.soop_missing, |d| d.child(self.soop_overlay(&t, cx)))
            .when(self.ai_prompt_open, |d| {
                d.child(self.ai_prompt_overlay(&t, cx))
            })
            .when(self.close_prompt, |d| d.child(self.close_overlay(&t, cx)))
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
                    .tooltip(tip("방송 받기와 송출을 멈춰요"))
                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
            } else {
                primary_button(t, "start", Icon::Play, "시작")
                    .tooltip(tip("방송을 받아 Spout2로 보내기 시작해요"))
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
                meta = meta.or_else(|| describe_ingest(view));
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
                        .when_some(meta, |d, meta| {
                            // Full text on hover: reasons can be longer than the row.
                            let full = meta.clone();
                            d.child(
                                div()
                                    .id(("meta", i))
                                    .text_size(size::tiny())
                                    .text_color(rgb(t.text_muted))
                                    .truncate()
                                    .tooltip(tip(full))
                                    .child(meta),
                            )
                        }),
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
                                if has_region {
                                    "우선 구역 정해짐 (눌러서 바꾸기)"
                                } else {
                                    "우선 구역 정하기 (여러 명이 나올 때)"
                                },
                            )
                            .when(has_region, |d| d.bg(rgb(t.accent_weak)))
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
            .child(div().flex_1())
            .child(
                div().flex().child(
                    div()
                        .id("about")
                        .cursor_pointer()
                        .hover(|s| s.text_color(rgb(t.text_sub)))
                        .text_size(size::tiny())
                        .text_color(rgb(t.text_muted))
                        .child(format!("crewcam {} · 라이선스", crate::update::CURRENT))
                        .on_click(cx.listener(|this, _, _, cx| this.show_about(true, cx))),
                ),
            )
    }

    /// `dots`: device pixels per pixel.
    fn center(&self, t: &Theme, (pw, ph): (f32, f32), dots: f32, cx: &mut Context<Self>) -> Div {
        let layout = &self.layout;
        let circle = layout.shape == SlotShape::Circle;
        let scale = pw / CANVAS.0;
        let theme = *t;
        // Hairline between slots that touch.
        let slot_edge = if t.is_dark { 0xFFFFFF14 } else { 0x0000001A };

        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display);
        let names: Vec<&str> = air.iter().map(|s| s.name.as_str()).collect();
        let placed = self.placement(&names);

        let slots = air
            .iter()
            .zip(&placed.slots)
            .enumerate()
            .map(|(i, (s, p))| {
                // Under the edge of a name plate, as in the output, so that no
                // line shows between the two.
                let under = if placed.split.is_some() {
                    2.0 / scale
                } else {
                    0.0
                };
                let mut r = p.video;
                if p.name.y > p.video.bottom() {
                    r.h += under;
                } else if p.name.x > p.video.right() {
                    r.w += under;
                } else if p.name.bottom() < p.video.y {
                    (r.y, r.h) = (r.y - under, r.h + under);
                } else if p.name.right() < p.video.x {
                    (r.x, r.w) = (r.x - under, r.w + under);
                }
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
                    .drag_over::<SlotDrag>(move |st, _, _, _| {
                        st.border_2().border_color(rgb(accent))
                    })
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
            });

        // Over the slots, unclipped, as the output lays them: the canvas where
        // the video would show outside the border, the frame (it may reach into
        // a circle's corners), then the name. The number stays on top.
        let frame: Vec<Arc<RenderImage>> = self
            .frame
            .iter()
            .flat_map(|f| {
                let width = placed.slots.first().map_or(1.0, |p| p.frame.w);
                let picture = f.image(width * scale * dots);
                f.cover(t.is_dark).into_iter().chain([picture])
            })
            .collect();
        let decor = air
            .iter()
            .zip(&placed.slots)
            .enumerate()
            .map(|(i, (s, p))| {
                let r = p.frame;
                let faceless = self.faceless(&s.id);
                let left_out = faceless && layout.no_face != NoFace::Black;
                let selected = self.selected.as_deref() == Some(s.id.as_str());
                div()
                    .absolute()
                    .left(px(r.x * scale))
                    .top(px(r.y * scale))
                    .w(px(r.w * scale))
                    .h(px(r.h * scale))
                    .when(!left_out, |d| {
                        let size = (r.w * scale, r.h * scale);
                        d.children(
                            frame
                                .iter()
                                .flat_map(|i| laid_over(i.clone(), placed.split, size)),
                        )
                    })
                    .when(layout.names && !left_out, |d| {
                        let area = Rect {
                            x: p.name.x - r.x,
                            y: p.name.y - r.y,
                            ..p.name
                        };
                        d.child(name_tag(
                            layout,
                            area,
                            placed.align,
                            scale,
                            s.name.clone().into(),
                        ))
                    })
                    .child(
                        div()
                            .absolute()
                            .left(px((p.video.x - r.x) * scale + 4.0))
                            .top(px((p.video.y - r.y) * scale + 4.0))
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
                    .when_some(self.max_zoom().filter(|&z| z >= SOFT_ZOOM), |d, z| {
                        d.child(div().flex_1()).child(
                            div()
                                .id("zoom-warn")
                                .text_size(size::caption())
                                .text_color(rgb(t.warn))
                                .child(format!("원본보다 {z:.1}배 키워서 흐려요"))
                                .tooltip(tip(
                                    "방송 화면에서 얼굴 부분이 작아서 늘려 보내고 있어요. 슬롯 크기를 줄이거나 얼굴 크기를 「작게」로 하면 선명해져요.",
                                )),
                        )
                    }),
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
                            .children(slots)
                            .children(decor),
                    ),
            )
            .child(self.size_bar(t, cx))
    }

    /// Under the preview: slot size (auto, or −/+/typed) and the gap between slots.
    fn size_bar(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let label = |text: &'static str| {
            div()
                .flex_none()
                .text_size(size::caption())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(t.text_sub))
                .child(text)
        };
        div()
            .h(px(CONTROL_H))
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .child(label("슬롯 크기"))
            .child(
                chip(t, "size-auto", "자동", self.layout.auto_size)
                    .tooltip(tip(
                        "방송인 수에 맞춰 크기를 정해요. −·+나 숫자를 넣으면 직접 정해요",
                    ))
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
            ))
            .child(div().w(px(16.0)).flex_none())
            .child(label("슬롯 간격"))
            .child(self.stepper(t, "gap", self.gap_input.clone(), 4.0, Self::nudge_gap, cx))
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

        let body = div()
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
                section("모양").child(
                    segmented(t).children(
                        [(SlotShape::Rect, "사각형"), (SlotShape::Circle, "원형")]
                            .into_iter()
                            .map(|(shape, label)| {
                                segment(t, label, None, label, layout.shape == shape)
                                    .flex_1()
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.set_shape(shape, cx)
                                        }),
                                    )
                            }),
                    ),
                ),
            )
            .child(section("슬롯 비율").child(segmented(t).children(
                aspects.into_iter().enumerate().map(|(i, aspect)| {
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
                            d.on_click(
                                cx.listener(move |this, _, _, cx| this.set_aspect(aspect, cx)),
                            )
                        }
                    })
                }),
            )))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(caption(t, "이름 표시"))
                    .child(segmented(t).children([(true, "켜기"), (false, "끄기")].map(
                        |(on, label)| {
                            segment(t, ("names", on as usize), None, label, layout.names == on)
                                .flex_1()
                                .on_click(cx.listener(move |this, _, _, cx| this.set_names(on, cx)))
                        },
                    ))),
            )
            .when(layout.names, |d| d.child(self.name_section(t, cx)))
            .child(self.frame_section(t, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(caption(t, "선명도"))
                    .child(segmented(t).children(Sharpen::ALL.into_iter().map(|s| {
                        segment(
                            t,
                            ("sharpen", s as usize),
                            None,
                            s.label(),
                            self.sharpen == s,
                        )
                        .flex_1()
                        .tooltip(tip(match s {
                            Sharpen::Off => "방송 화면 그대로 보내요",
                            Sharpen::Low => "작은 웹캠을 키울 때 흐려지는 걸 살짝 보정해요",
                            Sharpen::High => {
                                "더 또렷하게. 화질이 낮은 방송은 노이즈가 도드라질 수 있어요"
                            }
                        }))
                        .on_click(cx.listener(move |this, _, _, cx| this.set_sharpen(s, cx)))
                    }))),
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

    /// Where names go and how they look; shown while names are on.
    fn name_section(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let layout = &self.layout;
        let section =
            |label: &'static str| div().flex().flex_col().gap_2().child(caption(t, label));
        let middle = layout.name_pos == NamePos::Center;

        // 3×3 spots, each cell showing a little bar where the name would sit.
        let spots = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_1()
            .p_1()
            .rounded(px(8.0))
            .bg(rgb(t.fill))
            .children(NamePos::ALL.chunks(3).enumerate().map(|(row, spots)| {
                div()
                    .flex()
                    .gap_1()
                    .children(spots.iter().enumerate().map(|(col, &pos)| {
                        let on = layout.name_pos == pos;
                        let hover = t.fill_hover;
                        let cell = div()
                            .id(("name-pos", row * 3 + col))
                            .w(px(34.0))
                            .h(px(24.0))
                            .p(px(4.0))
                            .flex()
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .bg(rgb(if on { t.accent } else { t.elevated }))
                            .when(!on, |d| d.hover(move |s| s.bg(rgb(hover))))
                            .tooltip(tip(pos_label(pos)))
                            .on_click(cx.listener(move |this, _, _, cx| this.set_name_pos(pos, cx)))
                            .child(div().w(px(12.0)).h(px(4.0)).rounded(px(2.0)).bg(rgb(if on {
                                t.on_accent
                            } else {
                                t.text_faint
                            })));
                        align(cell, col as u8, row as u8)
                    }))
            }));
        let sides = segmented(t).children(
            [(NameSide::Inside, "안쪽"), (NameSide::Outside, "바깥쪽")]
                .into_iter()
                .enumerate()
                .map(|(i, (side, label))| {
                    let on = if middle {
                        side == NameSide::Inside
                    } else {
                        layout.name_side == side
                    };
                    segment(t, ("name-side", i), None, label, on)
                        .flex_1()
                        .map(|d| {
                            if middle && side == NameSide::Outside {
                                d.opacity(0.35)
                                    .cursor_default()
                                    .tooltip(tip("가운데는 늘 슬롯 안쪽이에요"))
                            } else {
                                d.on_click(
                                    cx.listener(move |this, _, _, cx| this.set_name_side(side, cx)),
                                )
                            }
                        })
                }),
        );
        let side_hint = if middle {
            "가운데는 늘 슬롯 안쪽이에요"
        } else if layout.name_side == NameSide::Outside {
            "영상 바깥에 이름 칸이 생기고, 그만큼 영상과 옆 슬롯이 밀려나요"
        } else {
            "영상 위, 고른 자리에 나와요"
        };

        let ring = |d: Stateful<Div>, on: bool| {
            if on {
                d.border_2().border_color(rgb(t.accent))
            } else {
                d.border_1().border_color(rgb(t.border))
            }
        };
        let color = layout.name_color.0;
        let custom = !NAME_COLORS.iter().any(|(c, _)| *c == color);
        let swatch = |id: usize| {
            div()
                .id(("name-color", id))
                .size(px(26.0))
                .flex_none()
                .rounded_full()
                .cursor_pointer()
        };
        // The last one is whatever was picked by hand, or a plus.
        let own = swatch(NAME_COLORS.len())
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(if custom { color } else { t.fill }))
            .child(icon(
                Icon::Plus,
                px(14.0),
                match custom {
                    true if crewcam_output::luma(color) > 0.45 => 0x191F28,
                    true => 0xFFFFFF,
                    false => t.text_sub,
                },
            ))
            .tooltip(tip("직접 고르기"))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_color(cx)));
        let swatches = div()
            .flex()
            .justify_between()
            .children(NAME_COLORS.into_iter().enumerate().map(|(i, (c, label))| {
                ring(swatch(i), color == c)
                    .bg(rgb(c))
                    .tooltip(tip(label))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_name_color(c, cx)))
            }))
            .child(ring(own, custom || self.color_open));

        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(
                section("이름 위치").child(
                    div().flex().gap_3().child(spots).child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(sides)
                            .child(hint(t, side_hint)),
                    ),
                ),
            )
            .child(section("테두리와의 거리").child(self.stepper(
                t,
                "name-gap",
                self.name_gap_input.clone(),
                2.0,
                Self::nudge_name_gap,
                cx,
            )))
            .child(section("글자 크기").child(self.stepper(
                t,
                "name-px",
                self.name_px_input.clone(),
                2.0,
                Self::nudge_name_px,
                cx,
            )))
            .child(section("글자 굵기").child(segmented(t).children(
                NameWeight::ALL.into_iter().map(|w| {
                    let (label, weight) = match w {
                        NameWeight::Regular => ("보통", FontWeight::NORMAL),
                        NameWeight::Bold => ("굵게", FontWeight::BOLD),
                        NameWeight::Heavy => ("더 굵게", FontWeight::BLACK),
                    };
                    segment(
                        t,
                        ("name-weight", w as usize),
                        None,
                        label,
                        layout.name_weight == w,
                    )
                    .flex_1()
                    .font_weight(weight)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_name_weight(w, cx)))
                }),
            )))
            .child(
                section("글자 색")
                    .child(swatches)
                    .when(self.color_open, |d| d.child(self.color_picker(t, cx))),
            )
            .child(section("폰트").child(self.font_picker(t, cx)))
    }

    /// Saturation and value in a square, hue in a bar, and the colour as hex.
    fn color_picker(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let Hsv { h, s, v } = self.hsv;
        let pure = |h: f32| rgb(Hsv { h, s: 1.0, v: 1.0 }.to_rgb());
        let handle = |x: f32, y: f32, fill: gpui::Rgba| {
            div()
                .absolute()
                .left(relative(x))
                .top(relative(y))
                .size(px(16.0))
                .ml(px(-8.0))
                .mt(px(-8.0))
                .rounded_full()
                .border_2()
                .border_color(rgb(0xFFFFFF))
                .bg(fill)
                .shadow_md()
        };
        let square = div()
            .id("color-square")
            .relative()
            .mt_1()
            .h(px(130.0))
            .rounded(px(8.0))
            .bg(pure(h))
            .cursor_crosshair()
            // White from the left, then black from below, over the pure hue.
            .child(
                div()
                    .absolute()
                    .size_full()
                    .rounded(px(8.0))
                    .bg(linear_gradient(
                        90.0,
                        linear_color_stop(rgb(0xFFFFFF), 0.0),
                        linear_color_stop(rgba(0xFFFFFF00), 1.0),
                    )),
            )
            .child(
                div()
                    .absolute()
                    .size_full()
                    .rounded(px(8.0))
                    .bg(linear_gradient(
                        180.0,
                        linear_color_stop(rgba(0x00000000), 0.0),
                        linear_color_stop(rgb(0x000000), 1.0),
                    )),
            )
            .child(track(self.square_bounds.clone()))
            .child(handle(s, 1.0 - v, rgb(self.hsv.to_rgb())))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    this.color_down(ColorDrag::Square, e.position, cx)
                }),
            );
        let hue = div()
            .id("color-hue")
            .relative()
            .h(px(14.0))
            .flex()
            .cursor_pointer()
            .children((0..6).map(|i| {
                let at = i as f32 / 6.0;
                div()
                    .flex_1()
                    .when(i == 0, |d| d.rounded_l(px(7.0)))
                    .when(i == 5, |d| d.rounded_r(px(7.0)))
                    .bg(linear_gradient(
                        90.0,
                        linear_color_stop(pure(at), 0.0),
                        linear_color_stop(pure(at + 1.0 / 6.0), 1.0),
                    ))
            }))
            .child(track(self.hue_bounds.clone()))
            .child(handle(h, 0.5, pure(h)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    this.color_down(ColorDrag::Hue, e.position, cx)
                }),
            );
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(square)
            .child(hue)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .size(px(CONTROL_H))
                            .flex_none()
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(rgb(t.border))
                            .bg(rgb(self.layout.name_color.0)),
                    )
                    .child(div().w(px(96.0)).child(self.hex_input.clone()))
                    .child(hint(t, "색 코드로도 넣을 수 있어요")),
            )
    }

    /// The font in use; pressed, a search and the list of installed ones.
    fn font_picker(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        const ROW: f32 = 34.0;
        /// Rows shown at once; more scroll.
        const SHOWN: usize = 7;
        let label = |font: Option<&str>| match font {
            Some(f) => SharedString::from(font_label(f)),
            None => "기본".into(),
        };
        // Names are in the app's own font (some fonts have no letters); a
        // sample next to them shows the look.
        let sample = |font: Option<&str>, color: u32| {
            div()
                .flex_none()
                .text_color(rgb(color))
                .when_some(font.map(str::to_string), |d, f| d.font_family(f))
                .child("가나 Aa")
        };
        let current = self.layout.name_font.clone();
        let hover = t.fill_hover;
        let field = div()
            .id("font-field")
            .h(px(CONTROL_H))
            .px(px(12.0))
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(8.0))
            .bg(rgb(t.fill))
            .hover(move |s| s.bg(rgb(hover)))
            .cursor_pointer()
            .text_size(size::caption())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(label(current.as_deref())),
            )
            .child(sample(current.as_deref(), t.text_muted))
            .child(icon(Icon::ChevronDown, px(16.0), t.text_sub))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_fonts(window, cx)));
        if !self.font_open {
            return div().child(field);
        }

        let fonts = Rc::new(self.listed_fonts(cx));
        let count = fonts.len();
        let theme = *t;
        let rows = uniform_list(
            "font-list",
            count,
            cx.processor(move |_, range: Range<usize>, _, cx| {
                let t = &theme;
                range
                    .map(|i| {
                        let font = fonts[i].clone();
                        let on = font.as_deref() == current.as_deref();
                        let hover = t.fill_hover;
                        div()
                            .id(("font", i))
                            .h(px(ROW))
                            .w_full()
                            .px(px(10.0))
                            .flex()
                            .items_center()
                            .gap_2()
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .text_size(size::caption())
                            .map(|d| {
                                if on {
                                    d.bg(rgb(t.accent_weak))
                                        .text_color(rgb(t.accent_weak_text))
                                        .font_weight(FontWeight::SEMIBOLD)
                                } else {
                                    d.hover(move |s| s.bg(rgb(hover)))
                                }
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(label(font.as_deref())),
                            )
                            .child(sample(font.as_deref(), t.text_sub))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.pick_font(font.clone(), cx)),
                            )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .h(px(ROW * count.clamp(1, SHOWN) as f32));
        div().flex().flex_col().gap_1p5().child(field).child(
            div()
                .p(px(6.0))
                .flex()
                .flex_col()
                .gap_1p5()
                .rounded(px(10.0))
                .border_1()
                .border_color(rgb(t.border))
                .bg(rgb(t.elevated))
                .child(self.font_input.clone())
                .map(|d| {
                    if count == 0 {
                        d.child(div().p_2().child(hint(t, "맞는 폰트가 없어요")))
                    } else {
                        // GPUI hands a scroll on to whatever is behind, which
                        // would move the inspector along with the list.
                        d.child(
                            div()
                                .when(count > SHOWN, |d| {
                                    d.on_scroll(|_, _, cx| cx.stop_propagation())
                                })
                                .child(rows),
                        )
                    }
                }),
        )
    }

    /// Why the frame in use may look off in these slots, if it may.
    fn frame_warning(&self) -> Option<&'static str> {
        self.frame.as_ref()?;
        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display);
        let names: Vec<&str> = air.iter().map(|s| s.name.as_str()).collect();
        let placed = self.placement(&names);
        let slot = placed.slots.first()?;
        if placed.stretch > 1.35 {
            Some(
                "프레임 그림과 슬롯의 비율이 달라서 늘어나 보여요. 슬롯 비율·글자 크기·거리를 바꾸거나 「AI 생성 프롬프트」로 지금 비율에 맞게 만들어 보세요.",
            )
        } else if slot.video.w < crate::frame::SMALL {
            Some(
                "슬롯이 작아서 자잘한 장식이 뭉개져 보일 수 있어요. 슬롯 크기를 200px 이상으로 키우거나 단순한 프레임을 써 보세요.",
            )
        } else {
            None
        }
    }

    /// What to know about the frame in use, given where names go.
    fn frame_note(&self) -> &'static str {
        let Some(f) = &self.frame else {
            return "가운데가 투명한 PNG를 슬롯마다 크기에 맞춰 씌워요. 테두리 바깥은 알아서 투명하게 지워요.";
        };
        let edges = f.output.edges();
        let plate = [Side::Bottom, Side::Top, Side::Left, Side::Right]
            .into_iter()
            .find(|&s| edges.has_plate(s));
        match (self.layout.name_strip(), plate) {
            (Some(s), Some(_)) if edges.has_plate(s) => {
                "프레임의 이름 칸에 이름이 들어가요. 칸 크기는 글자 크기와 거리에 맞춰져요."
            }
            (_, Some(Side::Bottom)) => {
                "아래에 이름 칸이 있는 프레임이에요. 이름을 아래쪽·바깥쪽으로 하면 칸에 들어가요."
            }
            (_, Some(Side::Top)) => {
                "위에 이름 칸이 있는 프레임이에요. 이름을 위쪽·바깥쪽으로 하면 칸에 들어가요."
            }
            (_, Some(_)) => {
                "옆에 이름 칸이 있는 프레임이에요. 이름을 그쪽 옆·바깥쪽으로 하면 칸에 들어가요."
            }
            (Some(_), None) if self.layout.shape == SlotShape::Circle => {
                "이름 칸이 없는 원형 프레임이라 영상만 감싸요. 이름까지 감싸려면 「AI 생성 프롬프트」로 새로 만들어 보세요."
            }
            (Some(_), None) => {
                "테두리가 이름까지 감싸요. 이름 뒤에 배경까지 깔려면 「AI 생성 프롬프트」로 이름 칸이 있는 프레임을 만들어 보세요."
            }
            (None, None) => {
                "슬롯 크기에 맞춰 씌우고, 테두리 바깥으로 나온 방송 화면은 투명하게 지워요."
            }
        }
    }

    /// 「프레임」: a PNG laid over every slot.
    fn frame_section(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let ai = plain_button(t, "frame-ai", "AI 생성 프롬프트")
            .on_click(cx.listener(|this, _, window, cx| this.open_ai_prompt(window, cx)));
        let body = match &self.frame {
            None => div()
                .flex()
                .gap_2()
                .child(
                    weak_button(t, "frame-pick", Icon::Plus, "PNG 불러오기")
                        .flex_1()
                        .on_click(cx.listener(|this, _, _, cx| this.pick_frame(cx))),
                )
                .child(ai.flex_1()),
            Some(f) => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .size(px(CONTROL_H))
                                .flex_none()
                                .rounded(px(6.0))
                                .bg(rgb(t.fill))
                                .child(
                                    img(f.image(CONTROL_H * 2.0))
                                        .size_full()
                                        .object_fit(ObjectFit::Contain),
                                ),
                        )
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
                                        .truncate()
                                        .child(f.name()),
                                )
                                .child(
                                    caption(t, format!("{}×{}", f.width, f.height))
                                        .whitespace_nowrap(),
                                ),
                        )
                        .child(
                            plain_button(t, "frame-change", "바꾸기")
                                .on_click(cx.listener(|this, _, _, cx| this.pick_frame(cx))),
                        )
                        .child(
                            plain_button(t, "frame-clear", "없애기")
                                .on_click(cx.listener(|this, _, _, cx| this.clear_frame(cx))),
                        ),
                )
                .child(ai),
        };
        let note: Div = match (&self.frame_error, &self.frame) {
            (Some(e), _) => div()
                .text_size(size::caption())
                .text_color(rgb(t.error))
                .child(e.clone()),
            (None, Some(f)) if !f.clear => div()
                .text_size(size::caption())
                .text_color(rgb(t.warn))
                .child("가운데가 투명하지 않아서 얼굴이 가려질 수 있어요. 가운데가 비어 있는 PNG를 써 주세요."),
            _ => div()
                .flex()
                .flex_col()
                .gap_1()
                .child(hint(t, self.frame_note()))
                .when_some(self.frame_warning(), |d, w| {
                    d.child(
                        div()
                            .text_size(size::caption())
                            .text_color(rgb(t.warn))
                            .child(w),
                    )
                }),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(caption(t, "프레임"))
            .child(body)
            .child(note)
    }

    /// 「AI 생성 프롬프트」: an English prompt for an image AI, from a concept.
    fn ai_prompt_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let prompt = self.ai_prompt(cx);
        let empty = self.concept_input.read(cx).text().trim().is_empty();
        Self::dialog(
            t,
            580.0,
            div()
                .child(Self::dialog_title(
                    t,
                    Icon::Pencil,
                    "AI로 프레임 만들기",
                    icon_button(t, "ai-close", Icon::Close, "닫기")
                        .on_click(cx.listener(|this, _, _, cx| this.close_ai_prompt(cx))),
                ))
                .child(
                    div()
                        .text_size(size::caption())
                        .text_color(rgb(t.text_sub))
                        .line_height(px(20.0))
                        .child("컨셉만 적으면 ChatGPT 같은 이미지 AI에 붙여 넣을 영어 프롬프트가 완성돼요. 슬롯 모양·비율, 이름 위치, 글자 크기·색, 거리는 지금 설정대로 들어가고 바꾸면 따라 바뀌어요."),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(caption(t, "컨셉"))
                        .child(self.concept_input.clone()),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(caption(t, "프롬프트 (영어 가이드라인 + 컨셉)"))
                        .child(
                            div()
                                .id("ai-prompt-text")
                                .max_h(px(240.0))
                                .overflow_y_scroll()
                                .p_3()
                                .rounded(px(8.0))
                                .bg(rgb(t.fill))
                                .text_size(size::tiny())
                                .line_height(px(18.0))
                                .text_color(rgb(t.text_sub))
                                .child(prompt),
                        ),
                )
                .child(hint(
                    t,
                    "1. 프롬프트 복사  2. ChatGPT에 붙여 넣고 이미지 만들기  3. 받은 PNG를 「PNG 불러오기」로 넣기",
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1())
                        .child(
                            plain_button(t, "ai-cancel", "닫기")
                                .on_click(cx.listener(|this, _, _, cx| this.close_ai_prompt(cx))),
                        )
                        .child(
                            primary_button(
                                t,
                                "ai-copy",
                                Icon::Check,
                                if self.ai_prompt_copied {
                                    "복사했어요"
                                } else {
                                    "프롬프트 복사"
                                },
                            )
                            .map(|d| {
                                if empty {
                                    d.opacity(0.4)
                                        .cursor_default()
                                        .tooltip(tip("먼저 컨셉을 적어 주세요"))
                                } else {
                                    d.on_click(
                                        cx.listener(|this, _, _, cx| this.copy_ai_prompt(cx)),
                                    )
                                }
                            }),
                        ),
                ),
        )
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
                    ),
            )
            .child(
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
            .child(hint(
                t,
                match layout.no_face {
                    NoFace::Hide => {
                        "방송 화면에서 얼굴을 찾아 슬롯마다 따라가요. 얼굴이 몇 초 동안 안 보이면 그 슬롯은 출력에서 빠지고 자리는 비워 둬요."
                    }
                    NoFace::Black => {
                        "방송 화면에서 얼굴을 찾아 슬롯마다 따라가요. 얼굴이 몇 초 동안 안 보이면 그 슬롯을 검은 화면으로 내보내요."
                    }
                },
            ))
            .children(
                [
                    ("ignore-pop-ups", "영상풍선 얼굴 무시", self.ignore.pop_ups),
                    ("ignore-guests", "합방 얼굴 무시", self.ignore.guests),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (key, label, now))| {
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(caption(t, label))
                        .child(segmented(t).children([(true, "켜기"), (false, "끄기")].map(
                            |(on, label)| {
                                segment(t, (key, on as usize), None, label, now == on)
                                    .flex_1()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let mut ignore = this.ignore;
                                        if i == 0 {
                                            ignore.pop_ups = on;
                                        } else {
                                            ignore.guests = on;
                                        }
                                        this.set_ignore(ignore, cx)
                                    }))
                            },
                        )))
                })
                .collect::<Vec<_>>(),
            )
            .child(hint(
                t,
                "따라가던 사람이 안 보여도 갑자기 뜬 얼굴이나 화면에 같이 나온 사람으로 넘어가지 않아요. 처음에는 가장 큰 얼굴을 따라가니, 다른 사람이 잡히면 소스 줄의 얼굴 버튼으로 우선 구역을 정해 주세요.",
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

    /// Pinned under the inspector: the way in to connecting a broadcast
    /// program (the dialog shows how the output is doing).
    fn link_footer(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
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
                weak_button(t, "open-link", Icon::Broadcast, "연동하기")
                    .w_full()
                    .on_click(cx.listener(|this, _, _, cx| this.open_link(cx))),
            )
    }

    /// Dialog over everything: a captured frame of the source with its faces
    /// boxed. Dragging a box (or clicking a face) sets the priority region:
    /// only faces inside it are followed.
    fn picker_overlay(&self, t: &Theme, vw: f32, vh: f32, cx: &mut Context<Self>) -> Div {
        let Some(picker) = &self.picker else {
            return div();
        };
        let name = self
            .sources
            .iter()
            .find(|s| s.id == picker.id)
            .map_or(picker.id.clone(), |s| s.name.clone());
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
                    // Faces the region keeps are drawn in the accent colour.
                    .children(view.faces.iter().map(|f| {
                        let (cx_, cy_) = f.center();
                        let followed = region.is_none_or(|[x, y, w, h]| {
                            cx_ >= x && cx_ <= x + w && cy_ >= y && cy_ <= y + h
                        });
                        div()
                            .absolute()
                            .left(px(f.x * fw))
                            .top(px(f.y * fh))
                            .w(px(f.w * fw))
                            .h(px(f.h * fh))
                            .rounded(px(8.0))
                            .border_2()
                            .map(|d| {
                                if followed {
                                    d.border_color(rgb(t.accent))
                                } else {
                                    d.border_color(rgb(0xFFFFFF)).border_dashed().opacity(0.6)
                                }
                            })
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
                                .child("우선 구역"),
                        ),
                )
            })
            // The whole frame is a drawing surface.
            .when(picker.view.is_some(), |d| {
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
            (None, Some(v)) if v.faces.is_empty() && !fixed => Some((
                "얼굴을 찾지 못했어요. 버추얼이면 「얼굴 종류」를 버추얼로 바꾸거나, 아바타를 감싸게 구역을 그리고 「얼굴을 못 찾으면 구역 그대로 보여주기」를 켜 보세요."
                    .into(),
                false,
            )),
            _ => None,
        };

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
                                .child("얼굴을 못 찾으면 구역 그대로 보여주기"),
                        )
                        .child(hint(
                            t,
                            "얼굴이 보이면 다른 슬롯과 같은 크기로 맞추고, 안 보이는 동안에는 숨기는 대신 이 구역을 슬롯 모양에 맞춰 내보내요.",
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
                "따라갈 사람이 있는 곳을 끌어서 상자로 정하거나, 얼굴을 누르면 그 둘레로 잡혀요. 구역 안의 얼굴만 더 자세히 찾아 따라가요. 구역이 없으면 가장 큰 얼굴을 따라가요.",
            )))
            .when(has_region, |d| {
                let id = id.clone();
                d.child(plain_button(t, "region-clear", "구역 지우기").on_click(
                    cx.listener(move |this, _, _, cx| this.clear_region(&id, cx)),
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
                        .child(icon(Icon::FaceScan, px(22.0), t.text))
                        .child(
                            div()
                                .text_size(size::title())
                                .font_weight(FontWeight::BOLD)
                                .child("우선 구역"),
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
                .when(has_region, |d| d.child(fixed_row))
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
                                "예: www.sooplive.com/station/아이디 또는 아이디만. 예전 주소(ch.sooplive.co.kr/아이디)도 돼요. Enter로 추가하고 이어서 더 넣을 수 있어요.",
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
                .child(caption(t, format!("sooplive.com/station/{id}")))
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

    /// The sender name receivers list: the one actually in use once sending started
    /// (another program may already hold the default).
    fn sender_label(&self) -> &str {
        match &self.output_state {
            Some(OutputState::Sending { name, .. }) => name.as_str(),
            _ => crate::ingest::sender_name(),
        }
    }

    /// How to receive crewcam in a broadcast program over Spout2. Opens
    /// from 「연동하기」 and, unless turned off, when starting.
    /// Offers a newer release found on GitHub at start.
    fn update_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let Some(release) = &self.update else {
            return div();
        };
        let installed = crate::update::installed();
        let body = if self.updating {
            "새 버전을 받는 중이에요. 다 받으면 crewcam이 잠깐 꺼졌다가 새 버전으로 다시 켜져요."
                .to_string()
        } else if installed {
            format!(
                "지금 버전은 {}이에요. 업데이트를 누르면 새 버전을 받아 설치하고 다시 켜요. 설정은 그대로예요.",
                crate::update::CURRENT
            )
        } else {
            format!(
                "지금 버전은 {}이에요. 설치 파일로 설치한 crewcam이 아니라서 자동으로 바꿀 수 없어요. 릴리스 페이지에서 새 버전을 받아 주세요.",
                crate::update::CURRENT
            )
        };
        Self::dialog(
            t,
            440.0,
            div()
                .child(Self::dialog_title(
                    t,
                    Icon::Refresh,
                    "새 버전이 나왔어요",
                    icon_button(t, "update-close", Icon::Close, "나중에")
                        .on_click(cx.listener(|this, _, _, cx| this.dismiss_update(cx))),
                ))
                .child(
                    div()
                        .text_size(size::body())
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("crewcam {}", release.version)),
                )
                .child(
                    div()
                        .text_size(size::caption())
                        .text_color(rgb(t.text_sub))
                        .line_height(px(20.0))
                        .child(body),
                )
                .when_some(self.update_error.clone(), |d, e| {
                    d.child(
                        div()
                            .text_size(size::caption())
                            .text_color(rgb(t.error))
                            .child(format!("업데이트하지 못했어요: {e}")),
                    )
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1())
                        .when(!self.updating, |d| {
                            d.child(
                                plain_button(t, "update-later", "나중에").on_click(
                                    cx.listener(|this, _, _, cx| this.dismiss_update(cx)),
                                ),
                            )
                        })
                        .child(
                            primary_button(
                                t,
                                "update-now",
                                Icon::Refresh,
                                if self.updating {
                                    "받는 중…"
                                } else if installed {
                                    "업데이트"
                                } else {
                                    "릴리스 페이지 열기"
                                },
                            )
                            .when(!self.updating, |b| {
                                b.on_click(cx.listener(|this, _, _, cx| this.start_update(cx)))
                            }),
                        ),
                ),
        )
    }

    /// Shown at start when SOOP Live is not installed: crewcam receives
    /// broadcasts through it, so nothing plays without it.
    fn soop_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let line = |s: &'static str| {
            div()
                .text_size(size::caption())
                .text_color(rgb(t.text_sub))
                .line_height(px(20.0))
                .child(s)
        };
        Self::dialog(
            t,
            440.0,
            div()
                .child(Self::dialog_title(
                    t,
                    Icon::Alert,
                    "SOOP Live 설치가 필요해요",
                    icon_button(t, "soop-close", Icon::Close, "닫기")
                        .on_click(cx.listener(|this, _, _, cx| this.close_soop_guide(cx))),
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(line(
                            "crewcam은 SOOP Live(PC 뷰어)를 거쳐 원본 화질로 방송을 받아요. \
                             이 PC에서 SOOP Live를 찾지 못했어요.",
                        ))
                        .child(line(
                            "SOOP 홈페이지에서 SOOP Live를 설치한 뒤 「다시 확인」을 눌러요. \
                             설치돼 있으면 crewcam이 알아서 켜요.",
                        )),
                )
                .when(self.soop_still_missing, |d| {
                    d.child(
                        div()
                            .text_size(size::caption())
                            .text_color(rgb(t.error))
                            .child("아직 찾지 못했어요. 설치가 끝났는지 확인해 주세요."),
                    )
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1())
                        .child(
                            plain_button(t, "soop-recheck", "다시 확인")
                                .on_click(cx.listener(|this, _, _, cx| this.check_soop(true, cx))),
                        )
                        .child(
                            primary_button(t, "soop-site", Icon::Broadcast, "SOOP 홈페이지 열기")
                                .on_click(cx.listener(|this, _, _, cx| this.open_soop_site(cx))),
                        ),
                ),
        )
    }

    /// The legal notices the AGPL asks a program with a window to show.
    fn about_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        const SOURCE: &str = "https://github.com/pallas-dev/crewcam";
        const LICENSE: &str = "https://github.com/pallas-dev/crewcam/blob/main/LICENSE";
        const NOTICES: &str =
            "https://github.com/pallas-dev/crewcam/blob/main/packaging/THIRD-PARTY-NOTICES.md";
        let line = |s: &'static str| {
            div()
                .text_size(size::caption())
                .text_color(rgb(t.text_sub))
                .line_height(px(20.0))
                .child(s)
        };
        let link = |id: &'static str, label: &'static str, url: &'static str| {
            plain_button(t, id, label).on_click(move |_, _, cx| cx.open_url(url))
        };
        Self::dialog(
            t,
            460.0,
            div()
                .child(Self::dialog_title(
                    t,
                    Icon::FaceScan,
                    "crewcam 정보",
                    icon_button(t, "about-close", Icon::Close, "닫기")
                        .on_click(cx.listener(|this, _, _, cx| this.show_about(false, cx))),
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(caption(
                            t,
                            format!("버전 {} · Copyright © 2026 pallas", crate::update::CURRENT),
                        ))
                        .child(line(
                            "crewcam은 GNU AGPL v3.0 라이선스의 자유 소프트웨어예요. 누구나 쓰고, 고치고, \
                             다시 배포할 수 있어요. 배포할 때는 전체 소스 코드를 같은 라이선스로 공개해야 해요.",
                        ))
                        .child(line("어떤 보증도 없이 있는 그대로 제공돼요.")),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(link("about-source", "소스 코드", SOURCE))
                        .child(link("about-license", "라이선스 전문", LICENSE))
                        .child(link("about-notices", "사용한 오픈소스", NOTICES)),
                ),
        )
    }

    /// Asked when the window is closed: hide to the tray or quit.
    fn close_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        Self::dialog(
            t,
            420.0,
            div()
                .child(Self::dialog_title(
                    t,
                    Icon::Monitor,
                    "crewcam을 닫을까요?",
                    icon_button(t, "close-cancel", Icon::Close, "취소")
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_close(cx))),
                ))
                .child(
                    div()
                        .text_size(size::caption())
                        .text_color(rgb(t.text_sub))
                        .line_height(px(20.0))
                        .child(
                            "트레이로 숨기면 창만 사라지고 방송은 계속 보내요. \
                             작업 표시줄 오른쪽 아래 crewcam 아이콘을 누르면 다시 열려요.",
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1())
                        .child(
                            plain_button(t, "close-quit", "완전히 종료")
                                .on_click(cx.listener(|this, _, _, cx| this.quit(cx))),
                        )
                        .child(
                            primary_button(t, "close-tray", Icon::EyeOff, "트레이로 숨기기")
                                .on_click(cx.listener(|this, _, _, cx| this.hide_to_tray(cx))),
                        ),
                ),
        )
    }

    fn link_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let accent = t.accent;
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

        let body = {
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
                        "방송 프로그램에 Spout2 소스가 없으면 Spout2 플러그인을 먼저 설치하고 프로그램을 다시 켜요."
                            .into(),
                    ))
                    .child(step(
                        1,
                        "소스 추가",
                        format!(
                            "방송 프로그램에서 Spout2 소스를 추가하고, 송출자 목록에서 「{}」을 골라요.",
                            self.sender_label()
                        ),
                    ))
                    .child(step(
                        2,
                        "투명 배경 켜기",
                        "소스 설정에 합성 방식(Composite mode)이 있으면 「Default」로 바꿔요. 불투명(Opaque)이면 배경이 검게 나와요."
                            .into(),
                    ))
                    .child(step(
                        3,
                        "화면 맞추기",
                        "소스는 1920×1080이에요. 캔버스와 같은 크기면 그대로 두고, 다르면 소스를 화면 크기에 맞춰요."
                            .into(),
                    ))
        };

        Self::dialog(
            t,
            560.0,
            div()
                .child(Self::dialog_title(
                    t,
                    Icon::Broadcast,
                    "연동하기",
                    icon_button(t, "link-close", Icon::Close, "닫기")
                        .on_click(cx.listener(|this, _, _, cx| this.close_link(cx))),
                ))
                .when(self.link_on_start, |d| {
                    d.child(caption(
                        t,
                        "방송을 받아 Spout2로 보내기 시작했어요. 방송 프로그램에서 이렇게 받아요.",
                    ))
                })
                .child(body)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .when(self.link_on_start, |d| {
                            d.child(
                                checkbox(
                                    t,
                                    "skip-guide",
                                    self.skip_guide,
                                    "시작할 때 다시 보지 않기",
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_skip_guide(cx))),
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
}
