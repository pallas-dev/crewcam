//! Renders the logo into `crates/app/assets/crewcam.ico` (16–256 px, the
//! sizes Windows asks for in Explorer, the taskbar and title bars) and
//! `crewcam-256.png` / `crewcam-512.png` for store pages and the README.
//!
//! ```text
//! cargo run --release --manifest-path tools/icon/Cargo.toml
//! ```

use resvg::{tiny_skia, usvg};
use std::{fs, path::Path};

const SIZES: [u32; 9] = [16, 20, 24, 32, 40, 48, 64, 128, 256];

fn render(tree: &usvg::Tree, px: u32) -> tiny_skia::Pixmap {
    let mut pixmap = tiny_skia::Pixmap::new(px, px).expect("size");
    let s = px as f32 / tree.size().width();
    resvg::render(
        tree,
        tiny_skia::Transform::from_scale(s, s),
        &mut pixmap.as_mut(),
    );
    pixmap
}

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let assets = root.join("crates/app/assets");
    let svg = fs::read(assets.join("logo.svg")).expect("read logo.svg");
    let tree = usvg::Tree::from_data(&svg, &usvg::Options::default()).expect("parse svg");

    let mut dir = ico::IconDir::new(ico::ResourceType::Icon);
    for px in SIZES {
        let pixmap = render(&tree, px);
        // tiny-skia keeps premultiplied alpha; icons want it straight.
        let rgba: Vec<u8> = pixmap
            .pixels()
            .iter()
            .flat_map(|p| {
                let c = p.demultiply();
                [c.red(), c.green(), c.blue(), c.alpha()]
            })
            .collect();
        let image = ico::IconImage::from_rgba_data(px, px, rgba);
        dir.add_entry(ico::IconDirEntry::encode(&image).expect("encode"));
    }
    let ico_path = assets.join("crewcam.ico");
    dir.write(fs::File::create(&ico_path).expect("create ico"))
        .expect("write ico");
    println!("wrote {}", ico_path.display());

    for px in [256, 512] {
        let path = assets.join(format!("crewcam-{px}.png"));
        render(&tree, px).save_png(&path).expect("png");
        println!("wrote {}", path.display());
    }
}
