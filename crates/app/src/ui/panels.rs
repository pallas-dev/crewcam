//! What the small panels hold: layout, names, frames and faces.

use super::*;
use crate::editor::{Show, Spot, Tool};
use crate::gallery::{Own, Pick, Shelf};
use crate::prompts::Ai;
use crewcam_art::{FramePreset, Scene};
use gpui::{Anchor, Edges, anchored, point};
use std::path::PathBuf;

const PANEL_W: f32 = 320.0;
/// Between a panel and what it opened from.
const PANEL_GAP: f32 = 10.0;

impl Editor {
    /// Goes in a button or chip, for panels to find it.
    pub(super) fn mark(&self, spot: Spot) -> impl IntoElement + use<> {
        let spots = self.spots.clone();
        canvas(
            move |b, window, _| {
                let before = spots.borrow_mut().insert(spot, b);
                // What points at it was placed by where this was before.
                if before != Some(b) {
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    /// The open panel, next to what was pressed.
    pub(super) fn panel(
        &self,
        t: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let panel = self.panel.as_ref()?;
        let (title, body): (SharedString, Div) = match &panel.show {
            Show::Person(id) => {
                let s = self.sources.iter().find(|s| s.id == *id)?;
                (s.name.clone().into(), self.person_panel(t, id, cx))
            }
            Show::Tool(tool) => match tool {
                Tool::Layout => ("배치".into(), self.layout_panel(t, cx)),
                Tool::Name => ("이름".into(), self.name_panel(t, cx)),
                Tool::Frame => ("프레임".into(), self.frame_section(t, cx)),
                Tool::Discord => ("디스코드 연동".into(), self.discord_panel(t, cx)),
                Tool::Face => ("얼굴".into(), self.face_panel(t, cx)),
                Tool::Order => ("순서".into(), self.order_panel(t, cx)),
                Tool::More => ("설정".into(), self.more_panel(t, cx)),
            },
        };

        let viewport = window.viewport_size();
        let (stage_top, stage_bottom) = (
            px(TOP_BAR_H),
            px(TOP_BAR_H + super::stage::stage_size(window).1),
        );
        let spots = self.spots.borrow();
        // A slot that went off the air leaves its panel at the chip.
        let (target, slot) = match &panel.at {
            Spot::Slot(id) => match self.slot_bounds(id, window) {
                Some(b) => (b, true),
                None => (*spots.get(&Spot::Chip(id.clone()))?, false),
            },
            at => (*spots.get(at)?, false),
        };
        let gap = px(PANEL_GAP);
        let wide = px(PANEL_W) + gap * 2.0;
        // Room for most panels above or below a slot, where they leave the
        // slots beside it in sight.
        let tall = px(match &panel.show {
            Show::Person(_) => 400.0,
            Show::Tool(_) => 540.0,
        });
        let (right, left) = (
            viewport.width - target.right() >= wide,
            target.left() >= wide,
        );
        let (own, corner, offset) = if !slot {
            match target.center().y < stage_top {
                true => (
                    Anchor::TopLeft,
                    Anchor::BottomLeft,
                    point(px(0.0), gap * 2.0),
                ),
                false => (
                    Anchor::BottomLeft,
                    Anchor::TopLeft,
                    point(px(0.0), -gap * 2.0),
                ),
            }
        } else if target.top() - stage_top >= tall {
            (Anchor::BottomLeft, Anchor::TopLeft, point(px(0.0), -gap))
        } else if stage_bottom - target.bottom() >= tall {
            (Anchor::TopLeft, Anchor::BottomLeft, point(px(0.0), gap))
        } else if right || !left {
            (Anchor::TopLeft, Anchor::TopRight, point(gap, px(0.0)))
        } else {
            (Anchor::TopRight, Anchor::TopLeft, point(-gap, px(0.0)))
        };
        let most = viewport.height - px(TOP_BAR_H + CAST_H + PANEL_GAP * 2.0);

        let head = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .pl(px(20.0))
            .pr(px(12.0))
            .pt(px(14.0))
            .child(heading(title).flex_1().min_w_0().truncate())
            .child(
                icon_button(t, "panel-close", Icon::Close, "닫기 (Esc)")
                    .bg(rgb(t.surface))
                    .on_click(cx.listener(|this, _, window, cx| this.close_panel(window, cx))),
            );
        // Stays in sight below what scrolls.
        let what = match &panel.show {
            Show::Tool(Tool::Frame) => Some(Ai::Frame),
            Show::Tool(Tool::Face) => Some(Ai::Scene),
            Show::Tool(Tool::Discord) if self.is_linked() => Some(Ai::Effect),
            _ => None,
        };
        let foot = what.map(|what| {
            div()
                .flex_none()
                .px(px(20.0))
                .py(px(14.0))
                .border_t_1()
                .border_color(rgb(t.border))
                .child(
                    weak_button(t, "open-ai", Icon::Pencil, "AI 프롬프트 생성").on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.open_ai_prompt(what, window, cx)
                        }),
                    ),
                )
        });
        let card = div()
            .w(px(PANEL_W))
            .max_h(most)
            .flex()
            .flex_col()
            .rounded(px(16.0))
            .bg(rgb(t.surface))
            .border_1()
            .border_color(rgb(t.border))
            .shadow_xl()
            .occlude()
            .child(head)
            .child(
                div()
                    .id("panel-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(20.0))
                    .pt(px(10.0))
                    .pb(px(20.0))
                    .child(body),
            )
            .children(foot);
        Some(
            anchored()
                .attach(target, corner)
                .anchor(own)
                .offset(offset)
                .snap_to_window_with_margin(Edges {
                    top: px(TOP_BAR_H) + gap,
                    bottom: gap,
                    left: gap,
                    right: gap,
                })
                .child(card),
        )
    }

    /// 「배치」: where the slots go and how big they are.
    fn layout_panel(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let layout = &self.layout;
        let circle = layout.shape == SlotShape::Circle;
        let aspects = [
            Aspect::SQUARE,
            Aspect::FOUR_THREE,
            Aspect::SIXTEEN_NINE,
            Aspect::THREE_FOUR,
        ];
        let board = nine(LayoutKind::BOARD, |i, kind| {
            let stacked = layout.moved_to(kind).is_stacked();
            kind_tile(t, i, kind, stacked, layout.kind == kind)
                .on_click(cx.listener(move |this, _, _, cx| this.set_kind(kind, cx)))
        });
        let ways = segmented(t).children([(false, "가로"), (true, "세로")].map(|(down, label)| {
            segment(t, label, None, label, layout.is_stacked() == down)
                .flex_1()
                .on_click(cx.listener(move |this, _, _, cx| this.set_stacked(down, cx)))
        }));
        let shapes = segmented(t).children(
            [(SlotShape::Rect, "사각형"), (SlotShape::Circle, "원형")].map(|(shape, label)| {
                segment(t, label, None, label, layout.shape == shape)
                    .flex_1()
                    .on_click(cx.listener(move |this, _, _, cx| this.set_shape(shape, cx)))
            }),
        );
        let ratios = segmented(t).children(aspects.into_iter().enumerate().map(|(i, aspect)| {
            // A circle is always 1:1; the other ratios wait for rectangles.
            let locked = circle && aspect != Aspect::SQUARE;
            let on = match circle {
                true => aspect == Aspect::SQUARE,
                false => layout.aspect == aspect,
            };
            let label = format!("{}:{}", aspect.w, aspect.h);
            segment(t, ("aspect", i), None, label, on)
                .flex_1()
                .px_0()
                .map(|d| match (locked, circle) {
                    (true, _) => d.opacity(0.35).cursor_default(),
                    (false, true) => d,
                    (false, false) => {
                        d.on_click(cx.listener(move |this, _, _, cx| this.set_aspect(aspect, cx)))
                    }
                })
        }));
        let auto = [
            ("most-x-auto", layout.max_x.is_none()),
            ("most-y-auto", layout.max_y.is_none()),
        ];
        let auto = auto.into_iter().enumerate().map(|(axis, (key, on))| {
            chip(t, key, "자동", on)
                .tooltip(tip("인원에 맞춰 알아서"))
                .on_click(cx.listener(move |this, _, _, cx| this.set_auto_most(axis, !on, cx)))
        });
        let auto: Vec<_> = auto.collect();
        let most = self.pair(
            t,
            ["가로", "세로"],
            &self.most_inputs,
            1.0,
            [
                ("most-x", Self::nudge_most_x),
                ("most-y", Self::nudge_most_y),
            ],
            auto,
            cx,
        );
        let size = div()
            .flex()
            .items_center()
            .gap_1p5()
            .child(
                chip(t, "size-auto", "자동", layout.auto_size).on_click(cx.listener(
                    |this, _, _, cx| {
                        let on = !this.layout.auto_size;
                        this.set_auto_size(on, cx)
                    },
                )),
            )
            .child(self.stepper(
                t,
                "size",
                self.size_input.clone(),
                10.0,
                Self::nudge_size,
                cx,
            ));
        let auto = [
            ("gap-x-auto", layout.auto_gap_x),
            ("gap-y-auto", layout.auto_gap_y),
        ];
        let auto = auto.into_iter().enumerate().map(|(axis, (key, on))| {
            chip(t, key, "자동", on)
                .tooltip(tip("화면 안에서 가장 넓게"))
                .on_click(cx.listener(move |this, _, _, cx| this.set_auto_gap(axis, !on, cx)))
        });
        let auto: Vec<_> = auto.collect();
        let gaps = self.pair(
            t,
            ["X", "Y"],
            &self.gap_inputs,
            4.0,
            [("gap-x", Self::nudge_gap_x), ("gap-y", Self::nudge_gap_y)],
            auto,
            cx,
        );
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(div().flex().flex_col().gap_2().child(board).child(ways))
            .child(shapes)
            .child(ratios)
            .child(section(t, "크기").child(size))
            .child(section(t, "최대 인원").children(most))
            .child(section(t, "간격").children(gaps))
    }

    /// 「이름」: names on or off, and how they look.
    fn name_panel(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let on = self.layout.names;
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(on_off(t, "names", on, |on| {
                cx.listener(move |this, _, _, cx| this.set_names(on, cx))
            }))
            .when(on, |d| d.child(self.name_section(t, cx)))
    }

    /// 「설정」: the theme, and what crewcam is.
    fn more_panel(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let modes = [
            (ThemeMode::System, Icon::Monitor, "자동"),
            (ThemeMode::Light, Icon::Sun, "밝게"),
            (ThemeMode::Dark, Icon::Moon, "어둡게"),
        ];
        let modes = modes
            .into_iter()
            .enumerate()
            .map(|(i, (mode, glyph, label))| {
                segment(t, ("theme", i), Some(glyph), label, self.theme_mode == mode)
                    .flex_1()
                    .px_0()
                    .on_click(cx.listener(move |this, _, _, cx| this.set_theme_mode(mode, cx)))
            });
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(section(t, "화면 테마").child(segmented(t).children(modes)))
            .child(
                plain_button(
                    t,
                    "about",
                    format!("crewcam {} · 라이선스", crate::update::CURRENT),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_panel(window, cx);
                    this.show_about(true, cx)
                })),
            )
    }

    /// Where names go: the nine spots, over the video or outside it.
    fn name_spots(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let now = self.layout.name_pos;
        let outside = self.layout.name_strip().is_some();
        let down = self.layout.name_vertical;
        let board = nine(NamePos::ALL, |i, pos| {
            let tile = name_tile(t, i, pos, (outside, down), pos == now);
            match outside && pos == NamePos::Center {
                true => tile.opacity(0.35).cursor_default(),
                false => tile.on_click(
                    cx.listener(move |this, _, _, cx| this.set_name_spot(pos, outside, cx)),
                ),
            }
        });
        let places = [(false, "안쪽"), (true, "바깥쪽")].map(|(out, label)| {
            segment(t, label, None, label, outside == out)
                .flex_1()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_name_spot(this.layout.name_pos, out, cx)
                }))
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(board)
            .child(segmented(t).children(places))
    }

    /// Where names go and how they look; shown while names are on.
    pub(super) fn name_section(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let layout = &self.layout;
        // 「가」, filled or hollow, over the colour it stands for.
        let letter = |bar: u32, hollow: Option<u32>| {
            let around = hollow.map(|_| {
                [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)]
                    .map(|(x, y)| div().absolute().left(px(x)).top(px(y)).child("가"))
            });
            let glyph = div()
                .relative()
                .line_height(px(16.0))
                .font_weight(FontWeight::BOLD)
                .children(around.into_iter().flatten())
                .child(
                    div()
                        .relative()
                        .when_some(hollow, |d, c| d.text_color(rgb(c)))
                        .child("가"),
                );
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(2.0))
                .child(glyph)
                .child(
                    div()
                        .w(px(18.0))
                        .h(px(4.0))
                        .rounded(px(1.0))
                        .border_1()
                        .border_color(rgba(0x80808066))
                        .bg(rgb(bar)),
                )
        };
        let paint = |id: &'static str, paint: Paint, label: &'static str| {
            let on = self.style_open == Some(paint);
            let back = if on { t.accent_weak } else { t.fill };
            let hollow = (paint == Paint::Outline).then_some(back);
            style_button(t, id, on)
                .tooltip(tip(label))
                .child(match paint {
                    Paint::Outline if layout.name_outline.is_none() => {
                        letter(t.text_faint, hollow).opacity(0.5)
                    }
                    _ => letter(self.color_of(paint), hollow),
                })
                .child(icon(Icon::ChevronDown, px(12.0), t.text_muted))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_style(paint, cx)))
        };
        let bold = layout.name_weight == NameWeight::Bold;
        let styles = div()
            .flex()
            .gap_1p5()
            .child(paint("name-color", Paint::Name, "글자 색"))
            .child(paint("name-outline", Paint::Outline, "글자 테두리 색"))
            .child(
                style_button(t, "name-bold", bold)
                    .font_weight(if bold {
                        FontWeight::BLACK
                    } else {
                        FontWeight::NORMAL
                    })
                    .child("가")
                    .child("굵게")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_bold(cx))),
            );

        let ways =
            segmented(t).children([(false, "가로형"), (true, "세로형")].map(|(down, label)| {
                segment(t, label, None, label, layout.name_vertical == down)
                    .flex_1()
                    .on_click(cx.listener(move |this, _, _, cx| this.set_name_vertical(down, cx)))
            }));
        let auto_px = self.layout.auto_name_px;
        let gaps = self.pair(
            t,
            ["X", "Y"],
            &self.name_gap_inputs,
            2.0,
            [
                ("name-x", Self::nudge_name_x),
                ("name-y", Self::nudge_name_y),
            ],
            Vec::new(),
            cx,
        );

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(self.name_spots(t, cx))
                    .child(ways),
            )
            .child(
                section(t, "폰트").child(self.font_picker(t, cx)).child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            chip(t, "name-px-auto", "자동", auto_px)
                                .tooltip(tip("안 잘리는 가장 큰 글자"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_auto_name_px(!auto_px, cx)
                                })),
                        )
                        .child(self.stepper(
                            t,
                            "name-px",
                            self.name_px_input.clone(),
                            2.0,
                            Self::nudge_name_px,
                            cx,
                        )),
                ),
            )
            .child(
                section(t, "스타일").child(styles).children(
                    self.style_open
                        .map(|paint| self.colors(t, paint, &NAME_COLORS, cx)),
                ),
            )
            .child(section(t, "간격").children(gaps))
    }

    /// `choices` for `paint`, and a 「+」 to pick any other colour.
    pub(super) fn colors(
        &self,
        t: &Theme,
        paint: Paint,
        choices: &[(u32, &'static str)],
        cx: &mut Context<Self>,
    ) -> Div {
        let none = paint == Paint::Outline && self.layout.name_outline.is_none();
        let color = (!none).then(|| self.color_of(paint));
        let custom = color.filter(|c| !choices.iter().any(|(k, _)| k == c));
        let picking = self.picking == Some(paint);
        let swatch = |id: usize, on: bool| {
            div()
                .id(("color", id))
                .size(px(26.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .map(|d| match on {
                    true => d.border_2().border_color(rgb(t.accent)),
                    false => d.border_1().border_color(rgb(t.border)),
                })
        };
        let first = (paint == Paint::Outline).then(|| {
            swatch(100, none)
                .bg(rgb(t.fill))
                .text_size(size::tiny())
                .text_color(rgb(t.text_sub))
                .child("없음")
                .w(px(40.0))
                .on_click(cx.listener(|this, _, _, cx| this.clear_outline(cx)))
        });
        // The last one is whatever was picked by hand, or a plus.
        let own = swatch(101, custom.is_some() || picking)
            .bg(rgb(custom.unwrap_or(t.fill)))
            .child(icon(
                Icon::Plus,
                px(14.0),
                match custom {
                    Some(c) if crewcam_output::luma(c) > 0.45 => 0x191F28,
                    Some(_) => 0xFFFFFF,
                    None => t.text_sub,
                },
            ))
            .tooltip(tip("직접 고르기"))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_picker(paint, cx)));
        let swatches = div()
            .flex()
            .justify_between()
            .children(first)
            .children(choices.iter().enumerate().map(|(i, &(c, label))| {
                swatch(i, color == Some(c))
                    .bg(rgb(c))
                    .tooltip(tip(label))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_color(paint, c, cx)))
            }))
            .child(own);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(swatches)
            .when(picking, |d| d.child(self.color_picker(t, paint, cx)))
    }

    /// Saturation and value in a square, hue in a bar, and the colour as hex.
    fn color_picker(&self, t: &Theme, paint: Paint, cx: &mut Context<Self>) -> Div {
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
                            .bg(rgb(self.color_of(paint))),
                    )
                    .child(div().w(px(96.0)).child(self.hex_input.clone())),
            )
    }

    /// The font in use; pressed, a search and the list of installed ones.
    pub(super) fn font_picker(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        /// Rows shown at once; more scroll.
        const SHOWN: usize = 5;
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
        let field = select_field(t, "font-field")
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
                        select_row(t, ("font", i), on)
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
        .h(px(SELECT_ROW * count.clamp(1, SHOWN) as f32));
        div().flex().flex_col().gap_1p5().child(field).child(
            select_list(t)
                .gap_1p5()
                .child(self.font_input.clone())
                .map(|d| {
                    if count == 0 {
                        d.child(div().p_2().child(hint(t, "맞는 폰트 없음")))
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
    pub(super) fn frame_warning(&self) -> Option<&'static str> {
        if self.frames.preset().is_none_or(|p| p.is_drawn()) {
            self.frames.own_path()?;
        }
        let display = order::sorted(&self.sources, self.sort);
        let air = order::on_air(&display);
        let names: Vec<&str> = air.iter().map(|s| s.name.as_str()).collect();
        let placed = self.placement(&names);
        let slot = placed.slots.first()?;
        if placed.stretch > 1.35 {
            Some("슬롯과 비율이 달라 프레임이 늘어나 보임")
        } else if slot.video.w < crate::frame::SMALL {
            Some("슬롯이 작아 장식이 뭉개질 수 있음 (200px 이상 권장)")
        } else {
            None
        }
    }

    /// The pictures of `shelf` to choose from, and a 「+」 to bring another.
    fn tiles<P: Copy + PartialEq + 'static, L>(
        &self,
        t: &Theme,
        shelf: &Shelf<P, L>,
        Tiles {
            key,
            first,
            presets,
            active,
            back,
            pick,
            remove,
            add,
        }: Tiles<P>,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut all = first;
        let presets = presets.into_iter().zip(&shelf.thumbs);
        for (i, ((preset, label), thumb)) in presets.enumerate() {
            let on = active && shelf.preset() == Some(preset);
            all.push(
                tile(t, (key, i), on)
                    .tooltip(tip(label))
                    .child(tile_image(thumb, back))
                    .on_click(
                        cx.listener(move |this, _, _, cx| pick(this, Pick::Preset(preset), cx)),
                    ),
            );
        }
        for (i, own) in shelf.own.iter().enumerate() {
            let on = active && shelf.own_path() == Some(&own.path);
            all.push(self.own_tile(
                t,
                (key, 100 + i),
                own,
                (on, back),
                (
                    move |this: &mut Self, path: &PathBuf, cx: &mut Context<Self>| {
                        pick(this, Pick::Own(path.clone()), cx)
                    },
                    remove,
                ),
                cx,
            ));
        }
        all.push(
            add_tile(t, (key, 10_000usize))
                .on_click(cx.listener(move |this, _, _, cx| add(this, cx))),
        );
        in_fours(all)
    }

    /// A picture the user brought, with a little x to delete it.
    pub(super) fn own_tile(
        &self,
        t: &Theme,
        (key, i): (&'static str, usize),
        own: &Own,
        (on, back): (bool, u32),
        (pick, remove): (
            impl Fn(&mut Self, &PathBuf, &mut Context<Self>) + 'static,
            impl Fn(&mut Self, &PathBuf, &mut Context<Self>) + 'static,
        ),
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (path, gone) = (own.path.clone(), own.path.clone());
        let name = own.path.file_name().unwrap_or_default();
        let group = SharedString::from(format!("{key}-own-{i}"));
        tile(t, (key, i), on)
            .group(group.clone())
            .tooltip(tip(name.to_string_lossy().into_owned()))
            .child(tile_image(&own.thumb, back))
            .on_click(cx.listener(move |this, _, _, cx| pick(this, &path, cx)))
            .child(
                div()
                    .id((key, 1000 + i))
                    .absolute()
                    .top(px(3.0))
                    .right(px(3.0))
                    .size(px(20.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(rgba(0x000000B3))
                    .when(!on, |d| d.invisible().group_hover(group, |s| s.visible()))
                    .tooltip(tip("목록에서 지우기"))
                    .child(icon(Icon::Close, px(12.0), 0xFFFFFF))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        // Not the tile under it too.
                        cx.stop_propagation();
                        remove(this, &gone, cx)
                    })),
            )
    }

    /// 「프레임」: what is laid over every slot.
    fn frame_section(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let none = tile(t, "frame-none", self.frames.pick.is_none())
            .text_size(size::caption())
            .text_color(rgb(t.text_sub))
            .child("없음")
            .on_click(cx.listener(|this, _, _, cx| this.pick_frame(None, cx)));
        let tiles = self.tiles(
            t,
            &self.frames,
            Tiles {
                key: "frame",
                first: vec![none],
                presets: FramePreset::ALL.map(|p| (p, p.label())).to_vec(),
                active: true,
                back: t.silhouette,
                pick: |this, pick, cx| this.pick_frame(Some(pick), cx),
                remove: Self::remove_frame,
                add: Self::add_frame,
            },
            cx,
        );
        let own = self.frames.loaded.as_ref();
        let own = own.filter(|_| self.frames.pick.is_some());
        div().flex().flex_col().gap_4().child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(tiles)
                .children(problem(t, &self.frames.error))
                .map(|d| match own {
                    Some(f) if !f.clear => {
                        d.child(warning(t, "가운데가 막혀 얼굴이 가려질 수 있음"))
                    }
                    Some(_) => d.children(self.frame_warning().map(|w| warning(t, w))),
                    None => d,
                }),
        )
    }

    /// − [number] + for a value typed into `input`, as wide as there is room.
    pub(super) fn stepper(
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
            .flex_1()
            .items_center()
            .gap_1p5()
            .child(
                icon_button(t, (key, 0usize), Icon::Minus, "작게")
                    .on_click(cx.listener(move |this, _, _, cx| nudge(this, -step, cx))),
            )
            .child(div().flex_1().min_w_0().child(input))
            .child(
                icon_button(t, (key, 1usize), Icon::Plus, "크게")
                    .on_click(cx.listener(move |this, _, _, cx| nudge(this, step, cx))),
            )
    }

    /// A field for each way, across and down, with a button before each if
    /// there are any in `auto`.
    #[allow(clippy::too_many_arguments)]
    fn pair(
        &self,
        t: &Theme,
        labels: [&'static str; 2],
        inputs: &[Entity<TextInput>; 2],
        step: f32,
        fields: [(&'static str, Nudge); 2],
        auto: Vec<Stateful<Div>>,
        cx: &mut Context<Self>,
    ) -> Vec<Div> {
        // Those with buttons line up with each other.
        let wide = px(if auto.is_empty() { 20.0 } else { 32.0 });
        let rows = labels.into_iter().zip(fields).zip(inputs);
        let mut auto = auto.into_iter();
        rows.map(|((label, (key, nudge)), input)| {
            div()
                .flex()
                .items_center()
                .child(caption(t, label).w(wide).flex_none())
                .children(auto.next().map(|b| b.mr_1p5()))
                .child(self.stepper(t, key, input.clone(), step, nudge, cx))
        })
        .collect()
    }

    /// 「얼굴」: how faces are framed and followed, and what is there without one.
    fn face_panel(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let now = self.layout.no_face;
        let hide = tile(t, "no-face-hide", now == NoFace::Hide)
            .text_size(size::caption())
            .text_color(rgb(t.text_sub))
            .child("숨기기")
            .on_click(cx.listener(|this, _, _, cx| this.pick_no_face(NoFace::Hide, None, cx)));
        let black = tile(t, "no-face-black", now == NoFace::Black)
            .bg(rgb(0x000000))
            .tooltip(tip("검은 화면"))
            .on_click(cx.listener(|this, _, _, cx| this.pick_no_face(NoFace::Black, None, cx)));
        let tiles = self.tiles(
            t,
            &self.scenes,
            Tiles {
                key: "scene",
                first: vec![hide, black],
                presets: Scene::ALL.map(|s| (s, s.label())).to_vec(),
                active: now == NoFace::Picture,
                back: t.fill,
                pick: |this, pick, cx| this.pick_no_face(NoFace::Picture, Some(pick), cx),
                remove: Self::remove_picture,
                add: Self::add_picture,
            },
            cx,
        );
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(section(t, "얼굴 크기").child(self.stepper(
                t,
                "face-size",
                self.face_size_input.clone(),
                5.0,
                Self::nudge_face_size,
                cx,
            )))
            .child(section(t, "다른 얼굴 무시").child(on_off(
                t,
                "ignore-others",
                self.ignore_others,
                |on| cx.listener(move |this, _, _, cx| this.set_ignore_others(on, cx)),
            )))
            .child(
                section(t, "얼굴이 없을 때")
                    .child(tiles)
                    .children(problem(t, &self.scenes.error)),
            )
    }
}

/// What − and + of a field do.
type Nudge = fn(&mut Editor, f32, &mut Context<Editor>);

/// A 3×3 board of what `tile` makes of each.
fn nine<T: Copy>(all: [T; 9], mut tile: impl FnMut(usize, T) -> Stateful<Div>) -> Div {
    let mut rows = Vec::new();
    for (row, three) in all.chunks(3).enumerate() {
        let tiles: Vec<_> = (three.iter().enumerate())
            .map(|(col, &one)| tile(row * 3 + col, one))
            .collect();
        rows.push(div().flex().gap_1p5().children(tiles));
    }
    div().flex().flex_col().gap_1p5().children(rows)
}

/// What there is to choose from on a shelf, and what happens then.
struct Tiles<P> {
    key: &'static str,
    /// Before the presets.
    first: Vec<Stateful<Div>>,
    presets: Vec<(P, &'static str)>,
    /// Whether what is picked on the shelf is in use.
    active: bool,
    /// Colour behind the pictures, for see-through ones.
    back: u32,
    pick: fn(&mut Editor, Pick<P>, &mut Context<Editor>),
    remove: fn(&mut Editor, &std::path::PathBuf, &mut Context<Editor>),
    add: fn(&mut Editor, &mut Context<Editor>),
}

/// One of the buttons for the style of names.
fn style_button(t: &Theme, id: &'static str, on: bool) -> Stateful<Div> {
    let hover = t.fill_hover;
    div()
        .id(id)
        .flex_1()
        .h(px(36.0))
        .flex()
        .items_center()
        .justify_center()
        .gap_1p5()
        .rounded(px(8.0))
        .text_size(size::caption())
        .cursor_pointer()
        .map(|d| match on {
            true => d.bg(rgb(t.accent_weak)).text_color(rgb(t.accent_weak_text)),
            false => d
                .bg(rgb(t.fill))
                .text_color(rgb(t.text_sub))
                .hover(move |s| s.bg(rgb(hover))),
        })
}

/// One of the pictures to choose from.
pub(super) fn tile(t: &Theme, id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    let hover = t.text_faint;
    div()
        .id(id)
        .relative()
        .flex_1()
        .h(px(62.0))
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .rounded(px(10.0))
        .border_2()
        .bg(rgb(t.fill))
        .cursor_pointer()
        .map(|d| match on {
            true => d.border_color(rgb(t.accent)),
            false => d
                .border_color(transparent_black())
                .hover(move |s| s.border_color(rgb(hover))),
        })
}

/// 「+」: brings another picture.
pub(super) fn add_tile(t: &Theme, id: impl Into<ElementId>) -> Stateful<Div> {
    tile(t, id, false)
        .tooltip(tip("내 그림 불러오기"))
        .child(icon(Icon::Plus, px(22.0), t.text_sub))
}

/// What is wrong with what was chosen.
pub(super) fn warning(t: &Theme, text: &'static str) -> Div {
    div()
        .text_size(size::caption())
        .text_color(rgb(t.warn))
        .child(sentences(text))
}

pub(super) fn tile_image(image: &Arc<RenderImage>, back: u32) -> impl IntoElement + use<> {
    img(image.clone())
        .size(px(52.0))
        .rounded(px(6.0))
        .bg(rgb(back))
        .object_fit(ObjectFit::Contain)
}

/// Rows of four, the last one filled up.
pub(super) fn in_fours(all: Vec<Stateful<Div>>) -> Div {
    let mut rows = Vec::new();
    let mut all = all.into_iter().map(Stateful::into_any_element).peekable();
    while all.peek().is_some() {
        let mut row: Vec<_> = all.by_ref().take(4).collect();
        row.resize_with(4, || div().flex_1().border_2().into_any_element());
        rows.push(div().flex().gap_2().children(row));
    }
    div().flex().flex_col().gap_2().children(rows)
}

/// Why the last file could not be used.
pub(super) fn problem(t: &Theme, error: &Option<String>) -> Option<Div> {
    error.clone().map(|e| {
        div()
            .text_size(size::caption())
            .text_color(rgb(t.error))
            .child(sentences(e))
    })
}
