//! Renders an SVG to a square PNG for the app icon.
//!
//! Usage: `icongen <input.svg> <output.png> <size>`.
//!
//! Regenerates `gui/icon.png` from `gui/icon.svg`. On this machine the
//! SVG's display font (Sofia Sans Extra Condensed) is not installed, so
//! resvg falls back to a bold system sans; install the font and re-run
//! for a pixel-exact render.

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 {
        eprintln!("usage: icongen <input.svg> <output.png> <size>");
        std::process::exit(2);
    }
    let svg_path = &args[1];
    let png_path = &args[2];
    let size: u32 = args[3].parse().expect("size must be a number");

    let data = std::fs::read(svg_path).expect("cannot read svg");
    let mut opt = resvg::usvg::Options::default();
    opt.fontdb_mut().load_system_fonts();
    let tree = resvg::usvg::Tree::from_data(&data, &opt).expect("cannot parse svg");

    let scale = size as f32 / tree.size().height().max(1.0);
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size).expect("cannot alloc pixmap");
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    pixmap.save_png(png_path).expect("cannot write png");
    println!("wrote {png_path} ({size}x{size})");
}
