//! Rendering for the editor window: the preview fills it, with the tools in
//! the top bar and the broadcasters in a row at the bottom. Pressing any of
//! them, or something in the preview, opens a small panel next to it. Styled after the Toss design system:
//! white cards with soft elevation on a gray-50 background, gray-filled
//! controls, Toss Blue only for the main action and selections, red only for
//! errors. Every color comes from [`Theme`].

mod cast;
mod dialogs;
mod panels;
mod stage;
mod tour;
mod voice;

pub use tour::TOUR_STEPS;

use crate::{
    assets::{Icon, LOGO, icon},
    color::Hsv,
    editor::{ColorDrag, Editor, IngestView, Paint, Show, SourceStatus, Spot, Tool, font_label},
    ingest::IngestState,
    state::Faces,
    text_input::TextInput,
    theme::{Theme, ThemeMode, font, size},
};
use crewcam_layout::{
    Aspect, CANVAS, LayoutKind, NamePos, NameWeight, NoFace, Rect, SlotShape, Split,
    order::{self, DropAction, SortMode},
};
use crewcam_output::OutputState;
use gpui::{
    AnyView, Context, DispatchPhase, Div, ElementId, Entity, FontWeight, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, Pixels, Point, RenderImage,
    SharedString, Stateful, Window, canvas, div, img, linear_color_stop, linear_gradient,
    prelude::*, px, relative, rgb, rgba, transparent_black, uniform_list,
};
use std::{cell::Cell, ops::Range, rc::Rc, sync::Arc};

/// Payload while dragging a broadcaster in the bottom row (reorders).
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

/// `text` with a new line after every sentence.
fn sentences(text: impl Into<SharedString>) -> SharedString {
    let text: SharedString = text.into();
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_ref();
    while let Some(at) = rest.find(". ") {
        let (sentence, after) = rest.split_at(at);
        out.push_str(sentence);
        // Not in a numbered list.
        let number = sentence.ends_with(|c: char| c.is_ascii_digit());
        out.push_str(if number { ". " } else { ".\n" });
        rest = match number {
            true => &after[2..],
            false => after[2..].trim_start(),
        };
    }
    out.push_str(rest);
    out.into()
}

/// Builder for `.tooltip(...)`.
fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut gpui::App) -> AnyView + 'static {
    let text: SharedString = sentences(text);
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

/// Colours on offer for names and their outline; anything else comes from the
/// picker.
const NAME_COLORS: [(u32, &str); 7] = [
    (0xFFFFFF, "흰색"),
    (0x000000, "검은색"),
    (0xFFD43B, "노랑"),
    (0xFF8FC7, "분홍"),
    (0xFF5C5C, "빨강"),
    (0x5CC8FF, "하늘"),
    (0x4BE0B0, "민트"),
];

/// `image` stretched over `w`×`h`, its two parts separately if it is `split`,
/// as the output lays a frame over a slot. `dots`: device pixels per pixel, on
/// which everything starts and ends so that nothing shows between.
fn laid_over(
    image: Arc<RenderImage>,
    split: Option<Split>,
    (w, h): (f32, f32),
    dots: f32,
) -> Vec<Div> {
    let whole = |v: f32| (v * dots).round() / dots;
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
            let (head, tail) = (whole(start * len), whole(end * len));
            // Where the picture is within it; its last part ends where that does.
            let before = whole(-from * full);
            let full = match until < 1.0 {
                true => whole(full),
                false => tail - head - before,
            };
            if vertical {
                window
                    .left_0()
                    .w(px(w))
                    .top(px(head))
                    .h(px(tail - head))
                    .child(picture.left_0().w(px(w)).top(px(before)).h(px(full)))
            } else {
                window
                    .top_0()
                    .h(px(h))
                    .left(px(head))
                    .w(px(tail - head))
                    .child(picture.top_0().h(px(h)).left(px(before)).w(px(full)))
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
fn kind_tile(t: &Theme, i: usize, kind: LayoutKind, stacked: bool, on: bool) -> Stateful<Div> {
    let glyph = |fg| icon(kind_icon(kind, stacked), px(22.0), fg);
    spot_tile(t, ("kind", i), kind_label(kind), on, glyph)
}

/// Where names go, the same way: a slot with a bar for the name, `outside` it
/// (`down` for one written downwards) or over it.
fn name_tile(
    t: &Theme,
    i: usize,
    pos: NamePos,
    (outside, down): (bool, bool),
    on: bool,
) -> Stateful<Div> {
    let (col, row) = pos.grid();
    let label = match pos {
        NamePos::Center => "가운데",
        _ => kind_label(LayoutKind::BOARD[i]),
    };
    let glyph = move |fg: u32| {
        // The slot (x, y, w, h) in 22×22, and the bar (x, y, w, h).
        let beside = outside && col != 1 && (down || row == 1);
        let y = [3.5, 7.5, 11.5][row as usize];
        let (slot, bar) = match (outside, col, row) {
            (true, 0, _) if beside => ((6.0, 3.5, 15.0, 15.0), (1.0, y, 2.5, 7.0)),
            (true, 2, _) if beside => ((1.0, 3.5, 15.0, 15.0), (18.5, y, 2.5, 7.0)),
            (true, _, 0) => ((2.0, 6.5, 18.0, 13.5), (0.0, 2.0, 8.0, 2.5)),
            (true, _, _) => ((2.0, 2.0, 18.0, 13.5), (0.0, 17.5, 8.0, 2.5)),
            _ => (
                (2.0, 3.0, 18.0, 16.0),
                (0.0, [6.0, 9.75, 13.5][row as usize], 7.0, 2.5),
            ),
        };
        // Across, unless the bar has its own place beside the slot.
        let x = match (beside, outside) {
            (true, _) => bar.0,
            (_, true) => [2.0, 7.0, 12.0][col as usize],
            _ => [4.75, 7.5, 10.25][col as usize],
        };
        let at = |(x, y, w, h): (f32, f32, f32, f32)| {
            div().absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h))
        };
        div()
            .relative()
            .size(px(22.0))
            .flex_none()
            .child(
                at(slot)
                    .rounded(px(3.0))
                    .border(px(1.5))
                    .border_color(rgb(fg)),
            )
            .child(at((x, bar.1, bar.2, bar.3)).rounded_full().bg(rgb(fg)))
    };
    spot_tile(t, ("name-spot", i), label, on, glyph)
}

/// One of nine spots: a picture over its name.
fn spot_tile<E: IntoElement>(
    t: &Theme,
    id: impl Into<ElementId>,
    label: &'static str,
    on: bool,
    glyph: impl FnOnce(u32) -> E,
) -> Stateful<Div> {
    let fg = if on { t.accent_weak_text } else { t.text_sub };
    let hover = t.fill_hover;
    div()
        .id(id)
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
        .child(glyph(fg))
        .child(label)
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
        .child(sentences(text))
}

fn hint(t: &Theme, text: impl Into<SharedString>) -> Div {
    div()
        .text_size(size::tiny())
        .text_color(rgb(t.text_faint))
        .line_height(px(18.0))
        .child(sentences(text))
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

fn kind_icon(kind: LayoutKind, stacked: bool) -> Icon {
    match kind {
        LayoutKind::Bottom if stacked => Icon::LayoutBottomColumn,
        LayoutKind::Top if stacked => Icon::LayoutTopColumn,
        LayoutKind::Left if !stacked => Icon::LayoutLeftRow,
        LayoutKind::Right if !stacked => Icon::LayoutRightRow,
        LayoutKind::TopLeft if stacked => Icon::LayoutTopLeftColumn,
        LayoutKind::TopRight if stacked => Icon::LayoutTopRightColumn,
        LayoutKind::BottomLeft if stacked => Icon::LayoutBottomLeftColumn,
        LayoutKind::BottomRight if stacked => Icon::LayoutBottomRightColumn,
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

/// A setting in a panel: its name over its control.
fn section(t: &Theme, label: &'static str) -> Div {
    div().flex().flex_col().gap_2().child(caption(t, label))
}

/// What is chosen from a list that opens when pressed.
fn select_field(t: &Theme, id: &'static str) -> Stateful<Div> {
    let hover = t.fill_hover;
    div()
        .id(id)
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
}

/// The list under a [`select_field`].
fn select_list(t: &Theme) -> Div {
    div()
        .p(px(6.0))
        .flex()
        .flex_col()
        .rounded(px(10.0))
        .border_1()
        .border_color(rgb(t.border))
        .bg(rgb(t.elevated))
}

/// Height of a row of it.
const SELECT_ROW: f32 = 34.0;

fn select_row(t: &Theme, id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    let hover = t.fill_hover;
    div()
        .id(id)
        .h(px(SELECT_ROW))
        .w_full()
        .px(px(10.0))
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(6.0))
        .cursor_pointer()
        .text_size(size::caption())
        .map(|d| match on {
            true => d
                .bg(rgb(t.accent_weak))
                .text_color(rgb(t.accent_weak_text))
                .font_weight(FontWeight::SEMIBOLD),
            false => d.hover(move |s| s.bg(rgb(hover))),
        })
}

/// One of a list to choose from; the chosen one is ticked.
fn choice(t: &Theme, id: impl Into<ElementId>, label: &'static str, on: bool) -> Stateful<Div> {
    let hover = t.fill;
    div()
        .id(id)
        .h(px(32.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .rounded(px(10.0))
        .cursor_pointer()
        .font_weight(FontWeight::SEMIBOLD)
        .child(div().flex_1().child(label))
        .map(|d| match on {
            true => d
                .bg(rgb(t.accent_weak))
                .text_color(rgb(t.accent_weak_text))
                .child(icon(Icon::Check, px(16.0), t.accent_weak_text)),
            false => d.hover(move |s| s.bg(rgb(hover))),
        })
}

/// 켜기/끄기; `set` makes the click for each.
fn on_off<F>(t: &Theme, key: &'static str, now: bool, set: impl Fn(bool) -> F) -> Div
where
    F: Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
{
    segmented(t).children([(true, "켜기"), (false, "끄기")].map(|(on, label)| {
        segment(t, (key, on as usize), None, label, now == on)
            .flex_1()
            .on_click(set(on))
    }))
}

/// Heights of the bar with the tools and of the row of broadcasters; the
/// preview takes the rest.
const TOP_BAR_H: f32 = 56.0;
const CAST_H: f32 = 64.0;
/// Both together.
pub const BARS_H: f32 = TOP_BAR_H + CAST_H;

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme(window);
        for input in [
            &self.input,
            &self.rename_input,
            &self.concept_input,
            &self.font_input,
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
            &self.discord_input,
        ] {
            input.update(cx, |input, _| input.theme = t);
        }

        let viewport = window.viewport_size();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(t.bg))
            .text_color(rgb(t.text))
            .font_family(font())
            .text_size(size::body())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, window, cx| {
                if e.keystroke.key == "escape" {
                    this.close_top(window, cx)
                }
            }))
            .child(self.top_bar(&t, cx))
            .child(self.stage(&t, window, cx))
            .child(self.cast(&t, window, cx))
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
            .children(self.panel(&t, window, cx))
            .children(self.tour_overlay(&t, window, cx))
            .when(self.picker.is_some(), |d| {
                d.child(self.picker_overlay(
                    &t,
                    f32::from(viewport.width),
                    f32::from(viewport.height),
                    cx,
                ))
            })
            .when(self.adding, |d| d.child(self.add_overlay(&t, cx)))
            .when(self.link_open, |d| d.child(self.link_overlay(&t, cx)))
            .when(self.about_open, |d| d.child(self.about_overlay(&t, cx)))
            .when(self.update.is_some(), |d| {
                d.child(self.update_overlay(&t, cx))
            })
            .when(self.soop_missing, |d| d.child(self.soop_overlay(&t, cx)))
            .when_some(self.ai_prompt_open, |d, what| {
                d.child(self.ai_prompt_overlay(&t, what, cx))
            })
            .when(self.discord_open, |d| d.child(self.discord_overlay(&t, cx)))
            .when(self.close_prompt, |d| d.child(self.close_overlay(&t, cx)))
    }
}

impl Editor {
    /// The tools, and starting and stopping.
    fn top_bar(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let tools = [
            (Tool::Layout, Icon::LayoutGrid, "배치"),
            (Tool::Name, Icon::Text, "이름"),
            (Tool::Frame, Icon::Frame, "프레임"),
            (Tool::Face, Icon::FaceScan, "얼굴"),
            (Tool::Discord, Icon::Mic, "디스코드 연동"),
        ];
        let open = |tool: Tool| {
            let show = Show::Tool(tool);
            (self.panel.as_ref()).is_some_and(|p| p.show == show)
        };
        let press = |tool: Tool| {
            cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, window, cx| {
                this.open_panel(Show::Tool(tool), Spot::Tool(tool), window, cx)
            })
        };
        let tools = tools
            .into_iter()
            .enumerate()
            .map(|(i, (tool, glyph, label))| {
                let on = open(tool);
                let fg = if on { t.accent_weak_text } else { t.text_sub };
                let hover = t.fill;
                div()
                    .id(("tool", i))
                    .relative()
                    .h(px(36.0))
                    .px(px(12.0))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1p5()
                    .rounded(px(10.0))
                    .cursor_pointer()
                    .text_color(rgb(fg))
                    .font_weight(FontWeight::SEMIBOLD)
                    .map(|d| match on {
                        true => d.bg(rgb(t.accent_weak)),
                        false => d.hover(move |s| s.bg(rgb(hover))),
                    })
                    .child(self.mark(Spot::Tool(tool)))
                    .child(icon(glyph, px(18.0), fg))
                    .child(label)
                    .on_click(press(tool))
            });
        let (status, _, failed) = self.spout_status();
        // The tour shows what comes with the first broadcaster, too.
        let whole = !self.sources.is_empty() || self.tour_step().is_some();

        div()
            .h(px(TOP_BAR_H))
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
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
            .when(whole, |d| d.child(div().flex().gap_1().children(tools)))
            .child(div().flex_1())
            .child(
                weak_button(t, "open-link", Icon::Broadcast, "연동하기")
                    .relative()
                    .child(self.mark(Spot::Link))
                    .when(failed, |d| {
                        d.tooltip(tip(status))
                            .child(div().size(px(8.0)).rounded_full().bg(rgb(t.error)))
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_panel(window, cx);
                        this.open_link(cx)
                    })),
            )
            .when(whole, |d| {
                let started = self.receive && !self.sources.is_empty();
                let button = if started {
                    plain_button(t, "stop", "")
                        .child(icon(Icon::Stop, px(16.0), t.text_sub))
                        .child("중지")
                        .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
                } else {
                    primary_button(t, "start", Icon::Play, "시작")
                        .on_click(cx.listener(|this, _, _, cx| this.start(cx)))
                };
                d.child(button.relative().child(self.mark(Spot::Start)))
            })
            .child(
                icon_button(t, "open-tour", Icon::Help, "사용법")
                    .on_click(cx.listener(|this, _, window, cx| this.open_tour(window, cx))),
            )
            .child(
                icon_button(t, "open-more", Icon::More, "설정")
                    .relative()
                    .child(self.mark(Spot::Tool(Tool::More)))
                    .on_click(press(Tool::More)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::sentences;

    #[test]
    fn every_sentence_gets_a_line() {
        assert_eq!(sentences("하나예요. 둘이에요."), "하나예요.\n둘이에요.");
        assert_eq!(sentences("1. 복사  2. 붙여넣기"), "1. 복사  2. 붙여넣기");
        assert_eq!(sentences("www.sooplive.com 예요"), "www.sooplive.com 예요");
    }
}
