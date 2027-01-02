//! Names as the preview shows them: pictures drawn by the output's own code.

use crate::gallery::render_image;
use crewcam_layout::Rect;
use crewcam_output::{LabelStyle, Painter, place};
use gpui::RenderImage;
use std::{collections::HashMap, sync::Arc};

/// One name, in canvas pixels.
pub struct Name {
    pub image: Arc<RenderImage>,
    size: (f32, f32),
    /// Around the text.
    pad: f32,
    look: Look,
}

impl Name {
    /// Where the picture goes for a name aligned in `area`.
    pub fn place(&self, area: Rect, align: (u8, u8)) -> Rect {
        let (w, h) = self.size;
        let [x, y] = place(area, align, (w, h, self.pad));
        Rect { x, y, w, h }
    }

    /// The text within the picture, as shares of it.
    pub fn body(&self) -> Rect {
        let (x, y) = (self.pad / self.size.0, self.pad / self.size.1);
        Rect {
            x,
            y,
            w: 1.0 - 2.0 * x,
            h: 1.0 - 2.0 * y,
        }
    }
}

/// What a picture was drawn for: the style in canvas pixels, the room there
/// is, and device pixels per canvas pixel.
#[derive(Clone, PartialEq)]
struct Look {
    style: LabelStyle,
    room: f32,
    scale: f32,
}

#[derive(Default)]
pub struct Names {
    drawn: HashMap<String, Name>,
}

impl Names {
    pub fn get(&self, name: &str) -> Option<&Name> {
        self.drawn.get(name)
    }

    /// Draws those of `names` that look different by now. `None` if none do,
    /// else the images replaced.
    pub fn paint(
        &mut self,
        painter: &mut Painter,
        names: &[&str],
        style: &LabelStyle,
        room: f32,
        scale: f32,
    ) -> Option<Vec<Arc<RenderImage>>> {
        let look = Look {
            style: style.clone(),
            room,
            scale,
        };
        let mut old = Vec::new();
        let mut fresh = false;
        self.drawn.retain(|name, n| {
            let kept = names.contains(&name.as_str());
            if !kept {
                old.push(n.image.clone());
            }
            kept
        });
        for &name in names {
            if name.trim().is_empty() || self.get(name).is_some_and(|n| n.look == look) {
                continue;
            }
            let Some(drawn) = draw(painter, name, &look) else {
                continue;
            };
            fresh = true;
            let was = self.drawn.insert(name.to_string(), drawn);
            old.extend(was.map(|n| n.image));
        }
        (fresh || !old.is_empty()).then_some(old)
    }
}

fn draw(painter: &mut Painter, name: &str, look: &Look) -> Option<Name> {
    let scale = look.scale.max(0.01);
    let style = LabelStyle {
        size: look.style.size * scale,
        ..look.style.clone()
    };
    let l = painter.label(name, &style, look.room * scale)?;
    let size = (
        l.pixels.width as f32 / scale,
        l.pixels.height as f32 / scale,
    );
    Some(Name {
        image: render_image(l.pixels.width, l.pixels.height, l.pixels.bgra)?,
        size,
        pad: l.pad / scale,
        look: look.clone(),
    })
}
