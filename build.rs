//! Turns assets/logo.svg into the exe's icon (resource 1, also used for the
//! window and taskbar).

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=assets/logo.svg");
    println!("cargo:rerun-if-changed=build.rs");
    let svg = std::fs::read("assets/logo.svg").expect("assets/logo.svg");
    let tree = resvg::usvg::Tree::from_data(&svg, &resvg::usvg::Options::default()).expect("logo.svg does not parse");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        // Linux: the window icon as raw 256×256 RGBA (main.rs app_icon) and a PNG for the menu entry.
        let size = 256u32;
        let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size).unwrap();
        let scale = size as f32 / tree.size().width();
        resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
        let rgba: Vec<u8> = pixmap.pixels().iter().flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        }).collect();
        let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
        std::fs::write(out.join("logo256.rgba"), rgba).unwrap();
        pixmap.save_png(out.join("logo256.png")).expect("logo256.png");
        return;
    }

    let mut icon_dir = ico::IconDir::new(ico::ResourceType::Icon);
    for size in [16u32, 20, 24, 32, 40, 48, 64, 96, 128, 256] {
        let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size).unwrap();
        let scale = size as f32 / tree.size().width();
        resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
        // tiny-skia pixels are premultiplied; .ico wants straight alpha.
        let rgba: Vec<u8> = pixmap.pixels().iter().flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        }).collect();
        let image = ico::IconImage::from_rgba_data(size, size, rgba);
        icon_dir.add_entry(ico::IconDirEntry::encode(&image).unwrap());
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("veloria.ico");
    icon_dir.write(std::fs::File::create(&out).unwrap()).unwrap();

    let mut res = winresource::WindowsResource::new();
    res.set_icon(out.to_str().unwrap());
    res.set("FileDescription", "Veloria");
    res.set("ProductName", "Veloria");
    res.compile().expect("could not embed the icon (Windows SDK rc.exe)");
}
