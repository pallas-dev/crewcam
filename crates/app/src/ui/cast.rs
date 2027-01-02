//! The broadcasters: the row at the bottom (everyone, on air or not, in
//! order) and the panel with one's settings.

use super::*;
use crate::editor::{Show, Spot, Tool};
use crewcam_discord::Status;

impl Editor {
    /// What is wrong with a source, if anything.
    fn trouble(&self, id: &str) -> Option<String> {
        let (trouble, _) = describe(self.status_of(id));
        trouble.or_else(|| self.ingest_view(id).and_then(describe_ingest))
    }

    fn status_badge(&self, t: &Theme, id: &str) -> Div {
        let status = self.status_of(id);
        let (bg, fg) = match status {
            SourceStatus::Live { .. } | SourceStatus::LoginRequired => (t.live_bg, t.live_fg),
            SourceStatus::Error(_) => (t.error_bg, t.error),
            _ => (t.fill, t.text_muted),
        };
        badge(describe(status).1, bg, fg)
    }

    pub(super) fn cast(&self, t: &Theme, window: &Window, cx: &mut Context<Self>) -> Div {
        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display);
        let theme = *t;
        let chips = display.iter().enumerate().map(|(i, s)| {
            let place = air.iter().position(|a| a.id == s.id).map(|n| n + 1);
            let selected = self.selected() == Some(s.id.as_str());
            let trouble = self.trouble(&s.id);
            let spot = Spot::Chip(s.id.clone());
            let (id, drop_id, at) = (s.id.clone(), s.id.clone(), spot.clone());
            let (accent, hover) = (t.accent, t.fill_hover);
            let drag = RowDrag {
                id: s.id.clone(),
                name: s.name.clone().into(),
            };
            let on = place.is_some();
            div()
                .id(("chip", i))
                .relative()
                .h(px(40.0))
                .max_w(px(220.0))
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .pl(px(8.0))
                .pr(px(12.0))
                .rounded(px(12.0))
                .border_2()
                .border_color(transparent_black())
                .bg(rgb(t.fill))
                .hover(move |d| d.bg(rgb(hover)))
                .when(selected, |d| {
                    d.bg(rgb(t.accent_weak)).border_color(rgb(t.accent))
                })
                .cursor_pointer()
                .when_some(trouble.clone(), |d, e| d.tooltip(tip(e)))
                .drag_over::<RowDrag>(move |st, _, _, _| st.border_color(rgb(accent)))
                .on_drag(drag, move |d: &RowDrag, pos, _, cx| {
                    ghost(d.name.clone(), pos, theme, cx)
                })
                .on_drop(cx.listener(move |this, d: &RowDrag, _, cx| {
                    this.drop_source(&d.id, &drop_id, DropAction::Move, cx)
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_panel(Show::Person(id.clone()), at.clone(), window, cx)
                }))
                .child(self.mark(spot))
                .child(
                    div()
                        .size(px(22.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(7.0))
                        .text_size(size::tiny())
                        .font_weight(FontWeight::SEMIBOLD)
                        .map(|d| match (place, s.visible) {
                            (Some(n), _) => d
                                .bg(rgb(t.accent_weak))
                                .text_color(rgb(t.accent_weak_text))
                                .child(n.to_string()),
                            (None, false) => d.child(icon(Icon::EyeOff, px(16.0), t.text_faint)),
                            (None, true) => {
                                d.child(div().size(px(8.0)).rounded_full().bg(rgb(t.silhouette)))
                            }
                        }),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(if on { t.text } else { t.text_faint }))
                        .child(s.name.clone()),
                )
                .map(|d| match (&trouble, on) {
                    (Some(_), _) => d.child(icon(Icon::Alert, px(16.0), t.warn)),
                    (None, false) if s.visible => d.child(self.status_badge(t, &s.id)),
                    _ => d,
                })
        });
        let chips: Vec<_> = chips.collect();

        div()
            .h(px(CAST_H))
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .px_5()
            .bg(rgb(t.surface))
            .border_t_1()
            .border_color(rgb(t.border))
            .when(!self.sources.is_empty(), |d| {
                d.child(
                    weak_button(t, "open-add", Icon::Plus, "추가")
                        .h(px(40.0))
                        .relative()
                        .child(self.mark(Spot::Add))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_panel(window, cx);
                            this.open_add(window, cx)
                        })),
                )
            })
            .child(
                div()
                    .id("cast")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .overflow_x_scroll()
                    .children(chips),
            )
            .when(window.viewport_size().width >= px(1000.0), |d| {
                d.children(self.sizes(t))
            })
            .when(self.sources.len() > 1, |d| {
                d.child(
                    icon_button(t, "open-order", Icon::Sort, "순서 정하기")
                        .relative()
                        .size(px(40.0))
                        .child(self.mark(Spot::Tool(Tool::Order)))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_panel(
                                Show::Tool(Tool::Order),
                                Spot::Tool(Tool::Order),
                                window,
                                cx,
                            )
                        })),
                )
            })
    }

    /// What the wheel sets, and a word when that makes the picture soft.
    fn sizes(&self, t: &Theme) -> Option<Div> {
        if self.sources.is_empty() {
            return None;
        }
        let one = |key: &'static str, what: String| {
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(badge(key, t.fill, t.text_muted))
                .child(caption(t, what))
        };
        let soft = self.max_zoom().filter(|&z| z >= SOFT_ZOOM);
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_3()
                .when_some(soft, |d, z| {
                    d.child(
                        div()
                            .id("soft")
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_size(size::caption())
                            .text_color(rgb(t.warn))
                            .child(icon(Icon::Alert, px(16.0), t.warn))
                            .child(format!("{z:.1}배 확대")),
                    )
                })
                .child(one("휠", format!("크기 {:.0}", self.shown_slot_size())))
                .child(one(
                    "Ctrl+휠",
                    format!("얼굴 {:.0}%", self.face_size.percent()),
                )),
        )
    }

    /// 「순서」: how the broadcasters are ordered.
    pub(super) fn order_panel(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let sorts = [
            (SortMode::Manual, "직접 정하기"),
            (SortMode::LiveFirst, "방송 중 먼저"),
            (SortMode::Added, "추가한 순서"),
            (SortMode::NameAsc, "이름 A→Z"),
            (SortMode::NameDesc, "이름 Z→A"),
        ];
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(sorts.into_iter().enumerate().map(|(i, (mode, label))| {
                        choice(t, ("sort", i), label, self.sort == mode)
                            .on_click(cx.listener(move |this, _, _, cx| this.set_sort(mode, cx)))
                    })),
            )
            .child(
                plain_button(t, "refresh", "방송 상태 새로고침")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_all(cx))),
            )
    }

    /// One broadcaster's settings.
    pub(super) fn person_panel(&self, t: &Theme, id: &str, cx: &mut Context<Self>) -> Div {
        let Some(s) = self.sources.iter().find(|s| s.id == id) else {
            return div();
        };
        let kind = self.faces(id);
        let has_region = self.region(id).is_some();
        let trouble = self.trouble(id);
        let (face_id, show_id, del_id, voice_id) = (
            id.to_string(),
            id.to_string(),
            id.to_string(),
            id.to_string(),
        );
        let ready = self.voice.status == Status::Ready;
        let voice = ready.then(|| {
            let matches = self.matches();
            let found = matches.get(id).and_then(|(who, _)| {
                let m = self.members().iter().find(|m| m.id == *who)?;
                Some(m.name.clone())
            });
            found.unwrap_or_else(|| "연결 안 함".into())
        });

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.status_badge(t, id))
                    .child(
                        hint(t, format!("sooplive.com/station/{id}"))
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    ),
            )
            .when_some(trouble, |d, e| {
                d.child(
                    div()
                        .text_size(size::caption())
                        .text_color(rgb(t.warn))
                        .line_height(px(20.0))
                        .child(sentences(e)),
                )
            })
            .child(section(t, "닉네임").child(self.rename_input.clone()))
            .child(section(t, "얼굴 종류").child(segmented(t).children(
                Faces::ALL.into_iter().enumerate().map(|(i, faces)| {
                    let id = id.to_string();
                    segment(t, ("person-faces", i), None, faces.label(), kind == faces)
                        .flex_1()
                        .px_0()
                        .on_click(cx.listener(move |this, _, _, cx| this.set_faces(&id, faces, cx)))
                }),
            )))
            .child(
                section(t, "다른 사람 얼굴이 잡히나요?").child(
                    weak_button(
                        t,
                        "person-region",
                        Icon::FaceScan,
                        match has_region {
                            true => "따라갈 얼굴 바꾸기",
                            false => "따라갈 얼굴 고르기",
                        },
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.open_picker(&face_id, cx))),
                ),
            )
            .when_some(voice, |d, who| {
                d.child(
                    section(t, "디스코드").child(
                        plain_button(t, "person-voice", "")
                            .child(icon(Icon::Mic, px(16.0), t.text_sub))
                            .child(div().min_w_0().truncate().child(who))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_discord(window, cx);
                                this.matching = Some(voice_id.clone());
                            })),
                    ),
                )
            })
            .child(divider(t))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        plain_button(t, "person-show", "")
                            .flex_1()
                            .child(icon(
                                if s.visible { Icon::EyeOff } else { Icon::Eye },
                                px(16.0),
                                t.text_sub,
                            ))
                            .child(if s.visible { "숨기기" } else { "보이기" })
                            .on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.toggle_visible(&show_id, cx)
                                }),
                            ),
                    )
                    .child(
                        plain_button(t, "person-remove", "")
                            .flex_1()
                            .text_color(rgb(t.error))
                            .child(icon(Icon::Trash, px(16.0), t.error))
                            .child("삭제")
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.remove_source(&del_id, cx)),
                            ),
                    ),
            )
    }
}
