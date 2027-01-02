//! Discord: connecting it, and how the slots of those speaking light up and
//! move.

use super::panels::{add_tile, in_fours, problem, tile, tile_image, warning};
use super::*;
use crate::gallery::Pick;
use crate::lights::{Layers, SAMPLE, SAMPLE_SLOT};
use crate::state::Voice;
use crewcam_art::EffectPreset;
use crewcam_discord::{PORTAL_URL, REDIRECT, Status, parse_app_id, settings_url};
use crewcam_layout::{LightStyle, Motion};
use gpui::ClipboardItem;
use std::path::PathBuf;

const LIGHT_COLORS: [(u32, &str); 7] = [
    (crate::state::LIGHT_COLOR, "초록"),
    (0xFFD43B, "노랑"),
    (0xFF8FC7, "분홍"),
    (0xFF5C5C, "빨강"),
    (0x5CC8FF, "하늘"),
    (0xA78BFA, "보라"),
    (0xFFFFFF, "흰색"),
];

impl Editor {
    /// Left out of the output for want of a face.
    pub(super) fn left_out(&self, id: &str) -> bool {
        self.faceless(id) && self.layout.no_face == NoFace::Hide
    }

    /// How the connection is doing: (what to say, connected, in trouble).
    fn voice_status(&self) -> (SharedString, bool, bool) {
        let text = match &self.voice.status {
            // The button says it.
            Status::Off => "".into(),
            Status::NoDiscord => "디스코드가 꺼져 있음 · 켜지면 자동 연결".into(),
            Status::Connecting => "연결하는 중…".into(),
            Status::Approve => "디스코드 창에서 「승인」 누르기".into(),
            Status::Failed(e) => return (e.clone().into(), false, true),
            Status::Ready => {
                let text = match &self.voice.channel {
                    Some(c) => format!("{} · {}명", c.name, c.members.len()),
                    None => "연결됨 · 음성 채널에 들어가면 시작".into(),
                };
                return (text.into(), true, false);
            }
        };
        (text, false, false)
    }

    /// 「디스코드 연동」: the connection, then what happens when people speak.
    pub(super) fn discord_panel(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let (status, _, failed) = self.voice_status();
        let linked = self.is_linked();
        let button = match linked {
            true => plain_button(t, "discord-open", "설정"),
            false => weak_button(t, "discord-open", Icon::Mic, "연동"),
        };
        let button = button
            .w_full()
            .on_click(cx.listener(|this, _, w, cx| this.open_discord(w, cx)));
        let body = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(button)
            .when(failed, |d| {
                d.child(hint(t, status).text_color(rgb(t.error)))
            });
        if !linked {
            return body;
        }

        let motions = self.motion_open.then(|| {
            select_list(t).children(Motion::ALL.into_iter().enumerate().map(|(i, motion)| {
                select_row(t, ("motion", i), self.motion == motion)
                    .child(motion.label())
                    .on_click(cx.listener(move |this, _, _, cx| this.set_motion(motion, cx)))
            }))
        });
        let motion = select_field(t, "motion-field")
            .child(div().flex_1().child(self.motion.label()))
            .child(icon(Icon::ChevronDown, px(16.0), t.text_sub))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_motions(cx)));

        let none = self.effects.is_empty() && self.effects_on.is_empty();
        let none = tile(t, "effect-none", none)
            .text_size(size::caption())
            .text_color(rgb(t.text_sub))
            .child("없음")
            .on_click(cx.listener(|this, _, _, cx| this.clear_effects(cx)));
        let mut tiles = vec![none];
        for (i, style) in LightStyle::ALL.into_iter().enumerate() {
            tiles.push(
                tile(t, ("effect", i), self.effects.contains(style))
                    .tooltip(tip(style.label()))
                    .children(self.lights.samples.get(i).map(|l| sample(t, l)))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_effect(style, cx))),
            );
        }
        for (i, (effect, thumb)) in EffectPreset::ALL
            .into_iter()
            .zip(&self.effect_thumbs)
            .enumerate()
        {
            let pick = Pick::Preset(effect);
            tiles.push(
                tile(t, ("effect-picture", i), self.effects_on.contains(&pick))
                    .tooltip(tip(effect.label()))
                    .child(tile_image(thumb, t.silhouette))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.toggle_picture(pick.clone(), cx)),
                    ),
            );
        }
        for (i, own) in self.own_effects.iter().enumerate() {
            let on = self.effects_on.contains(&Pick::Own(own.path.clone()));
            tiles.push(self.own_tile(
                t,
                ("effect-own", i),
                own,
                (on, t.silhouette),
                (
                    |this: &mut Self, path: &PathBuf, cx: &mut Context<Self>| {
                        this.toggle_picture(Pick::Own(path.clone()), cx)
                    },
                    Self::remove_effect,
                ),
                cx,
            ));
        }
        tiles.push(
            add_tile(t, "effect-add").on_click(cx.listener(|this, _, _, cx| this.add_effect(cx))),
        );
        let covers = |p: &crate::gallery::LoadedPicture| {
            let p = &p.output;
            !crate::frame::clear_middle(p.rgba(), p.width(), p.height())
        };
        body.child(
            section(t, "말할 때 움직임").child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(motion)
                    .children(motions),
            ),
        )
        .child(
            section(t, "말할 때 효과")
                .child(in_fours(tiles))
                .children(problem(t, &self.effect_error))
                .when(self.effect_pictures().any(covers), |d| {
                    d.child(warning(t, "가운데가 막혀 얼굴이 가려짐"))
                })
                .when(!self.effects.is_empty(), |d| {
                    d.child(
                        div()
                            .pt_1()
                            .child(self.colors(t, Paint::Light, &LIGHT_COLORS, cx)),
                    )
                }),
        )
    }

    /// Setting Discord up, or, once connected, saying who is who.
    pub(super) fn discord_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let ready = self.voice.status == Status::Ready;
        let title = match ready {
            true => "디스코드 설정",
            false => "디스코드 연동",
        };
        let content = div().child(Self::dialog_title(
            t,
            Icon::Mic,
            title,
            icon_button(t, "discord-close", Icon::Close, "닫기 (Esc)")
                .on_click(cx.listener(|this, _, _, cx| this.close_discord(cx))),
        ));
        let content = if ready {
            self.discord_people(t, content, cx)
        } else {
            self.discord_setup(t, content, cx)
        };
        Self::dialog(t, 520.0, content)
    }

    fn discord_setup(&self, t: &Theme, content: Div, cx: &mut Context<Self>) -> Div {
        let step = |n: usize, title: &'static str| {
            div()
                .flex()
                .items_center()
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
                        .text_color(rgb(t.accent))
                        .text_size(size::caption())
                        .font_weight(FontWeight::BOLD)
                        .child(n.to_string()),
                )
                .child(div().flex_1().min_w_0().child(title))
        };
        let (status, _, failed) = self.voice_status();
        let idle = matches!(self.voice.status, Status::Off | Status::Failed(_));
        // Straight to the app once it is known.
        let page = parse_app_id(&self.discord_input.read(cx).text())
            .map_or_else(|| PORTAL_URL.to_string(), |id| settings_url(&id));
        let note = match &self.discord_error {
            Some(e) => Some((e.clone(), true)),
            None if self.voice.status == Status::Off => None,
            None => Some((status, failed)),
        };
        content
            .child(
                step(1, "「New Application」으로 앱 만들기").child(
                    plain_button(t, "discord-portal", "페이지 열기")
                        .on_click(move |_, _, cx| cx.open_url(&page)),
                ),
            )
            .child(
                step(2, "「OAuth2」에서 Public Client 켜고 주소 추가").child(
                    plain_button(t, "discord-redirect", "주소 복사").on_click(|_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(REDIRECT.into()))
                    }),
                ),
            )
            .child(step(3, "저장하고 Client ID 붙여 넣기"))
            .child(self.discord_input.clone())
            .when_some(note, |d, (note, bad)| {
                d.child(
                    div()
                        .text_size(size::caption())
                        .line_height(px(20.0))
                        .text_color(rgb(if bad { t.error } else { t.accent_weak_text }))
                        .child(sentences(note)),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1())
                    .when(!idle, |d| {
                        d.child(
                            plain_button(t, "discord-stop", "연동 그만두기").on_click(
                                cx.listener(|this, _, _, cx| this.disconnect_discord(cx)),
                            ),
                        )
                    })
                    .child(
                        primary_button(t, "discord-connect", Icon::Mic, "연동")
                            .on_click(cx.listener(|this, _, _, cx| this.connect_discord(cx))),
                    ),
            )
    }

    fn discord_people(&self, t: &Theme, content: Div, cx: &mut Context<Self>) -> Div {
        let matches = self.matches();
        let members = self.members();
        let rows = order::sorted(&self.sources, self.sort)
            .into_iter()
            .enumerate()
            .map(|(i, s)| {
                let found = matches.get(&s.id);
                let picked = self.picked_voice(&s.id);
                let member = found.and_then(|(id, _)| members.iter().find(|m| m.id == *id));
                let (who, known) = match (member, picked) {
                    (Some(m), _) => (m.name.clone(), true),
                    (None, Some(v)) if v.id.is_some() => {
                        (format!("{} (채널에 없음)", v.name), false)
                    }
                    // Nobody by that name, or nobody as the user said.
                    (None, _) => ("연결 안 함".into(), false),
                };
                let open = self.matching.as_deref() == Some(s.id.as_str());
                let (id, hover) = (s.id.clone(), t.fill_hover);
                let head = div()
                    .id(("voice-row", i))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px(px(12.0))
                    .h(px(40.0))
                    .rounded(px(10.0))
                    .cursor_pointer()
                    .hover(move |d| d.bg(rgb(hover)))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_matching(&id, cx)))
                    .child(div().size(px(8.0)).flex_none().rounded_full().bg(rgb(
                        match self.is_speaking(&s.id) {
                            true => self.light_color,
                            false => t.silhouette,
                        },
                    )))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(s.name.clone()),
                    )
                    .when(found.is_some_and(|(_, auto)| *auto), |d| {
                        d.child(badge("자동", t.accent_weak, t.accent_weak_text))
                    })
                    .child(
                        div()
                            .max_w(px(200.0))
                            .truncate()
                            .text_size(size::caption())
                            .text_color(rgb(if known { t.text_sub } else { t.text_faint }))
                            .child(who),
                    )
                    .child(icon(Icon::ChevronDown, px(16.0), t.text_muted));
                let choices = open.then(|| {
                    let choose = |n: usize, label: String, on: bool, voice: Option<Voice>| {
                        let id = s.id.clone();
                        let chip = chip(t, ("voice-pick", n), label, on)
                            .when(!on, |d| d.bg(rgb(t.elevated)));
                        chip.on_click(cx.listener(move |this, _, _, cx| {
                            this.pick_voice(&id, voice.clone(), cx)
                        }))
                    };
                    let people = members.iter().enumerate().map(|(n, m)| {
                        let on = picked.is_some_and(|v| v.id.as_ref() == Some(&m.id));
                        let voice = Voice {
                            id: Some(m.id.clone()),
                            name: m.name.clone(),
                        };
                        choose(n + 2, m.name.clone(), on, Some(voice))
                    });
                    let nobody = Voice {
                        id: None,
                        name: String::new(),
                    };
                    let off = picked.is_some_and(|v| v.id.is_none());
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1p5()
                        .px(px(12.0))
                        .pb(px(12.0))
                        .child(choose(0, "이름으로 자동".into(), picked.is_none(), None))
                        .children(people)
                        .child(choose(1, "연결 안 함".into(), off, Some(nobody)))
                });
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .rounded(px(10.0))
                    .bg(rgb(t.fill))
                    .child(head)
                    .children(choices)
            });
        let rows: Vec<Div> = rows.collect();
        let empty = rows.is_empty();
        content
            .child(caption(t, self.voice_status().0))
            .child(
                div()
                    .id("voice-rows")
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .max_h(px(420.0))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .when(empty, |d| d.child(caption(t, "방송인 없음")))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        plain_button(t, "discord-off", "디스코드 연동 끊기")
                            .on_click(cx.listener(|this, _, _, cx| this.disconnect_discord(cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        primary_button(t, "discord-done", Icon::Check, "확인")
                            .on_click(cx.listener(|this, _, _, cx| this.close_discord(cx))),
                    ),
            )
    }
}

/// A light style on a blank slot.
fn sample(t: &Theme, [around, upon]: &Layers) -> Div {
    let layer = |image: &Option<Arc<RenderImage>>, side: f32| {
        let at = (SAMPLE - side) / 2.0;
        image.clone().map(|i| {
            img(i)
                .absolute()
                .left(px(at))
                .top(px(at))
                .size(px(side))
                .object_fit(ObjectFit::Fill)
        })
    };
    let inset = px((SAMPLE - SAMPLE_SLOT) / 2.0);
    div()
        .relative()
        .size(px(SAMPLE))
        .children(layer(around, SAMPLE))
        .child(
            div()
                .absolute()
                .left(inset)
                .top(inset)
                .size(px(SAMPLE_SLOT))
                .bg(rgb(t.silhouette)),
        )
        .children(layer(upon, SAMPLE_SLOT))
}
