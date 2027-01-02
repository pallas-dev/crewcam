//! 「사용법」: a tour of the window. Everything but what a step is about is
//! darkened, and a bubble next to it says what it is for.

use super::*;

/// What a step points at.
#[derive(Clone, Copy, PartialEq, Eq)]
enum About {
    /// Adding broadcasters: the field for the first, later the button.
    Adding,
    Preview,
    /// The tools from the first to the last of these.
    Tools(Tool, Tool),
    Link,
    Start,
}

const STEPS: [(About, &str, &str); 6] = [
    (About::Adding, "방송인 추가", "방송국 주소나 아이디 입력"),
    (
        About::Preview,
        "미리보기",
        "클릭: 설정\n끌기: 자리 바꾸기\n휠: 크기",
    ),
    (
        About::Tools(Tool::Layout, Tool::Face),
        "꾸미기",
        "모두에게 한 번에 적용",
    ),
    (
        About::Tools(Tool::Discord, Tool::Discord),
        "디스코드 연동",
        "말하는 사람에게 움직임과 효과",
    ),
    (About::Link, "연동하기", "방송 프로그램에 띄우는 방법"),
    (About::Start, "시작 · 중지", "방송 프로그램으로 내보내기"),
];

/// How many steps there are.
pub const TOUR_STEPS: usize = STEPS.len();

const BUBBLE_W: f32 = 320.0;
/// Around what a step is about, and from there to the bubble.
const ROOM: f32 = 6.0;
const GAP: f32 = 12.0;
/// From the bubble to the window's edge, at least.
const EDGE: f32 = 12.0;
/// How far the dark reaches from what is left light: past any window.
const DARK: f32 = 8000.0;

/// Left edge of a bubble centred on `middle` in a window `width` wide.
fn bubble_left(middle: f32, width: f32) -> f32 {
    (middle - BUBBLE_W / 2.0)
        .min(width - BUBBLE_W - EDGE)
        .max(EDGE)
}

impl Editor {
    /// The step to show. Notices that need an answer go first.
    pub(super) fn tour_step(&self) -> Option<usize> {
        self.tour
            .filter(|_| !self.soop_missing && self.update.is_none())
    }

    /// Whether the card for the first broadcaster would be in the way.
    pub(super) fn tour_hides_welcome(&self) -> bool {
        self.tour_step()
            .is_some_and(|i| STEPS[i].0 == About::Preview)
    }

    /// Where what a step is about was last drawn.
    fn tour_target(&self, about: About, window: &Window) -> Option<Rect> {
        let spots = self.spots.borrow();
        let bounds = match about {
            About::Adding => *spots.get(match self.sources.is_empty() {
                true => &Spot::Welcome,
                false => &Spot::Add,
            })?,
            About::Tools(first, last) => spots
                .get(&Spot::Tool(first))?
                .union(spots.get(&Spot::Tool(last))?),
            About::Link => *spots.get(&Spot::Link)?,
            About::Start => *spots.get(&Spot::Start)?,
            About::Preview => {
                let (w, h) = super::stage::stage_size(window);
                return Some(Rect {
                    x: 0.0,
                    y: TOP_BAR_H,
                    w,
                    h,
                });
            }
        };
        let room = match about {
            About::Adding if self.sources.is_empty() => 0.0,
            _ => ROOM,
        };
        Some(Rect {
            x: f32::from(bounds.left()) - room,
            y: f32::from(bounds.top()) - room,
            w: f32::from(bounds.size.width) + room * 2.0,
            h: f32::from(bounds.size.height) + room * 2.0,
        })
    }

    pub(super) fn tour_overlay(
        &self,
        t: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let step = self.tour_step()?;
        let (about, title, text) = STEPS[step];
        let (width, height) = {
            let v = window.viewport_size();
            (f32::from(v.width), f32::from(v.height))
        };
        let overlay = div().absolute().inset_0().overflow_hidden().occlude();
        // Not drawn yet, for one frame.
        let Some(at) = self.tour_target(about, window) else {
            return Some(overlay);
        };

        let last = step + 1 == TOUR_STEPS;
        let radius = if about == About::Preview { 0.0 } else { 16.0 };
        let dots = (0..TOUR_STEPS).map(|i| {
            div()
                .h(px(6.0))
                .w(px(if i == step { 16.0 } else { 6.0 }))
                .rounded_full()
                .bg(rgb(if i == step { t.accent } else { t.fill_hover }))
        });
        let bubble = div()
            .absolute()
            .left(px(bubble_left(at.x + at.w / 2.0, width)))
            .w(px(BUBBLE_W))
            .p(px(20.0))
            .flex()
            .flex_col()
            .gap_3()
            .rounded(px(16.0))
            .bg(rgb(t.surface))
            .shadow_2xl()
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(heading(title).flex_1())
                    .child(
                        icon_button(t, "tour-close", Icon::Close, "닫기 (Esc)")
                            .bg(rgb(t.surface))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.close_tour(window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .text_color(rgb(t.text_sub))
                    .line_height(px(22.0))
                    .child(sentences(text)),
            )
            .child(
                div()
                    .pt_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().flex().items_center().gap_1().children(dots))
                    .when(step > 0, |d| {
                        d.child(plain_button(t, "tour-back", "이전").on_click(
                            cx.listener(|this, _, window, cx| this.turn_tour(-1, window, cx)),
                        ))
                    })
                    .child(
                        button_base("tour-next")
                            .bg(rgb(t.accent))
                            .text_color(rgb(t.on_accent))
                            .hover({
                                let hover = t.accent_hover;
                                move |s| s.bg(rgb(hover))
                            })
                            .child(if last { "완료" } else { "다음" })
                            .on_click(
                                cx.listener(|this, _, window, cx| this.turn_tour(1, window, cx)),
                            ),
                    ),
            );
        let bubble = match about {
            // On the preview itself, which has no room next to it.
            About::Preview => bubble.top(px(at.y + at.h / 2.0 - 80.0)),
            _ if at.y + at.h / 2.0 < height / 2.0 => bubble.top(px(at.y + at.h + GAP)),
            // The card for the first broadcaster is in the middle.
            _ => bubble.bottom(px(height - at.y + GAP)),
        };
        Some(
            overlay
                // One big border, so that the light part has round corners.
                .child(
                    div()
                        .absolute()
                        .left(px(at.x - DARK))
                        .top(px(at.y - DARK))
                        .w(px(at.w + DARK * 2.0))
                        .h(px(at.h + DARK * 2.0))
                        .border(px(DARK))
                        .rounded(px(DARK + radius))
                        .border_color(rgba(0x00000099)),
                )
                .child(bubble),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bubbles_stay_in_the_window() {
        assert_eq!(bubble_left(500.0, 1000.0), 340.0);
        assert_eq!(bubble_left(20.0, 1000.0), EDGE);
        assert_eq!(bubble_left(990.0, 1000.0), 1000.0 - BUBBLE_W - EDGE);
    }
}
