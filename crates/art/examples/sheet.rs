//! Everything that is drawn on one sheet, to look at:
//! `cargo run -p crewcam-art --example sheet -- out.png`

use crewcam_art::{FramePreset, Scene};
use image::{RgbaImage, imageops};

fn main() {
    let out = std::env::args().nth(1).expect("out.png");
    let (cell, gap) = (300u32, 20u32);
    let mut sheet = RgbaImage::from_pixel(
        gap + 13 * (cell + gap),
        gap + 4 * (cell + gap),
        image::Rgba([96, 116, 130, 255]),
    );
    let mut put = |col: usize, row: u32, w: u32, h: u32, px: Vec<u8>| {
        let img = RgbaImage::from_raw(w, h, px).expect("size");
        let x = gap + col as u32 * (cell + gap);
        imageops::overlay(
            &mut sheet,
            &img,
            x as i64,
            (gap + row * (cell + gap)) as i64,
        );
    };
    for (i, f) in FramePreset::ALL
        .into_iter()
        .filter(|f| f.is_drawn())
        .enumerate()
    {
        put(i, 0, cell, cell, f.draw(cell, cell, false));
        put(i, 1, cell, cell, f.draw(cell, cell, true));
        put(i, 2, cell, 169, f.draw(cell, 169, false));
    }
    let drawn = |s: &Scene| s.file(Default::default()).is_none();
    for (i, s) in Scene::ALL.into_iter().filter(drawn).enumerate() {
        put(i, 3, cell, cell, s.draw(cell, cell, Default::default()));
    }
    sheet.save(out).expect("save");
}
