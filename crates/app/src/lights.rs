//! The lights and movements of those speaking, as the preview shows them.

use crate::gallery::render_image;
use crewcam_layout::{Level, LightStyle, Rect, Slot};
use crewcam_output::{Layer, Light, LightView, Painter, Pending, light_area};
use gpui::RenderImage;
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

const LAYERS: [Layer; 2] = [Layer::Around, Layer::Upon];
/// Side of a style's sample in the picker, in pixels, and how much of it is
/// the slot (the rest is for what is around it).
pub const SAMPLE: f32 = 52.0;
pub const SAMPLE_SLOT: f32 = 42.0;

/// What a light looks like around and on a slot.
pub type Layers = [Option<Arc<RenderImage>>; 2];

pub struct Lights {
    /// `None` until it is set up, or without a GPU.
    pub painter: Option<Painter>,
    levels: HashMap<String, Level>,
    started: Instant,
    ticked: Instant,
    /// The light now: the same for every slot, as they are all alike.
    pub layers: Layers,
    pending: [Option<Pending>; 2],
    /// A sample of each style, in this colour.
    pub samples: Vec<Layers>,
    sampled: Option<u32>,
}

impl Lights {
    pub fn new() -> Self {
        Self {
            painter: None,
            levels: HashMap::new(),
            started: Instant::now(),
            ticked: Instant::now(),
            layers: [None, None],
            pending: [None, None],
            samples: Vec::new(),
            sampled: None,
        }
    }

    pub fn secs(&self) -> f32 {
        self.started.elapsed().as_secs_f32()
    }

    pub fn level(&self, id: &str) -> Level {
        self.levels.get(id).copied().unwrap_or_default()
    }

    /// Someone's slot is lit or moved.
    pub fn is_on(&self) -> bool {
        !self.levels.is_empty()
    }

    /// Moves on to now, `speaking` or not each; true if that changed
    /// anything.
    pub fn tick<'a>(&mut self, people: impl Iterator<Item = (&'a str, bool)>) -> bool {
        let secs = self.ticked.elapsed().min(Duration::from_millis(100));
        self.ticked = Instant::now();
        let mut levels = HashMap::new();
        for (id, speaking) in people {
            let level = self.level(id).after(speaking, secs.as_secs_f32());
            if !level.is_off() {
                levels.insert(id.to_string(), level);
            }
        }
        let changed = levels != self.levels;
        self.levels = levels;
        changed
    }

    /// Takes what was drawn since and draws `view` next, without waiting for
    /// the GPU. Returns the images replaced.
    pub fn paint(&mut self, view: &LightView) -> Vec<Arc<RenderImage>> {
        let Some(painter) = &mut self.painter else {
            return Vec::new();
        };
        let mut old = Vec::new();
        for (i, layer) in LAYERS.into_iter().enumerate() {
            if let Some(pending) = self.pending[i].take() {
                match painter.read(pending, false) {
                    Ok(Some(p)) => {
                        let image = render_image(p.width, p.height, p.bgra);
                        old.extend(std::mem::replace(&mut self.layers[i], image));
                    }
                    Ok(None) => {}
                    Err(pending) => {
                        self.pending[i] = Some(pending);
                        continue;
                    }
                }
            }
            self.pending[i] = painter.start(view, layer);
        }
        old
    }

    /// Puts the light out. Returns its images.
    pub fn clear(&mut self) -> Vec<Arc<RenderImage>> {
        self.pending = [None, None];
        self.layers.iter_mut().filter_map(Option::take).collect()
    }

    /// Draws the samples in `color`, if they are not yet, at `dots` device
    /// pixels per pixel. Returns the images replaced.
    pub fn sample(&mut self, color: u32, dots: f32) -> Option<Vec<Arc<RenderImage>>> {
        let painter = self.painter.as_mut()?;
        if self.sampled == Some(color) {
            return None;
        }
        self.sampled = Some(color);
        let samples = LightStyle::ALL.map(|style| sample(painter, color, style, dots));
        let old = std::mem::replace(&mut self.samples, samples.into());
        Some(old.into_iter().flatten().flatten().collect())
    }
}

fn sample(painter: &mut Painter, color: u32, style: LightStyle, dots: f32) -> Layers {
    let light = Light {
        color,
        styles: style.into(),
    };
    // Marks have a smallest size: a small slot shows them big.
    let side = match style {
        LightStyle::Equalizer | LightStyle::Wave | LightStyle::Bubble | LightStyle::Dot => 56.0,
        _ => 120.0,
    };
    let video = Rect {
        x: 0.0,
        y: 0.0,
        w: side,
        h: side,
    };
    let slot = Slot {
        card: video,
        video,
        frame: video,
        name: video,
    };
    LAYERS.map(|layer| {
        let shown = match layer {
            Layer::Around => SAMPLE,
            Layer::Upon => SAMPLE_SLOT,
        };
        let view = LightView {
            slot: &slot,
            align: (0, 2),
            circle: false,
            frame: None,
            split: None,
            light,
            // A moment all of them look good at.
            secs: 0.62,
            scale: shown * dots / light_area(&slot, false, layer).w,
        };
        let pending = painter.start(&view, layer)?;
        let p = painter.read(pending, true).ok()??;
        render_image(p.width, p.height, p.bgra)
    })
}
