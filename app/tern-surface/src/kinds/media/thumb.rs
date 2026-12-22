//! Thumbnails: blob pictures a kind draws into an element of its own (an
//! attachment's tile, an avatar, a carousel's strip), sharing the view's
//! [`ImageCache`] with `image` nodes: one small decode and upload per blob
//! ([`upload_id`], apart from the full picture an `image` shows), decoded off
//! the UI thread, landing when ready and drawn again when a blob that was
//! absent arrives ([`super::arrived`]).
//!
//! [`thumb`] mounts `.sf-thumb` (a painted raster frame or the same scoped
//! SVG as an `image`) into the host and flags it `.sf-thumb-ready` while the
//! pixels show; the caller's CSS sizes the frame (`width/height: 100%`,
//! `object-fit: cover`, or one side set and the other following the ratio)
//! and shows its own fallback until the flag is set.
//! Each thumbnail has a view-wide `key` (e.g. `"<node id>#thumb"`); the
//! caller releases it with [`thumb_release`] when its node unmounts. An SVG
//! thumbnail stands on the plate it reads on, as an `image` does
//! ([`super::plate`]).

use super::*;

/// What a thumbnail's cache id starts with; blob ids are hex.
const PREFIX: &str = "thumb:";

/// The cache id of blob `blob`'s thumbnail-sized upload.
pub(super) fn upload_id(blob: &str) -> String {
	format!("{PREFIX}{blob}")
}

/// Whether cache id `id` names a thumbnail-sized upload.
pub(super) fn is_thumb(id: &str) -> bool {
	id.starts_with(PREFIX)
}

/// The blob cache id `id` decodes.
pub(super) fn source(id: &str) -> &str {
	id.strip_prefix(PREFIX).unwrap_or(id)
}

/// One mounted thumbnail.
pub struct Host {
	/// The element it draws into.
	el:     NodeId,
	/// The blob id.
	blob:   String,
	/// Corner radius of the painted frame (px).
	radius: f32,
	/// The mounted frame.
	img:    Option<NodeId>,
	source: Source,
}

/// Only rasters hold an upload reference; the epoch is set while decoding.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
	Absent,
	Vector,
	Raster(Option<u64>),
}

/// Shows blob `blob` in `host` as thumbnail `key` with `radius` px corners;
/// `None` (or empty) removes it. Unchanged calls do nothing.
pub fn thumb(cx: &mut Cx<'_>, key: &str, host: NodeId, blob: Option<&str>, radius: f32) {
	let blob = blob.filter(|b| !b.is_empty());
	if let Some(h) = cx.st.resources.images.thumbs.get(key)
		&& h.el == host
		&& Some(h.blob.as_str()) == blob
		&& h.radius.to_bits() == radius.to_bits()
		&& (h.source != Source::Absent || cx.env.surfaces.blob(&h.blob).is_none())
	{
		return;
	}
	release(cx.ui, &mut cx.st.resources.images, key);
	let Some(blob) = blob else {
		return;
	};
	let mut h = Host { el: host, blob: blob.to_owned(), radius, img: None, source: Source::Absent };
	match cx.env.surfaces.blob(blob) {
		Some(bytes) if bytes.file_type() == Some(FileType::Svg) => {
			h.source = Source::Vector;
			if let Some((img, pixels)) = mount_svg(cx.ui, host, None, bytes.bytes(), key) {
				cx.ui
					.set_intrinsic(img, Some(natural_size((None, None), pixels)));
				mark(cx.ui, &mut h, img);
				let images = &cx.st.resources.images;
				images
					.plates
					.show(cx.ui, cx.st.regions[0], img, blob, bytes.shared());
			}
		},
		Some(bytes) => {
			h.source = Source::Raster(None);
			let images = &mut cx.st.resources.images;
			images.fit_to(super::decode_side(cx.ui, cx.env.phone));
			let id = upload_id(blob);
			match images.acquire(&id, key, bytes.shared()) {
				Acquired::Ready(upload) => show(cx.ui, &mut h, &upload),
				Acquired::Loading { epoch, start } => {
					h.source = Source::Raster(Some(epoch));
					if start {
						poll_image(cx.ui, cx.st.regions[0], Rc::downgrade(cx.rc), id, epoch);
					}
				},
				Acquired::Missing(_) => {},
			}
		},
		None => {},
	}
	cx.ui.toggle_class(host, "sf-thumb-ready", h.img.is_some());
	cx.st.resources.images.thumbs.insert(key.to_owned(), h);
}

/// Removes thumbnail `key` and lets go of its upload (a node unmounting).
pub fn thumb_release(ui: &mut Document, st: &mut State, key: &str) {
	release(ui, &mut st.resources.images, key);
}

/// Removes thumbnail `key`'s frame and cache reference.
fn release(ui: &mut Document, cache: &mut ImageCache, key: &str) {
	let Some(h) = cache.thumbs.remove(key) else {
		return;
	};
	if let Some(img) = h.img
		&& ui.contains(img)
	{
		ui.remove(img);
	}
	if ui.contains(h.el) {
		ui.remove_class(h.el, "sf-thumb-ready");
	}
	if matches!(h.source, Source::Raster(_)) {
		cache.release(ui, &upload_id(&h.blob), key);
	}
}

/// Mounts `upload`'s frame into `h`'s host.
fn show(ui: &mut Document, h: &mut Host, upload: &Upload) {
	let img = painted(ui, Rc::clone(&upload.frames), upload.pixels, h.radius);
	ui.append(h.el, img);
	mark(ui, h, img);
}

fn mark(ui: &mut Document, h: &mut Host, img: NodeId) {
	ui.add_class(img, "sf-thumb");
	ui.set_attr(img, "aria-hidden", "true");
	h.img = Some(img);
}

/// Lands decode `epoch` of blob `id` on subscriber `key` if it is a
/// thumbnail; returns whether it was.
pub(super) fn land(
	ui: &mut Document,
	st: &mut State,
	id: &str,
	epoch: u64,
	result: &Result<Upload, Missing>,
	key: &str,
) -> bool {
	let cache = &mut st.resources.images;
	let Some(h) = cache.thumbs.get_mut(key) else {
		return false;
	};
	let same = is_thumb(id) && h.blob == source(id);
	if !same || h.source != Source::Raster(Some(epoch)) || !ui.contains(h.el) {
		if !same {
			cache.release(ui, id, key);
		}
		return true;
	}
	h.source = Source::Raster(None);
	if let Ok(upload) = result {
		show(ui, h, upload);
	}
	ui.toggle_class(h.el, "sf-thumb-ready", h.img.is_some());
	if matches!(result, Err(Missing::Absent)) {
		h.source = Source::Absent;
		cache.release(ui, id, key);
	}
	st.dirty = true;
	true
}

/// Draws again the thumbnails whose blob was absent and is in the store
/// now; returns whether any did.
pub(super) fn arrived(cx: &mut Cx<'_>) -> bool {
	let surfaces = cx.env.surfaces;
	let waiting: Vec<(String, NodeId, String, f32)> = cx
		.st
		.resources
		.images
		.thumbs
		.iter()
		.filter(|(_, h)| h.source == Source::Absent && surfaces.blob(&h.blob).is_some())
		.map(|(key, h)| (key.clone(), h.el, h.blob.clone(), h.radius))
		.collect();
	for (key, el, blob, radius) in &waiting {
		thumb(cx, key, *el, Some(blob), *radius);
	}
	!waiting.is_empty()
}
