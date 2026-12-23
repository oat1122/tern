//! What chat signs are made of; the build script draws every pair.

/// A sign's colors by name, kept clear of the accent, live, good, warning and
/// bad ones: the tile's, under a white drawing.
pub const HUES: [(&str, &str); 5] = [
	("teal", "#07808f"),
	("pink", "#c93a85"),
	("olive", "#74800a"),
	("brown", "#96592c"),
	("slate", "#4f6390"),
];

/// The objects a sign shows (`signs/<name>.svg`), told apart at 14 px.
pub const THINGS: [&str; 24] = [
	"anchor",
	"leaf",
	"rocket",
	"umbrella",
	"key",
	"cup",
	"gem",
	"crown",
	"cherry",
	"ghost",
	"boat",
	"guitar",
	"flower",
	"tree",
	"tent",
	"apple",
	"gift",
	"glasses",
	"headphones",
	"mountain",
	"pizza",
	"plane",
	"shirt",
	"trophy",
];
