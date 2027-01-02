//! The preview, which is most of the window: the canvas as it is sent out.
//! The wheel sizes the slots, with Ctrl the faces in them. Slots swap by
//! dragging, and pressing one (or a name) opens its settings next to it.

use super::*;
use crate::cutout;
use crate::editor::{Show, Spot, Tool};
use crewcam_layout::{Pose, picture_area, picture_strength};
use crewcam_output::{Layer, light_area};
use gpui::ScrollEvent;

/// The canvas as big as it fits on a stage of `w`×`h`.
fn fitted((w, h): (f32, f32)) -> Rect {
    let scale = (w / CANVAS.0).min(h / CANVAS.1);
    let (cw, ch) = (CANVAS.0 * scale, CANVAS.1 * scale);
    Rect {
        x: (w - cw) / 2.0,
        y: (h - ch) / 2.0,
        w: cw,
        h: ch,
    }
}

/// `r` with its edges on whole device pixels, `grid` of them per pixel of the
/// canvas. What is laid over each other would be rounded apart otherwise.
fn on_grid(r: Rect, grid: f32) -> Rect {
    let whole = |v: f32| (v * grid).round() / grid;
    let (x, y) = (whole(r.x), whole(r.y));
    Rect {
        x,
        y,
        w: whole(r.right()) - x,
        h: whole(r.bottom()) - y,
    }
}

/// Whole steps in `turned` notches of the wheel, and what is left for later.
/// Windows may be set to less than a full notch's worth of lines, and
/// touchpads send many small turns.
fn wheel_steps(turned: f32) -> (f32, f32) {
    match turned.abs() < 0.3 {
        true => (0.0, turned),
        false => (turned.signum() * turned.abs().round().clamp(1.0, 4.0), 0.0),
    }
}

/// The preview's size in a window of `viewport`.
pub(super) fn stage_size(window: &Window) -> (f32, f32) {
    let v = window.viewport_size();
    (
        f32::from(v.width),
        (f32::from(v.height) - TOP_BAR_H - CAST_H).max(160.0),
    )
}

impl Editor {
    fn on_wheel(&mut self, e: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        // Lines on a mouse, pixels on a touchpad.
        let notches = f32::from(e.delta.pixel_delta(px(40.0)).y) / 120.0;
        if self.wheel * notches < 0.0 {
            self.wheel = 0.0;
        }
        let (steps, left) = wheel_steps(self.wheel + notches);
        self.wheel = left;
        if steps == 0.0 {
            return;
        }
        match e.modifiers.control {
            true => self.nudge_face_size(5.0 * steps, cx),
            false => self.nudge_size(10.0 * steps, cx),
        }
    }

    /// Where slot `id` is in the window, if it is on air.
    pub(super) fn slot_bounds(&self, id: &str, window: &Window) -> Option<gpui::Bounds<Pixels>> {
        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display);
        let i = air.iter().position(|s| s.id == id)?;
        let names: Vec<&str> = air.iter().map(|s| s.name.as_str()).collect();
        let r = self.placement(&names).slots.get(i)?.card;
        let canvas = fitted(stage_size(window));
        let scale = canvas.w / CANVAS.0;
        Some(gpui::Bounds {
            origin: gpui::point(
                px(canvas.x + r.x * scale),
                px(canvas.y + r.y * scale + TOP_BAR_H),
            ),
            size: gpui::size(px(r.w * scale), px(r.h * scale)),
        })
    }

    pub(super) fn stage(&self, t: &Theme, window: &Window, cx: &mut Context<Self>) -> Div {
        let size = stage_size(window);
        let dots = window.scale_factor();
        let mut canvas = fitted(size);
        canvas.x = (canvas.x * dots).round() / dots;
        canvas.y = (canvas.y * dots).round() / dots;
        let empty = self.sources.is_empty();
        div()
            .relative()
            .w_full()
            .h(px(size.1))
            .flex_none()
            .overflow_hidden()
            .bg(rgb(t.preview_frame))
            .when(!empty, |d| {
                d.on_scroll(cx.listener(Self::on_wheel))
                    // Behind everything: closes the panel.
                    .child(div().id("stage").absolute().size_full().on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| this.close_panel(window, cx)),
                    ))
            })
            .child(self.canvas(t, canvas, dots, cx))
            .map(|d| match empty {
                true => d.when(!self.tour_hides_welcome(), |d| d.child(self.welcome(t, cx))),
                false => d.children(self.stage_note(t, cx)),
            })
    }

    /// The canvas with its slots, drawn over `at`. `dots`: device pixels per pixel.
    fn canvas(&self, t: &Theme, at: Rect, dots: f32, cx: &mut Context<Self>) -> Div {
        let layout = &self.layout;
        let circle = layout.shape == SlotShape::Circle;
        let scale = at.w / CANVAS.0;
        let theme = *t;
        // Hairline between slots that touch.
        let slot_edge = if t.is_dark { 0xFFFFFF14 } else { 0x0000001A };

        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display);
        let names: Vec<&str> = air.iter().map(|s| s.name.as_str()).collect();
        let placed = self.placement(&names);

        self.scales.set((scale * dots, dots));
        self.slot_color.set(t.slot);

        // Where the slots are now, moved while their broadcasters speak.
        let secs = self.lights.secs();
        let framed = self.frames.loaded.is_some();

        let mut posed: Vec<_> = air
            .iter()
            .zip(&placed.slots)
            .enumerate()
            .map(|(i, (s, p))| {
                let level = self.lights.level(&s.id).motion;
                let pose = Pose::new(self.motion, p.whole(), level, secs);
                let light = |layer| pose.apply(light_area(p, framed, layer));
                let light = [light(Layer::Around), light(Layer::Upon)];
                (i, *s, p.posed(&pose), pose, light)
            })
            .collect();
        // Those who grew go over their neighbours, and so do effects that
        // reach past the slot.
        let own_effects = self.effect_pictures().next().is_some();
        let over = |id: &str, pose: &Pose| match own_effects {
            true => (pose.growth(), self.lights.level(id).light),
            false => (pose.growth(), 0.0),
        };
        posed.sort_by(|a, b| {
            let (a, b) = (over(&a.1.id, &a.3), over(&b.1.id, &b.3));
            a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal)
        });
        // A layer of the light on slot `id`, `at` a place within the element.
        let light = |id: &str, layer: usize, at: Rect| {
            let level = self.lights.level(id).light;
            let image = self.lights.layers[layer].clone();
            let image = image.filter(|_| level > 0.0 && !self.left_out(id));
            image.map(|i| {
                div()
                    .absolute()
                    .left(px(at.x * scale))
                    .top(px(at.y * scale))
                    .w(px(at.w * scale))
                    .h(px(at.h * scale))
                    .opacity(level)
                    .child(img(i).size_full().object_fit(ObjectFit::Fill))
            })
        };
        // The user's effects on slot `id`, which covers `on`; `within` is
        // where the element is.
        let effects = |id: &str, on: Rect, within: Rect| {
            let level = self.lights.level(id).light;
            let on = picture_area(&on);
            let shown = level > 0.0 && !self.left_out(id);
            self.effect_pictures()
                .filter(move |_| shown)
                .map(move |p| {
                    div()
                        .absolute()
                        .left(px((on.x - within.x) * scale))
                        .top(px((on.y - within.y) * scale))
                        .w(px(on.w * scale))
                        .h(px(on.h * scale))
                        .opacity(picture_strength(level, secs))
                        .child(
                            img(p.steps.at(on.w * scale * dots))
                                .size_full()
                                .object_fit(ObjectFit::Fill),
                        )
                })
                .collect::<Vec<_>>()
        };

        // Under the slots: what is around them.
        let lights = posed
            .iter()
            .filter_map(|(_, s, _, _, at)| light(&s.id, 0, at[0]))
            .collect::<Vec<_>>();
        let slots = posed
            .iter()
            .map(|(i, s, p, ..)| {
                let i = *i;
                let r = cutout::shown(p, placed.split, 2.0 / scale);
                let r = on_grid(r, scale * dots);
                // No face in view: the output leaves the slot out or fills it.
                let faceless = self.faceless(&s.id);
                let left_out = self.left_out(&s.id);
                let picture = match faceless && layout.no_face == NoFace::Picture {
                    true => self.scenes.loaded.as_ref().map(|p| {
                        // Wide enough for the part that shows.
                        let own = p.output.width() as f32 / p.output.height() as f32;
                        p.steps.at((r.w).max(r.h * own) * scale * dots)
                    }),
                    false => None,
                };
                let blacked = faceless && !left_out && picture.is_none();
                // Under a frame everything is cut to its shape.
                let fills = self.cutouts.fills.as_ref();
                let picture = match (picture, fills) {
                    (Some(_), Some(f)) => f.picture.clone(),
                    (picture, _) => picture,
                };
                let video = self.previews.get(&s.id).map(|p| p.image.clone());
                let fill = fills.filter(|_| !left_out).and_then(|f| {
                    if blacked {
                        Some(f.black.clone())
                    } else {
                        (picture.is_none() && video.is_none()).then(|| f.empty.clone())
                    }
                });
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
                    .when(fills.is_none(), |d| {
                        d.bg(rgb(t.slot)).border_1().border_color(rgba(slot_edge))
                    })
                    .cursor_pointer()
                    .block_mouse_except_scroll()
                    .drag_over::<SlotDrag>(move |st, _, _, _| {
                        st.border_2().border_color(rgb(accent))
                    })
                    .on_drag(drag, move |d: &SlotDrag, pos, _, cx| {
                        ghost(d.name.clone(), pos, theme, cx)
                    })
                    .on_drop(cx.listener(move |this, d: &SlotDrag, _, cx| {
                        this.drop_source(&d.id, &drop_id, DropAction::Swap, cx)
                    }))
                    .when(blacked && fills.is_none(), |d| d.bg(rgb(0x000000)))
                    .when(picture.is_some(), |d| d.bg(transparent_black()))
                    .when(left_out, |d| {
                        d.bg(transparent_black())
                            .border_1()
                            .border_dashed()
                            .border_color(rgb(t.text_faint))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let (show, at) =
                            (Show::Person(pick_id.clone()), Spot::Slot(pick_id.clone()));
                        this.open_panel(show, at, window, cx)
                    }))
                    .children(
                        fill.map(|i| img(i).absolute().size_full().object_fit(ObjectFit::Fill)),
                    )
                    .map(|d| {
                        match picture.or(video).filter(|_| !blacked && !left_out) {
                            // Latest decoded frame (or the picture for when there
                            // is no face), cropped to fill the slot.
                            Some(image) => d.child(
                                img(image)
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
                        }
                    })
            })
            .collect::<Vec<_>>();

        // Over the slots, unclipped, as the output lays them: the frame (it may
        // reach into a circle's corners), then the name. The number stays on
        // top.
        let width = placed.slots.first().map_or(1.0, |p| p.frame.w);
        let frame = self.frames.loaded.as_ref();
        let frame = frame.map(|f| f.image(width * scale * dots));
        let accent = t.accent;
        let decor = posed.iter().map(|(i, s, p, pose, at)| {
            let i = *i;
            let r = on_grid(p.frame, scale * dots);
            // Its name, where the output has it.
            let name = self.names.get(&s.name).filter(|_| layout.names);
            let name = name.map(|n| {
                let at = pose.apply(n.place(placed.slots[i].name, placed.align));
                let x = at.x.min(CANVAS.0 - at.w).max(0.0) - r.x;
                let y = at.y.min(CANVAS.1 - at.h).max(0.0) - r.y;
                (n, Rect { x, y, ..at })
            });
            let upon = Rect {
                x: at[1].x - r.x,
                y: at[1].y - r.y,
                ..at[1]
            };
            let left_out = self.left_out(&s.id);
            let selected = self.selected() == Some(s.id.as_str());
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
                            .flat_map(|i| laid_over(i.clone(), placed.split, size, dots)),
                    )
                })
                .children(light(&s.id, 1, upon))
                .children(effects(&s.id, if framed { p.frame } else { p.video }, r))
                // Around the one pressed or pointed at, over its frame.
                .child({
                    let b = if frame.is_none() { p.video } else { r };
                    div()
                        .id(("ring", i))
                        .absolute()
                        .left(px((b.x - r.x) * scale))
                        .top(px((b.y - r.y) * scale))
                        .w(px(b.w * scale))
                        .h(px(b.h * scale))
                        .when(circle && frame.is_none(), |d| d.rounded_full())
                        .when(selected, |d| d.border_3().border_color(rgb(accent)))
                        .when(!selected, |d| {
                            d.hover(move |s| s.border_2().border_color(rgb(accent)))
                        })
                })
                .when_some(name.filter(|_| !left_out), |d, (n, at)| {
                    let body = n.body();
                    let body = Rect {
                        x: at.x + body.x * at.w,
                        y: at.y + body.y * at.h,
                        w: body.w * at.w,
                        h: body.h * at.h,
                    };
                    // On whole device pixels, so that it stays sharp.
                    let whole = |from: f32, v: f32| {
                        ((from + v) * scale * dots).round() / dots - from * scale
                    };
                    d.child(
                        img(n.image.clone())
                            .absolute()
                            .left(px(whole(r.x, at.x)))
                            .top(px(whole(r.y, at.y)))
                            .w(px(at.w * scale))
                            .h(px(at.h * scale))
                            .object_fit(ObjectFit::Fill),
                    )
                    .child(self.name_button(t, i, s, body, scale, cx))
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

        div()
            .absolute()
            .left(px(at.x))
            .top(px(at.y))
            .w(px(at.w))
            .h(px(at.h))
            .overflow_hidden()
            .bg(rgb(t.canvas))
            .when(air.is_empty() && !self.sources.is_empty(), |d| {
                d.flex()
                    .items_center()
                    .justify_center()
                    .flex_col()
                    .gap_2()
                    .child(icon(Icon::Users, px(32.0), t.text_faint))
                    .child(
                        div()
                            .text_size(size::heading())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(t.text_sub))
                            .child("방송 중인 사람 없음"),
                    )
            })
            .children(lights)
            .children(
                slots
                    .into_iter()
                    .zip(decor)
                    .flat_map(|(slot, decor)| [slot.into_any_element(), decor.into_any_element()]),
            )
    }

    /// Over a name: pressed, it opens what all names look like.
    fn name_button(
        &self,
        t: &Theme,
        i: usize,
        s: &order::Source,
        r: Rect,
        scale: f32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = s.id.clone();
        let accent = t.accent;
        div()
            .id(("slot-name", i))
            .absolute()
            .left(px(r.x * scale - 3.0))
            .top(px(r.y * scale - 1.0))
            .w(px(r.w * scale + 6.0))
            .h(px(r.h * scale + 2.0))
            .rounded(px(4.0))
            .cursor_pointer()
            .hover(move |s| {
                s.border_2()
                    .border_color(rgb(accent))
                    .bg(rgba((accent << 8) | 0x33))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                // Not the slot under it too.
                cx.stop_propagation();
                let (show, at) = (Show::Tool(Tool::Name), Spot::Slot(id.clone()));
                this.open_panel(show, at, window, cx)
            }))
    }

    /// Over the canvas while stopped: what to press to go on.
    fn stage_note(&self, t: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        (!self.receive).then(|| {
            div()
                .absolute()
                .top(px(32.0))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    card(t)
                        .flex()
                        .items_center()
                        .gap_3()
                        .pl(px(18.0))
                        .pr(px(10.0))
                        .py(px(10.0))
                        .occlude()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("멈춤"))
                        .child(
                            primary_button(t, "start-here", Icon::Play, "시작")
                                .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                        ),
                )
        })
    }

    /// In place of the slots while there are no broadcasters.
    fn welcome(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let input = self.input.clone();
        let step = |n: &'static str, title: &'static str, now: bool| {
            let (bg, fg) = match now {
                true => (t.accent, t.on_accent),
                false => (t.fill, t.text_muted),
            };
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .size(px(24.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(rgb(bg))
                        .text_color(rgb(fg))
                        .text_size(size::caption())
                        .font_weight(FontWeight::BOLD)
                        .child(n),
                )
                .child(
                    div()
                        .text_size(size::caption())
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
        };
        div()
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                card(t)
                    .relative()
                    .child(self.mark(Spot::Welcome))
                    .w(px(560.0))
                    .p(px(28.0))
                    .flex()
                    .flex_col()
                    .gap_5()
                    .child(
                        div()
                            .text_size(px(22.0))
                            .font_weight(FontWeight::BOLD)
                            .child("누구의 방송을 띄울까요?"),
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
                                    .gap_2()
                                    .child(div().flex_1().min_w_0().child(self.input.clone()))
                                    .child(
                                        primary_button(t, "welcome-add", Icon::Plus, "추가")
                                            .h(px(40.0))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let text = input.read(cx).text();
                                                this.add_from_input(text, cx);
                                            })),
                                    ),
                            )
                            .when_some(self.input_error.clone(), |d, e| {
                                d.child(
                                    div()
                                        .text_size(size::caption())
                                        .text_color(rgb(t.error))
                                        .child(sentences(e)),
                                )
                            }),
                    )
                    .child(divider(t))
                    .child(
                        div()
                            .flex()
                            .gap_4()
                            .child(step("1", "방송인 추가", true))
                            .child(step("2", "화면 꾸미기", false))
                            .child(step("3", "방송에 띄우기", false)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_canvas_fills_the_stage() {
        let r = fitted((1440.0, 810.0));
        assert_eq!((r.x, r.y, r.w, r.h), (0.0, 0.0, 1440.0, 810.0));
        // Otherwise one way, and nothing is cut off.
        let r = fitted((1920.0, 900.0));
        assert_eq!((r.y, r.h), (0.0, 900.0));
        assert_eq!((r.x, r.w), (160.0, 1600.0));
    }

    #[test]
    fn the_wheel_steps_by_notches() {
        assert_eq!(wheel_steps(1.0), (1.0, 0.0));
        assert_eq!(wheel_steps(-2.0), (-2.0, 0.0));
        // One line a notch instead of three.
        assert_eq!(wheel_steps(-1.0 / 3.0), (-1.0, 0.0));
        // A touchpad's small turns add up.
        assert_eq!(wheel_steps(0.1), (0.0, 0.1));
    }
}
