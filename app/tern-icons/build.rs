//! Generates Tern's [`Icon`] from stencil-icons' glyphs, `svg/*.svg` and the
//! chat signs drawn from `signs/*.svg` (`stencil-icons-build`).

use std::{env, fs, path::Path};

#[path = "src/signs.rs"]
mod signs;

/// The tile under a sign: the app tiles' squircle, on the same 64 units.
const TILE: &str = "M40.96 0c8.065 0 12.097 0 15.177 1.57a14.4 14.4 0 0 1 6.293 6.293c1.57 3.08 \
                    1.57 7.113 1.57 15.177L64 40.96c0 8.065 0 12.097 -1.57 15.177a14.4 14.4 0 0 1 \
                    -6.293 6.293c-3.08 1.57 -7.113 1.57 -15.177 1.57L23.04 64c-8.065 0 -12.097 0 \
                    -15.177 -1.57a14.4 14.4 0 0 1 -6.293 -6.293c-1.57 -3.08 -1.57 -7.113 -1.57 \
                    -15.177L0 23.04c0 -8.065 0 -12.097 1.57 -15.177a14.4 14.4 0 0 1 6.293 \
                    -6.293c3.08 -1.57 7.113 -1.57 15.177 -1.57Z";

fn main() {
	println!("cargo:rerun-if-changed=signs");
	println!("cargo:rerun-if-changed=src/signs.rs");
	println!("cargo:rerun-if-changed=build.rs");
	let out = env::var_os("OUT_DIR").expect("cargo sets OUT_DIR");
	let tiles = Path::new(&out).join("signs");
	// A sign no longer listed must not stay in the set.
	let _ = fs::remove_dir_all(&tiles);
	fs::create_dir_all(&tiles).expect("a folder in OUT_DIR");
	for thing in signs::THINGS {
		let file = format!("signs/{thing}.svg");
		let svg = fs::read_to_string(&file).unwrap_or_else(|e| panic!("{file}: {e}"));
		let drawing = svg
			.split_once('>')
			.and_then(|(_, rest)| rest.rsplit_once("</svg>"))
			.unwrap_or_else(|| panic!("{file}: no <svg>"))
			.0;
		for (hue, color) in signs::HUES {
			let tile = format!(
				"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 16 16\"><path \
				 transform=\"scale(.25)\" d=\"{TILE}\" fill=\"{color}\"/><g transform=\"translate(2.6 \
				 2.6) scale(.45)\" fill=\"none\" stroke=\"#fff\" stroke-width=\"2.6\" \
				 stroke-linecap=\"round\" stroke-linejoin=\"round\">{drawing}</g></svg>"
			);
			fs::write(tiles.join(format!("sign-{hue}-{thing}.svg")), tile).expect("a file in OUT_DIR");
		}
	}
	stencil_icons_build::extend(&[Path::new("svg"), &tiles], "Icon");
}
