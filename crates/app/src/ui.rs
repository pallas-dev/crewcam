//! Rendering for the editor window: header, source list, preview canvas,
//! presets and the layout inspector. Every color comes from [`Theme`].

use crate::{
    editor::{Editor, IngestView, REFRESH_EVERY, SourceStatus},
    ingest::{FaceState, IngestState},
    state::FaceSize,
    theme::{FONT, Theme, ThemeMode},
};
use crewcam_layout::{
    Aspect, LayoutKind, Orientation, compute,
    order::{self, DropAction, OfflinePolicy, SortMode},
};
use gpui::{
    Context, Div, ElementId, Entity, FontWeight, ObjectFit, Pixels, Point, SharedString, Stateful,
    Window, div, img, prelude::*, px, rgb, rgba,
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
        div()
            .pl(self.position.x - px(40.0))
            .pt(self.position.y - px(12.0))
            .child(
                div()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(self.theme.accent))
                    .text_color(rgb(self.theme.on_accent))
                    .text_xs()
                    .font_family(FONT)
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

/// A toggle-style button. `on` paints it with the accent color.
fn pill(
    t: &Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
) -> Stateful<Div> {
    let base = div()
        .id(id)
        .h(px(28.0))
        .px_2()
        .flex()
        .flex_none()
        .items_center()
        .rounded_md()
        .border_1()
        .text_xs()
        .cursor_pointer()
        .child(label.into());
    if on {
        base.bg(rgb(t.accent))
            .border_color(rgb(t.accent))
            .text_color(rgb(t.on_accent))
    } else {
        let hover = t.hover_border;
        base.bg(rgb(t.control))
            .border_color(rgb(t.pill_border))
            .text_color(rgb(t.pill_text))
            .hover(move |s| s.border_color(rgb(hover)))
    }
}

fn section_label(t: &Theme, text: &'static str) -> Div {
    div().text_xs().text_color(rgb(t.text_muted)).child(text)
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
        SourceStatus::Checking => ("SOOP에서 확인 중…".into(), "…"),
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
        SourceStatus::Error(e) => (format!("조회 실패: {e}"), "!"),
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
            let face = match &view.stats.face {
                FaceState::Found => "얼굴 추적 · ",
                FaceState::NotFound => "얼굴 없음 · ",
                FaceState::Unavailable(_) => "얼굴 감지 불가 · ",
                FaceState::Off | FaceState::Starting => "",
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

/// Widths of the fixed side panels.
const SOURCE_PANEL_W: f32 = 340.0;
const INSPECTOR_W: f32 = 290.0;
/// Horizontal space the center column spends on padding and borders around the canvas.
const CENTER_CHROME_W: f32 = 16.0 * 2.0 + 16.0 * 2.0 + 4.0;
/// Vertical space taken by everything except the canvas.
const CENTER_CHROME_H: f32 = 60.0 + 30.0 + 40.0 + 150.0 + 16.0 * 2.0 + 16.0 * 2.0 + 12.0 * 3.0;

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
            .font_family(FONT)
            .text_sm()
            .child(self.header(&t, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.source_panel(&t, cx))
                    .child(self.center(&t, preview, cx))
                    .child(self.inspector(&t, cx)),
            )
            .child(self.status_bar(&t))
    }
}

impl Editor {
    /// Largest preview that fits the center column while keeping the canvas aspect ratio.
    fn preview_size(&self, viewport_w: f32, viewport_h: f32) -> (f32, f32) {
        let (cw, ch) = self.preset().orientation.canvas_size();
        let avail_w = (viewport_w - SOURCE_PANEL_W - INSPECTOR_W - CENTER_CHROME_W).max(160.0);
        let avail_h = (viewport_h - CENTER_CHROME_H).max(160.0);
        let scale = (avail_w / cw).min(avail_h / ch);
        (cw * scale, ch * scale)
    }

    fn header(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let (w, h) = self.preset().orientation.canvas_size();
        let modes = [
            (ThemeMode::System, "시스템"),
            (ThemeMode::Light, "라이트"),
            (ThemeMode::Dark, "다크"),
        ];
        let input = self.input.clone();

        div()
            .flex()
            .flex_col()
            .gap_1()
            .px_4()
            .py_3()
            .bg(rgb(t.panel))
            .border_b_1()
            .border_color(rgb(t.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("crewcam"),
                    )
                    .child(div().flex_1().min_w_0().child(self.input.clone()))
                    .child(
                        pill(t, "add", "+ 추가", true)
                            .h(px(36.0))
                            .px_3()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let text = input.read(cx).text();
                                this.add_from_input(text, cx);
                            })),
                    )
                    .child(pill(t, "receive", "영상 수신", self.receive).on_click(
                        cx.listener(|this, _, _, cx| this.set_receive(!this.receive, cx)),
                    ))
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .children(modes.into_iter().enumerate().map(|(i, (mode, label))| {
                                pill(t, ("theme", i), label, self.theme_mode == mode).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.set_theme_mode(mode, cx)
                                    }),
                                )
                            })),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(t.text_muted))
                            .child(format!("{w}×{h}")),
                    ),
            )
            .when_some(self.input_error.clone(), |d, err| {
                d.child(
                    div()
                        .pl(px(90.0))
                        .text_xs()
                        .text_color(rgb(t.error))
                        .child(err),
                )
            })
    }

    fn source_panel(&self, t: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display, self.offline);
        let theme = *t;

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
            let status = self.status_of(&s.id);
            let (mut meta, badge) = describe(status);
            if let Some(view) = self.ingest_view(&s.id) {
                meta = format!("{} · {meta}", describe_ingest(view));
            }
            let (badge_bg, badge_fg) = match status {
                SourceStatus::Live { .. } | SourceStatus::LoginRequired => (t.live_bg, t.live_fg),
                SourceStatus::Error(_) => (t.live_bg, t.error),
                _ => (t.off_badge_bg, t.text_muted),
            };
            let drag = RowDrag {
                id: s.id.clone(),
                name: s.name.clone().into(),
            };
            let (pick_id, drop_id, vis_id, del_id) =
                (s.id.clone(), s.id.clone(), s.id.clone(), s.id.clone());
            let border = if selected { t.accent } else { t.surface };
            let hover_border = if selected { t.accent } else { t.pill_border };
            let accent = t.accent;

            div()
                .id(("row", i))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1p5()
                .rounded_lg()
                .border_1()
                .border_color(rgb(border))
                .bg(rgb(t.surface))
                .when(slot_no.is_none(), |d| d.opacity(0.5))
                .cursor_grab()
                .hover(move |d| d.border_color(rgb(hover_border)))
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
                        .text_xs()
                        .text_color(rgb(t.text_muted))
                        .child(slot_no.map_or("–".to_string(), |n| n.to_string())),
                )
                .child(
                    div()
                        .size(px(30.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .bg(rgb(t.avatar))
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
                                .text_color(rgb(t.text_muted))
                                .truncate()
                                .child(meta),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .px_1p5()
                        .rounded_sm()
                        .text_xs()
                        .bg(rgb(badge_bg))
                        .text_color(rgb(badge_fg))
                        .child(badge),
                )
                .child(
                    pill(
                        t,
                        ("vis", i),
                        if s.visible { "표시" } else { "숨김" },
                        false,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_visible(&vis_id, cx))),
                )
                .child(
                    pill(t, ("del", i), "✕", false)
                        .w(px(28.0))
                        .justify_center()
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.remove_source(&del_id, cx)),
                        ),
                )
        });

        let empty = self.sources.is_empty();

        div()
            .id("source-panel")
            .w(px(SOURCE_PANEL_W))
            .flex_none()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .overflow_y_scroll()
            .bg(rgb(t.panel))
            .border_r_1()
            .border_color(rgb(t.border))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("소스"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(t.text_muted))
                            .child(format!("{}/{} 송출", air.len(), self.sources.len())),
                    ),
            )
            .child(section_label(t, "정렬"))
            .child(div().flex().flex_wrap().gap_1p5().children(sorts.into_iter().enumerate().map(
                |(i, (mode, label))| {
                    pill(t, ("sort", i), label, self.sort == mode)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_sort(mode, cx)))
                },
            )))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(t.text_muted))
                    .child("줄을 끌어서 순서를 바꿔요. 정렬 상태에서 끌면 수동 정렬로 바뀌어요."),
            )
            .when(empty, |d| {
                d.child(
                    div()
                        .p_4()
                        .rounded_lg()
                        .border_1()
                        .border_color(rgb(t.border))
                        .text_xs()
                        .text_color(rgb(t.text_muted))
                        .child("아직 소스가 없어요. 위 입력칸에 방송국 URL이나 아이디를 붙여넣고 Enter를 누르세요."),
                )
            })
            .child(div().flex().flex_col().gap_1p5().children(rows))
            .child(section_label(t, "오프라인 방송"))
            .child(div().flex().gap_1p5().children(offline.into_iter().enumerate().map(
                |(i, (policy, label))| {
                    pill(t, ("offline", i), label, self.offline == policy)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_offline(policy, cx)))
                },
            )))
    }

    fn center(&self, t: &Theme, (pw, ph): (f32, f32), cx: &mut Context<Self>) -> Div {
        let preset = self.preset();
        let landscape = preset.orientation == Orientation::Landscape;
        let (cw, _) = preset.orientation.canvas_size();
        let scale = pw / cw;
        let theme = *t;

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
            let accent = t.accent;
            div()
                .id(("slot", i))
                .absolute()
                .left(px(r.x * scale))
                .top(px(r.y * scale))
                .w(px(r.w * scale))
                .h(px(r.h * scale))
                .overflow_hidden()
                .bg(rgb(t.slot))
                .border_1()
                .when(selected, |d| d.border_2())
                .border_color(rgb(if selected { t.accent } else { t.border_strong }))
                .when(!s.live, |d| d.opacity(0.5))
                .cursor_grab()
                .drag_over::<SlotDrag>(move |st, _, _, _| st.border_color(rgb(accent)))
                .on_drag(drag, move |d: &SlotDrag, pos, _, cx| {
                    ghost(d.name.clone(), pos, theme, cx)
                })
                .on_drop(cx.listener(move |this, d: &SlotDrag, _, cx| {
                    this.drop_source(&d.id, &drop_id, DropAction::Swap, cx)
                }))
                .on_click(cx.listener(move |this, _, _, cx| this.select(&pick_id, cx)))
                .map(|d| match self.previews.get(&s.id) {
                    // Latest decoded frame, cropped to fill the slot.
                    Some(p) => d.child(
                        img(p.image.clone())
                            .absolute()
                            .size_full()
                            .object_fit(ObjectFit::Cover),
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
                        .left(px(5.0))
                        .top(px(3.0))
                        .text_xs()
                        .text_color(rgb(t.text_muted))
                        .child((i + 1).to_string()),
                )
                .when(!s.live, |d| {
                    d.child(
                        div()
                            .absolute()
                            .right(px(5.0))
                            .top(px(3.0))
                            .text_xs()
                            .text_color(rgb(t.warn))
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
                        .bg(rgba(t.name_tag_bg))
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
                let hover = if active { t.accent } else { t.hover_border };
                div()
                    .id(("preset", ix))
                    .w(px(150.0))
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(if active { t.accent } else { t.border }))
                    .bg(rgb(t.surface))
                    .cursor_pointer()
                    .hover(move |d| d.border_color(rgb(hover)))
                    .on_click(cx.listener(move |this, _, _, cx| this.activate_preset(ix, cx)))
                    .child(div().child(p.name.clone()))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_xs()
                            .text_color(rgb(t.text_muted))
                            .child(format!(
                                "{} · {}:{}",
                                kind_label(p.kind),
                                p.aspect.w,
                                p.aspect.h
                            ))
                            .child(format!("Ctrl+{}", ix + 1)),
                    )
            });

        let hover = t.hover_border;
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
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(preset.name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(rgb(t.text_muted))
                            .child(format!(
                                "{} · 투명 배경",
                                if landscape {
                                    "가로형 1920×1080"
                                } else {
                                    "세로형 1080×1920"
                                }
                            )),
                    )
                    .child(div().text_xs().text_color(rgb(t.text_muted)).child("크기"))
                    .child(
                        pill(t, "size-down", "−", false)
                            .on_click(cx.listener(|this, _, _, cx| this.nudge_size(-20.0, cx))),
                    )
                    .child(div().w(px(52.0)).flex().justify_center().text_xs().child(
                        if preset.kind == LayoutKind::Grid {
                            "자동".to_string()
                        } else {
                            format!("{}px", preset.slot_size)
                        },
                    ))
                    .child(
                        pill(t, "size-up", "+", false)
                            .on_click(cx.listener(|this, _, _, cx| this.nudge_size(20.0, cx))),
                    ),
            )
            .child(
                div()
                    .p_4()
                    .rounded_lg()
                    .bg(rgb(t.preview_frame))
                    .border_1()
                    .border_color(rgb(t.preview_frame_border))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .relative()
                            .w(px(pw))
                            .h(px(ph))
                            .overflow_hidden()
                            .bg(rgb(t.canvas))
                            .border_1()
                            .border_color(rgb(t.pill_border))
                            .when(air.is_empty(), |d| {
                                d.flex().items_center().justify_center().child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(t.text_muted))
                                        .child("송출할 방송이 없어요"),
                                )
                            })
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
                            .font_weight(FontWeight::SEMIBOLD)
                            .mr_2()
                            .child("프리셋"),
                    )
                    .child(
                        pill(t, "tab-h", "가로형 16:9", landscape).on_click(cx.listener(
                            |this, _, _, cx| this.set_orientation(Orientation::Landscape, cx),
                        )),
                    )
                    .child(
                        pill(t, "tab-v", "세로형 9:16", !landscape).on_click(cx.listener(
                            |this, _, _, cx| this.set_orientation(Orientation::Portrait, cx),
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
                        .border_color(rgb(t.border))
                        .text_xs()
                        .text_color(rgb(t.text_muted))
                        .cursor_pointer()
                        .hover(move |d| d.border_color(rgb(hover)))
                        .on_click(cx.listener(|this, _, _, cx| this.clone_preset(cx)))
                        .child("+ 새 프리셋으로 저장"),
                ),
            )
    }

    fn inspector(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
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
            .map(|ix| (air[ix].name.clone(), air[ix].id.clone(), rects[ix]));

        div()
            .w(px(INSPECTOR_W))
            .flex_none()
            .flex()
            .flex_col()
            .gap_4()
            .p_4()
            .bg(rgb(t.panel))
            .border_l_1()
            .border_color(rgb(t.border))
            .child(div().font_weight(FontWeight::SEMIBOLD).child("레이아웃"))
            .child(section_label(t, "배치"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1p5()
                    .children(kinds.into_iter().enumerate().map(|(i, kind)| {
                        pill(t, ("kind", i), kind_label(kind), preset.kind == kind)
                            .on_click(cx.listener(move |this, _, _, cx| this.set_kind(kind, cx)))
                    })),
            )
            .child(section_label(t, "슬롯 비율 (사각형)"))
            .child(div().flex().flex_wrap().gap_1p5().children(
                aspects.into_iter().enumerate().map(|(i, aspect)| {
                    pill(
                        t,
                        ("aspect", i),
                        format!("{}:{}", aspect.w, aspect.h),
                        preset.aspect == aspect,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.set_aspect(aspect, cx)))
                }),
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .pt_4()
                    .border_t_1()
                    .border_color(rgb(t.border))
                    .child(section_label(t, "얼굴 맞춤"))
                    .child(
                        div()
                            .flex()
                            .gap_1p5()
                            .child(pill(t, "face-on", "켜기", self.face_follow).on_click(
                                cx.listener(|this, _, _, cx| this.set_face_follow(true, cx)),
                            ))
                            .child(pill(t, "face-off", "끄기", !self.face_follow).on_click(
                                cx.listener(|this, _, _, cx| this.set_face_follow(false, cx)),
                            )),
                    )
                    .when(self.face_follow, |d| {
                        d.child(section_label(t, "얼굴 크기")).child(
                            div().flex().gap_1p5().children(FaceSize::ALL.into_iter().map(
                                |size| {
                                    pill(
                                        t,
                                        ("face-size", size as usize),
                                        size.label(),
                                        self.face_size == size,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_face_size(size, cx)
                                    }))
                                },
                            )),
                        )
                    })
                    .child(div().text_xs().text_color(rgb(t.text_muted)).child(
                        if self.face_follow {
                            "방송 화면에서 얼굴을 찾아 슬롯마다 따라가요. 얼굴이 없으면 전체 화면을 보여줘요."
                        } else {
                            "방송 화면 전체를 슬롯 비율에 맞춰 가운데를 잘라 보여줘요."
                        },
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pt_4()
                    .border_t_1()
                    .border_color(rgb(t.border))
                    .child(section_label(t, "선택한 슬롯"))
                    .child(match selected {
                        Some((name, id, r)) => div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(name),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(t.text_muted))
                                    .child(format!("ch.sooplive.co.kr/{id}")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(t.text_muted))
                                    .child(format!("크롭 출력 {:.0}×{:.0}px", r.w, r.h)),
                            ),
                        None => div()
                            .text_xs()
                            .text_color(rgb(t.text_muted))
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
                    .border_color(rgb(t.border))
                    .child(section_label(t, "출력 (준비 중)"))
                    .child(div().text_xs().child("OBS · Spout2  crewcam-main"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(t.text_muted))
                            .child("웹소스  http://localhost:7777/out/main"),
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
        let (w, h) = self.preset().orientation.canvas_size();
        div()
            .flex()
            .gap_4()
            .px_4()
            .py_1p5()
            .bg(rgb(t.panel))
            .border_t_1()
            .border_color(rgb(t.border))
            .text_xs()
            .text_color(rgb(t.text_muted))
            .child(format!("LIVE {live}/{}", self.sources.len()))
            .when(checking > 0, |d| {
                d.child(format!("SOOP 조회 중 {checking}"))
            })
            .child(format!("{}초마다 상태 갱신", REFRESH_EVERY.as_secs()))
            .child(format!("출력 {w}×{h} · {}", self.preset().name))
            .child(if !self.receive {
                "영상 수신 꺼짐".to_string()
            } else {
                let (n, mbps, hardware) = self.ingest_totals();
                let decode = if hardware {
                    "GPU 디코딩"
                } else {
                    "CPU 디코딩"
                };
                if n == 0 {
                    "영상 수신 대기".to_string()
                } else {
                    format!("영상 수신 {n}개 · {mbps:.1}Mbps · {decode}")
                }
            })
            .when_some(self.face_detector(), |d, name| {
                d.child(format!("얼굴 감지 {name}"))
            })
    }
}
