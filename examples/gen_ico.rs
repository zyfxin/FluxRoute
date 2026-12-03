use std::fs;
use std::path::Path;

fn main() {
    let svg_data = fs::read("resources/logo.svg").expect("read resources/logo.svg");
    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_data(&svg_data, &opt).expect("parse logo.svg");
    let svg_size = tree.size();

    let sizes: &[u32] = &[16, 24, 32, 48, 64, 128, 256];
    let mut frames: Vec<(u32, Vec<u8>)> = Vec::with_capacity(sizes.len());

    for &dim in sizes {
        let mut pixmap = tiny_skia::Pixmap::new(dim, dim).expect("pixmap");
        let sx = dim as f32 / svg_size.width();
        let sy = dim as f32 / svg_size.height();
        let transform = tiny_skia::Transform::from_scale(sx, sy);
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        let png_bytes = pixmap.encode_png().expect("encode png");
        frames.push((dim, png_bytes));
    }

    // Build standard Windows multi-resolution PNG-in-ICO file
    let count = frames.len() as u16;
    let mut ico = Vec::new();
    // ICONDIR header (6 bytes)
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type = 1 (icon)
    ico.extend_from_slice(&count.to_le_bytes());

    let mut offset = 6u32 + (frames.len() as u32) * 16u32;
    for (dim, png) in &frames {
        let b = if *dim >= 256 { 0u8 } else { *dim as u8 };
        ico.push(b); // width
        ico.push(b); // height
        ico.push(0); // color count
        ico.push(0); // reserved
        ico.extend_from_slice(&1u16.to_le_bytes()); // planes
        ico.extend_from_slice(&32u16.to_le_bytes()); // bit count
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes()); // bytes in res
        ico.extend_from_slice(&offset.to_le_bytes()); // image offset
        offset += png.len() as u32;
    }

    for (dim, png) in &frames {
        if *dim == 256 {
            fs::write(Path::new("resources/logo.png"), png).expect("write resources/logo.png");
        }
        ico.extend_from_slice(png);
    }

    fs::write(Path::new("resources/icon.ico"), &ico).expect("write resources/icon.ico");
    println!(
        "Generated resources/icon.ico ({} bytes, {} resolutions) and resources/logo.png",
        ico.len(),
        frames.len()
    );
}
