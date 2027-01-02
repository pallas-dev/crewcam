//! Dialogs over the window: adding broadcasters, the priority region, the
//! frame prompt, connecting a broadcast program, and the notices.

use super::*;
use crate::prompts::Ai;

/// OBS cannot receive Spout2 without it.
const SPOUT_PLUGIN_URL: &str = "https://github.com/Off-World-Live/obs-spout2-plugin/releases";

impl Editor {
    /// 「AI 프롬프트 생성」: copies a prompt for an image AI, made from a concept.
    pub(super) fn ai_prompt_overlay(&self, t: &Theme, what: Ai, cx: &mut Context<Self>) -> Div {
        let (title, place) = match what {
            Ai::Frame => ("프레임 AI 프롬프트", "프레임"),
            Ai::Scene => ("빈 화면 AI 프롬프트", "얼굴 > 얼굴이 없을 때"),
            Ai::Effect => ("효과 AI 프롬프트", "디스코드 연동 > 말할 때 효과"),
        };
        let empty = self.concept_input.read(cx).text().trim().is_empty();
        Self::dialog(
            t,
            580.0,
            div()
                .child(Self::dialog_title(
                    t,
                    Icon::Pencil,
                    title,
                    icon_button(t, "ai-close", Icon::Close, "닫기")
                        .on_click(cx.listener(|this, _, _, cx| this.close_ai_prompt(cx))),
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(caption(t, "컨셉"))
                        .child(self.concept_input.clone()),
                )
                .child(hint(
                    t,
                    format!("1. 프롬프트 복사\n2. AI에 붙여 넣고 다운로드\n3. {place} > +로 추가"),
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
                                    "복사됨"
                                } else {
                                    "프롬프트 복사"
                                },
                            )
                            .map(|d| {
                                if empty {
                                    d.opacity(0.4)
                                        .cursor_default()
                                        .tooltip(tip("컨셉 입력 필요"))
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
    /// Spout2 output in one line: (status, sending, failed).
    pub(super) fn spout_status(&self) -> (String, bool, bool) {
        match &self.output_state {
            None => ("GPU를 쓸 수 없음".into(), false, true),
            Some(OutputState::Off) => ("꺼짐".into(), false, false),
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

    /// The same for the browser source.
    fn browser_status(&self) -> (String, bool, bool) {
        let (watchers, error) = &self.browser_view;
        let on = matches!(self.output_state, Some(OutputState::Sending { .. }));
        match (self.browser_address(), error, watchers) {
            (None, ..) => ("주소를 열 수 없음".into(), false, true),
            (_, Some(e), 1..) => (e.clone(), false, true),
            (_, _, 0) => ("연결된 방송 프로그램 없음".into(), false, false),
            (_, _, n) if on => (format!("보내는 중 · {n}곳"), true, false),
            (_, _, n) => (format!("연결됨 · {n}곳 · 시작 전"), false, false),
        }
    }

    /// Dialog over everything: a captured frame of the source with its faces
    /// boxed. Dragging a box (or clicking a face) sets the priority region:
    /// only faces inside it are followed.
    pub(super) fn picker_overlay(
        &self,
        t: &Theme,
        vw: f32,
        vh: f32,
        cx: &mut Context<Self>,
    ) -> Div {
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
        let dragged = picker.drag.is_some().then(|| cx.entity().downgrade());

        let frame = div()
            .relative()
            .w(px(fw))
            .h(px(fh))
            .rounded(px(12.0))
            .overflow_hidden()
            .bg(rgb(t.fill))
            // Where the frame ends up on screen, for turning drags into frame positions.
            .child(
                canvas(
                    move |b, _, _| bounds.set(b),
                    // A drag goes on past the frame, and out of the window.
                    move |_, _, window, _| {
                        let Some(editor) = dragged else { return };
                        let ended = editor.clone();
                        window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                            if phase != DispatchPhase::Capture {
                                return;
                            }
                            editor
                                .update(cx, |this, cx| match e.dragging() {
                                    true => this.region_move(e.position, cx),
                                    false => this.region_up(e.position, cx),
                                })
                                .ok();
                        });
                        window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                                ended
                                    .update(cx, |this, cx| this.region_up(e.position, cx))
                                    .ok();
                            }
                        });
                    },
                )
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
                    .children(view.faces.iter().flatten().map(|f| {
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
                    // For a click too quick to be drawn as a drag.
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, e: &MouseUpEvent, _, cx| this.region_up(e.position, cx)),
                    )
            });

        let message: Option<(String, bool)> = match (&picker.error, &picker.view) {
            (Some(e), _) => Some((e.to_string(), true)),
            (None, Some(v)) if v.faces.as_ref().is_some_and(Vec::is_empty) && !fixed => Some((
                "얼굴을 못 찾음 · 얼굴 종류를 바꾸거나 구역을 직접 그리기".into(),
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
                        .text_size(size::caption())
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("얼굴을 못 찾으면 구역 그대로 보여주기"),
                )
                .child(
                    switch(t, "region-fixed", None, "", fixed)
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_fixed(&id, cx))),
                )
        };
        let actions = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_1())
            .when(has_region, |d| {
                let id = id.clone();
                d.child(
                    plain_button(t, "region-clear", "구역 지우기")
                        .on_click(cx.listener(move |this, _, _, cx| this.clear_region(&id, cx))),
                )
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
                                .child("따라갈 얼굴 고르기"),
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
                        .child(
                            segmented(t).children(Faces::ALL.into_iter().enumerate().map(
                                |(i, faces)| {
                                    let id = picker.id.clone();
                                    segment(t, ("faces", i), None, faces.label(), kind == faces)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.set_faces(&id, faces, cx)
                                        }))
                                },
                            )),
                        ),
                )
                .child(frame)
                .when(has_region, |d| d.child(fixed_row))
                .when_some(message, |d, (text, error)| {
                    d.child(
                        div()
                            .text_size(size::caption())
                            .text_color(rgb(if error { t.error } else { t.text_muted }))
                            .child(sentences(text)),
                    )
                })
                .child(actions),
        )
    }

    /// Dimmed layer over the window with `content` in a centred dialog card.
    pub(super) fn dialog(t: &Theme, width: f32, content: Div) -> Div {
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

    pub(super) fn dialog_title(
        t: &Theme,
        glyph: Icon,
        title: &'static str,
        close: Stateful<Div>,
    ) -> Div {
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
    pub(super) fn add_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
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
                        .when_some(self.input_error.clone(), |d, err| {
                            d.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(icon(Icon::Alert, px(16.0), t.error))
                                    .text_size(size::caption())
                                    .text_color(rgb(t.error))
                                    .child(sentences(err)),
                            )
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
                        .child(
                            primary_button(t, "add", Icon::Plus, "추가").on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let text = input.read(cx).text();
                                    this.add_from_input(text, cx);
                                },
                            )),
                        ),
                ),
        )
    }

    /// The sender name receivers list: the one actually in use once sending started
    /// (another program may already hold the default).
    pub(super) fn sender_label(&self) -> &str {
        match &self.output_state {
            Some(OutputState::Sending { name, .. }) => name.as_str(),
            _ => crate::ingest::sender_name(),
        }
    }

    /// How to receive crewcam in a broadcast program. Opens
    /// from 「연동하기」 and, unless turned off, when starting.
    /// Offers a newer release found on GitHub at start.
    pub(super) fn update_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let Some(release) = &self.update else {
            return div();
        };
        let installed = crate::update::installed();
        let body = if self.updating {
            "받은 뒤 자동으로 다시 켜짐".to_string()
        } else if installed {
            format!("지금 버전 {} · 설정 유지", crate::update::CURRENT)
        } else {
            format!(
                "지금 버전 {} · 릴리스 페이지에서 직접 받기",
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
                    "새 버전",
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
                        .child(sentences(body)),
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
    pub(super) fn soop_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let line = |s: &'static str| {
            div()
                .text_size(size::caption())
                .text_color(rgb(t.text_sub))
                .line_height(px(20.0))
                .child(sentences(s))
        };
        Self::dialog(
            t,
            440.0,
            div()
                .child(Self::dialog_title(
                    t,
                    Icon::Alert,
                    "SOOP Live 설치 필요",
                    icon_button(t, "soop-close", Icon::Close, "닫기")
                        .on_click(cx.listener(|this, _, _, cx| this.close_soop_guide(cx))),
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(line("방송을 받으려면 SOOP Live(PC 뷰어) 필요"))
                        .child(line("설치한 뒤 「다시 확인」")),
                )
                .when(self.soop_still_missing, |d| {
                    d.child(
                        div()
                            .text_size(size::caption())
                            .text_color(rgb(t.error))
                            .child(sentences("아직 설치되지 않음")),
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
    pub(super) fn about_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        const SOURCE: &str = "https://github.com/pallas-dev/crewcam";
        const LICENSE: &str = "https://github.com/pallas-dev/crewcam/blob/main/LICENSE";
        const NOTICES: &str =
            "https://github.com/pallas-dev/crewcam/blob/main/packaging/THIRD-PARTY-NOTICES.md";
        let line = |s: &'static str| {
            div()
                .text_size(size::caption())
                .text_color(rgb(t.text_sub))
                .line_height(px(20.0))
                .child(sentences(s))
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
                        .child(line("자유 소프트웨어 (GNU AGPL v3.0)"))
                        .child(line(
                            "사용·수정·배포 가능, 배포할 때는 같은 라이선스로 전체 소스 공개",
                        ))
                        .child(line("보증 없음")),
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
    pub(super) fn close_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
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

    pub(super) fn link_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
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
                                .child(sentences(body)),
                        ),
                )
        };

        let browser = self.link_browser;
        let choice = segmented(t).children([("Spout2", false), ("브라우저 소스", true)].map(
            |(label, to)| {
                segment(t, ("link-kind", to as usize), None, label, browser == to)
                    .flex_1()
                    .on_click(cx.listener(move |this, _, _, cx| this.show_link(to, cx)))
            },
        ));
        let (status, sending, failed) = match browser {
            true => self.browser_status(),
            false => self.spout_status(),
        };
        let body = div().flex().flex_col().gap_4().child(choice).child(
            div().p_3().rounded(px(12.0)).bg(rgb(t.fill)).child(
                output_row(t, Icon::Broadcast, "지금 상태", status.into(), sending)
                    .when(failed, |d| d.child(badge("오류", t.error_bg, t.error))),
            ),
        );
        let body = if browser {
            let copied = match self.link_copied {
                true => "복사됨",
                false => "복사",
            };
            body.child(step(
                0,
                "브라우저(웹) 소스 추가",
                "플러그인 설치 없음 · 지연은 Spout2보다 조금 김".into(),
            ))
            .child(
                step(
                    1,
                    "URL 붙여 넣기",
                    self.browser_address().unwrap_or_default(),
                )
                .child(
                    plain_button(t, "browser-address", copied)
                        .flex_none()
                        .on_click(cx.listener(|this, _, _, cx| this.copy_browser_address(cx))),
                ),
            )
            .child(step(2, "너비 1920, 높이 1080", "배경은 투명".into()))
            .child(step(
                3,
                "crewcam 먼저 켜기",
                "나중에 켰으면 방송 프로그램에서 소스 새로 고침".into(),
            ))
        } else {
            body.child(
                step(
                    0,
                    "Spout2 플러그인 설치",
                    "OBS에 Spout2 소스가 없을 때만".into(),
                )
                .child(
                    plain_button(t, "spout-plugin", "다운로드")
                        .flex_none()
                        .on_click(|_, _, cx| cx.open_url(SPOUT_PLUGIN_URL)),
                ),
            )
            .child(step(
                1,
                "Spout2 소스 추가",
                format!("송출자 {}", self.sender_label()),
            ))
            .child(step(
                2,
                "합성 방식(Composite mode)을 Default로",
                "Opaque면 배경이 검게 나옴".into(),
            ))
            .child(step(3, "화면 크기에 맞추기", "1920×1080".into()))
        };

        Self::dialog(
            t,
            440.0,
            div()
                .child(Self::dialog_title(
                    t,
                    Icon::Broadcast,
                    "연동하기",
                    icon_button(t, "link-close", Icon::Close, "닫기")
                        .on_click(cx.listener(|this, _, _, cx| this.close_link(cx))),
                ))
                .child(body)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1())
                        .child(
                            primary_button(t, "link-ok", Icon::Check, "확인")
                                .on_click(cx.listener(|this, _, _, cx| this.close_link(cx))),
                        ),
                ),
        )
    }
}
