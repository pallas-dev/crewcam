//! Rendering for the editor window: source list, preview canvas, presets and
//! the layout inspector.

use crate::{Editor, theme::*};
use crewcam_layout::{
    Aspect, LayoutKind, Orientation, compute,
    order::{self, DropAction, OfflinePolicy, SortMode},
};
use gpui::{
    Context, Div, ElementId, Entity, Pixels, Point, SharedString, Stateful, Window, div,
    prelude::*, px, rgb, rgba,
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
}

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .pl(self.position.x - px(40.0))
            .pt(self.position.y - px(12.0))
            .child(
                div()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(ACCENT))
                    .text_color(rgb(ON_ACCENT))
                    .text_xs()
                    .font_family(FONT)
                    .child(self.label.clone()),
            )
    }
}

fn ghost(label: SharedString, position: Point<Pixels>, cx: &mut gpui::App) -> Entity<DragGhost> {
    cx.new(|_| DragGhost { label, position })
}

/// A toggle-style button. `on` paints it with the accent color.
fn pill(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool) -> Stateful<Div> {
    let base = div()
        .id(id)
        .h(px(28.0))
        .px_2()
        .flex()
        .items_center()
        .rounded_md()
        .border_1()
        .text_xs()
        .cursor_pointer()
        .child(label.into());
    if on {
        base.bg(rgb(ACCENT))
            .border_color(rgb(ACCENT))
            .text_color(rgb(ON_ACCENT))
    } else {
        base.bg(rgb(CONTROL))
            .border_color(rgb(0x2E333B))
            .text_color(rgb(0xC9CDD3))
            .hover(|s| s.border_color(rgb(0x4A515C)))
    }
}

fn section_label(text: &'static str) -> Div {
    div().text_xs().text_color(rgb(TEXT_MUTED)).child(text)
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

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let preview = self.preview_size(f32::from(viewport.width), f32::from(viewport.height));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .font_family(FONT)
            .text_sm()
            .child(self.header())
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.source_panel(cx))
                    .child(self.center(preview, cx))
                    .child(self.inspector(cx)),
            )
            .child(self.status_bar())
    }
}

/// Widths of the fixed side panels.
const SOURCE_PANEL_W: f32 = 330.0;
const INSPECTOR_W: f32 = 290.0;
/// Horizontal space the center column spends on padding and borders around the canvas.
const CENTER_CHROME_W: f32 = 16.0 * 2.0 + 16.0 * 2.0 + 4.0;
/// Vertical space taken by everything except the canvas (header, toolbar,
/// preset strip, status bar, paddings).
const CENTER_CHROME_H: f32 = 52.0 + 30.0 + 40.0 + 150.0 + 16.0 * 2.0 + 16.0 * 2.0 + 12.0 * 3.0;

impl Editor {
    /// Largest preview that fits the center column while keeping the canvas
    /// aspect ratio.
    fn preview_size(&self, viewport_w: f32, viewport_h: f32) -> (f32, f32) {
        let (cw, ch) = self.preset().orientation.canvas_size();
        let avail_w = (viewport_w - SOURCE_PANEL_W - INSPECTOR_W - CENTER_CHROME_W).max(160.0);
        let avail_h = (viewport_h - CENTER_CHROME_H).max(160.0);
        let scale = (avail_w / cw).min(avail_h / ch);
        (cw * scale, ch * scale)
    }

    fn header(&self) -> Div {
        let (w, h) = self.preset().orientation.canvas_size();
        div()
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .h(px(52.0))
            .bg(rgb(PANEL))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .text_base()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("crewcam"),
            )
            .child(
                div()
                    .flex_1()
                    .h(px(34.0))
                    .px_3()
                    .flex()
                    .items_center()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(0x2E333B))
                    .bg(rgb(BG))
                    .text_color(rgb(TEXT_MUTED))
                    .text_xs()
                    .child("방송국 URL 입력 (다음 단계에서 연결)"),
            )
            .child(
                div()
                    .px_2()
                    .py_1()
                    .rounded_full()
                    .bg(rgb(LIVE_BG))
                    .text_color(rgb(LIVE_FG))
                    .text_xs()
                    .child("ON AIR"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(TEXT_MUTED))
                    .child(format!("{w}×{h}")),
            )
    }

    fn source_panel(&self, cx: &mut Context<Self>) -> Div {
        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display, self.offline);

        let sorts = [
            (SortMode::Manual, "수동"),
            (SortMode::NameAsc, "A→Z"),
            (SortMode::NameDesc, "Z→A"),
            (SortMode::Added, "추가순"),
            (SortMode::LiveFirst, "LIVE 우선"),
        ];
        let offline = [
            (OfflinePolicy::Hide, "숨기고 당기기"),
            (OfflinePolicy::Keep, "자리 유지"),
        ];

        let rows = display.iter().enumerate().map(|(i, s)| {
            let slot_no = air.iter().position(|a| a.id == s.id).map(|n| n + 1);
            let selected = self.selected.as_deref() == Some(s.id.as_str());
            let drag = RowDrag {
                id: s.id.clone(),
                name: s.name.clone().into(),
            };
            let (pick_id, drop_id, vis_id) = (s.id.clone(), s.id.clone(), s.id.clone());

            div()
                .id(("row", i))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1p5()
                .rounded_lg()
                .border_1()
                .border_color(rgb(if selected { ACCENT } else { SURFACE }))
                .bg(rgb(SURFACE))
                .when(slot_no.is_none(), |d| d.opacity(0.45))
                .cursor_grab()
                .hover(|d| d.border_color(rgb(if selected { ACCENT } else { 0x2E333B })))
                .drag_over::<RowDrag>(|st, _, _, _| st.border_color(rgb(ACCENT)))
                .on_drag(drag, |d: &RowDrag, pos, _, cx| {
                    ghost(d.name.clone(), pos, cx)
                })
                .on_drop(cx.listener(move |this, d: &RowDrag, _, cx| {
                    this.drop_source(&d.id, &drop_id, DropAction::Move);
                    cx.notify();
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = Some(pick_id.clone());
                    cx.notify();
                }))
                .child(
                    div()
                        .w(px(18.0))
                        .text_xs()
                        .text_color(rgb(TEXT_MUTED))
                        .child(slot_no.map_or("–".to_string(), |n| n.to_string())),
                )
                .child(
                    div()
                        .size(px(30.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .bg(rgb(0x252A31))
                        .child(
                            s.name
                                .chars()
                                .next()
                                .map(|c| c.to_uppercase().to_string())
                                .unwrap_or_default(),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().truncate().child(s.name.clone()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(TEXT_MUTED))
                                .truncate()
                                .child(if s.live {
                                    "1920×1080 · 얼굴 추적"
                                } else {
                                    "방송 대기 중"
                                }),
                        ),
                )
                .child(
                    div()
                        .px_1p5()
                        .rounded_sm()
                        .text_xs()
                        .bg(rgb(if s.live { LIVE_BG } else { 0x23262C }))
                        .text_color(rgb(if s.live { LIVE_FG } else { TEXT_MUTED }))
                        .child(if s.live { "LIVE" } else { "OFF" }),
                )
                .child(
                    pill(("vis", i), if s.visible { "표시" } else { "숨김" }, false).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.toggle_visible(&vis_id);
                            cx.notify();
                        }),
                    ),
                )
        });

        div()
            .w(px(SOURCE_PANEL_W))
            .flex_none()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .bg(rgb(PANEL))
            .border_r_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("소스"))
                    .child(div().text_xs().text_color(rgb(TEXT_MUTED)).child(format!(
                        "{}/{} 송출",
                        air.len(),
                        self.sources.len()
                    ))),
            )
            .child(section_label("정렬"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1p5()
                    .children(sorts.into_iter().enumerate().map(|(i, (mode, label))| {
                        pill(("sort", i), label, self.sort == mode).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.set_sort(mode);
                                cx.notify();
                            },
                        ))
                    })),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(TEXT_MUTED))
                    .child("줄을 끌어서 순서를 바꿔요. 정렬 상태에서 끌면 수동 정렬로 바뀌어요."),
            )
            .child(div().flex().flex_col().gap_1p5().children(rows))
            .child(section_label("오프라인 방송"))
            .child(
                div()
                    .flex()
                    .gap_1p5()
                    .children(offline.into_iter().enumerate().map(|(i, (policy, label))| {
                        pill(("offline", i), label, self.offline == policy).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.set_offline(policy);
                                cx.notify();
                            },
                        ))
                    })),
            )
    }

    fn center(&self, (pw, ph): (f32, f32), cx: &mut Context<Self>) -> Div {
        let preset = self.preset();
        let landscape = preset.orientation == Orientation::Landscape;
        let (cw, _) = preset.orientation.canvas_size();
        let scale = pw / cw;

        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display, self.offline);
        let rects = compute(preset, air.len());

        let slots = air.iter().zip(rects).enumerate().map(|(i, (s, r))| {
            let selected = self.selected.as_deref() == Some(s.id.as_str());
            let drag = SlotDrag {
                id: s.id.clone(),
                name: s.name.clone().into(),
            };
            let (pick_id, drop_id) = (s.id.clone(), s.id.clone());
            div()
                .id(("slot", i))
                .absolute()
                .left(px(r.x * scale))
                .top(px(r.y * scale))
                .w(px(r.w * scale))
                .h(px(r.h * scale))
                .overflow_hidden()
                .bg(rgb(SLOT))
                .border_1()
                .when(selected, |d| d.border_2())
                .border_color(rgb(if selected { ACCENT } else { BORDER_STRONG }))
                .when(!s.live, |d| d.opacity(0.45))
                .cursor_grab()
                .drag_over::<SlotDrag>(|st, _, _, _| st.border_color(rgb(ACCENT)))
                .on_drag(drag, |d: &SlotDrag, pos, _, cx| {
                    ghost(d.name.clone(), pos, cx)
                })
                .on_drop(cx.listener(move |this, d: &SlotDrag, _, cx| {
                    this.drop_source(&d.id, &drop_id, DropAction::Swap);
                    cx.notify();
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = Some(pick_id.clone());
                    cx.notify();
                }))
                // Head-and-shoulders placeholder until video frames arrive.
                .child(
                    div()
                        .absolute()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_end()
                        .child(
                            div()
                                .size(px(r.h * scale * 0.3))
                                .rounded_full()
                                .bg(rgb(SILHOUETTE)),
                        )
                        .child(
                            div()
                                .mt_1()
                                .w(px(r.w * scale * 0.62))
                                .h(px(r.h * scale * 0.3))
                                .rounded_t_full()
                                .bg(rgb(SILHOUETTE)),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(5.0))
                        .top(px(3.0))
                        .text_xs()
                        .text_color(rgb(TEXT_MUTED))
                        .child((i + 1).to_string()),
                )
                .when(!s.live, |d| {
                    d.child(
                        div()
                            .absolute()
                            .right(px(5.0))
                            .top(px(3.0))
                            .text_xs()
                            .text_color(rgb(WARN))
                            .child("OFFLINE"),
                    )
                })
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .px_1p5()
                        .py_0p5()
                        .bg(rgba(0x0E0F12CC))
                        .text_xs()
                        .truncate()
                        .child(s.name.clone()),
                )
        });

        let presets = self
            .presets
            .iter()
            .enumerate()
            .filter(|(_, p)| p.orientation == preset.orientation)
            .map(|(ix, p)| {
                let active = ix == self.active;
                div()
                    .id(("preset", ix))
                    .w(px(150.0))
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(if active { ACCENT } else { BORDER }))
                    .bg(rgb(SURFACE))
                    .cursor_pointer()
                    .hover(|d| d.border_color(rgb(if active { ACCENT } else { 0x4A515C })))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.activate_preset(ix);
                        cx.notify();
                    }))
                    .child(div().child(p.name.clone()))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_xs()
                            .text_color(rgb(TEXT_MUTED))
                            .child(format!(
                                "{} · {}:{}",
                                kind_label(p.kind),
                                p.aspect.w,
                                p.aspect.h
                            ))
                            .child(format!("Ctrl+{}", ix + 1)),
                    )
            });

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(preset.name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(rgb(TEXT_MUTED))
                            .child(format!(
                                "{} · 투명 배경",
                                if landscape {
                                    "가로형 1920×1080"
                                } else {
                                    "세로형 1080×1920"
                                }
                            )),
                    )
                    .child(div().text_xs().text_color(rgb(TEXT_MUTED)).child("크기"))
                    .child(
                        pill("size-down", "−", false).on_click(cx.listener(|this, _, _, cx| {
                            this.nudge_size(-20.0);
                            cx.notify();
                        })),
                    )
                    .child(div().w(px(52.0)).flex().justify_center().text_xs().child(
                        if preset.kind == LayoutKind::Grid {
                            "자동".to_string()
                        } else {
                            format!("{}px", preset.slot_size)
                        },
                    ))
                    .child(
                        pill("size-up", "+", false).on_click(cx.listener(|this, _, _, cx| {
                            this.nudge_size(20.0);
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .p_4()
                    .rounded_lg()
                    .bg(rgb(0x0A0B0D))
                    .border_1()
                    .border_color(rgb(0x1F2329))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .relative()
                            .w(px(pw))
                            .h(px(ph))
                            .overflow_hidden()
                            .bg(rgb(CANVAS))
                            .border_1()
                            .border_color(rgb(0x2E333B))
                            .children(slots),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .mr_2()
                            .child("프리셋"),
                    )
                    .child(
                        pill("tab-h", "가로형 16:9", landscape).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.set_orientation(Orientation::Landscape);
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        pill("tab-v", "세로형 9:16", !landscape).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.set_orientation(Orientation::Portrait);
                                cx.notify();
                            },
                        )),
                    ),
            )
            .child(
                div().flex().flex_wrap().gap_2().children(presets).child(
                    div()
                        .id("preset-clone")
                        .w(px(150.0))
                        .p_2()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_lg()
                        .border_1()
                        .border_color(rgb(BORDER))
                        .text_xs()
                        .text_color(rgb(TEXT_MUTED))
                        .cursor_pointer()
                        .hover(|d| d.border_color(rgb(0x4A515C)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.clone_preset();
                            cx.notify();
                        }))
                        .child("+ 새 프리셋으로 저장"),
                ),
            )
    }

    fn inspector(&self, cx: &mut Context<Self>) -> Div {
        let preset = self.preset();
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
        let air = order::on_air(&display, self.offline);
        let rects = compute(preset, air.len());
        let selected = self
            .selected
            .as_deref()
            .and_then(|id| air.iter().position(|s| s.id == id))
            .map(|ix| (air[ix].name.clone(), rects[ix]));

        div()
            .w(px(INSPECTOR_W))
            .flex_none()
            .flex()
            .flex_col()
            .gap_4()
            .p_4()
            .bg(rgb(PANEL))
            .border_l_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("레이아웃"),
            )
            .child(section_label("배치"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1p5()
                    .children(kinds.into_iter().enumerate().map(|(i, kind)| {
                        pill(("kind", i), kind_label(kind), preset.kind == kind).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.set_kind(kind);
                                cx.notify();
                            }),
                        )
                    })),
            )
            .child(section_label("슬롯 비율 (사각형)"))
            .child(div().flex().flex_wrap().gap_1p5().children(
                aspects.into_iter().enumerate().map(|(i, aspect)| {
                    pill(
                        ("aspect", i),
                        format!("{}:{}", aspect.w, aspect.h),
                        preset.aspect == aspect,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_aspect(aspect);
                        cx.notify();
                    }))
                }),
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pt_4()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .child(section_label("선택한 슬롯"))
                    .child(match selected {
                        Some((name, r)) => {
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_base()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .child(name),
                                )
                                .child(div().text_xs().text_color(rgb(TEXT_MUTED)).child(format!(
                                    "원본 1920×1080 → 크롭 {:.0}×{:.0}px",
                                    r.w, r.h
                                )))
                        }
                        None => div()
                            .text_xs()
                            .text_color(rgb(TEXT_MUTED))
                            .child("미리보기에서 슬롯을 클릭하세요"),
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pt_4()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .child(section_label("출력"))
                    .child(div().text_xs().child("OBS · Spout2  crewcam-main"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(TEXT_MUTED))
                            .child("웹소스  http://localhost:7777/out/main"),
                    ),
            )
    }

    fn status_bar(&self) -> Div {
        let live = self.sources.iter().filter(|s| s.live).count();
        let (w, h) = self.preset().orientation.canvas_size();
        div()
            .flex()
            .gap_4()
            .px_4()
            .py_1p5()
            .bg(rgb(PANEL))
            .border_t_1()
            .border_color(rgb(BORDER))
            .text_xs()
            .text_color(rgb(TEXT_MUTED))
            .child(format!("Grid {live}/{} LIVE", self.sources.len()))
            .child(format!("출력 {w}×{h} · {}", self.preset().name))
            .child("샘플 데이터 (수신 미연결)")
    }
}
