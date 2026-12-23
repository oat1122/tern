//! Input over the view, with no native caret: the selection motion,
//! deletion and pointer selection a browser does natively, computed
//! from the document and the view's geometry.
//!
//! A port of `prosemirror-view`'s `capturekeys.ts` (`selectHorizontally`,
//! `selectVertically`, `moveSelectionBlock`, `stopNativeHorizontalDelete`)
//! and `input.ts` (`selectClickedLeaf`, `defaultTripleClick`), plus the
//! browser behavior those fall back to: caret moves by grapheme and word
//! ([`stencil_textbuf::segment`] over a textblock's text), by visual line
//! (positions compared by their caret rects), vertically with a goal
//! column, and the matching deletions.
//!
//! Inside a textblock, positions and byte offsets of [`block_text`] are
//! one for one: text is its bytes, a hard break a line break, every other
//! inline leaf one [`LEAF`] byte.

use stencil_textbuf::segment;
use stencil_ui::{
	Document, NodeId, ScrollBehavior, ScrollBlock,
	gfx::{Rect, Vec2},
};

use super::DocView;
use crate::edit::{
	commands::{Dir, Layout},
	model::{Node, NodeType, ResolvedPos},
	state::Selection,
};

/// What an inline leaf other than a hard break reads as in [`block_text`]:
/// one byte (so offsets stay positions) that is neither a word character
/// nor whitespace.
pub const LEAF: char = '\u{1a}';

/// How far a caret motion or deletion goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Unit {
	/// One grapheme (or inline leaf).
	Char,
	/// To the next word edge.
	Word,
	/// To the visual line's edge.
	Line,
}

/// The view's layout as [`commands`](crate::edit::commands) read it:
/// [`DocView::end_of_textblock`] over the last committed layout.
pub struct ViewLayout<'a> {
	/// The view.
	view: &'a DocView,
	/// The stencil-ui document it is drawn in.
	doc:  &'a Document,
}

impl<'a> ViewLayout<'a> {
	/// The layout of `view`, drawn in `doc`.
	pub const fn new(view: &'a DocView, doc: &'a Document) -> Self {
		Self { view, doc }
	}
}

impl Layout for ViewLayout<'_> {
	fn end_of_textblock(&self, doc: &Node, selection: Selection, dir: Dir) -> bool {
		let pos = selection.head();
		if !doc.ptr_eq(self.view.doc()) {
			// A command's intermediate document is not drawn: positions
			// only.
			let r = doc.resolve(pos);
			if !r.parent().is_textblock() {
				return false;
			}
			return at_block_edge(
				&r,
				if matches!(dir, Dir::Left | Dir::Backward | Dir::Up) {
					-1
				} else {
					1
				},
			);
		}
		self.view.end_of_textblock(self.doc, pos, dir)
	}
}

/// The text of textblock `block`, one byte per position: its text, `\n`
/// for a hard break, [`LEAF`] for any other inline leaf.
pub fn block_text(block: &Node) -> String {
	let mut s = String::with_capacity(block.content().size());
	for child in block.content().iter() {
		match child.text() {
			Some(t) => s.push_str(t),
			None if child.kind() == NodeType::HardBreak => s.push('\n'),
			None => s.push(LEAF),
		}
	}
	s
}

/// Whether `r` (in inline content) is at its textblock's start (`dir` <
/// 0) or end.
fn at_block_edge(r: &ResolvedPos, dir: i8) -> bool {
	if dir < 0 {
		r.parent_offset() == 0
	} else {
		r.parent_offset() == r.parent().content().size()
	}
}

/// The node next to `r` in direction `dir`, when `r` is between nodes (not
/// inside a text node).
fn side_node(r: &ResolvedPos, dir: i8) -> Option<Node> {
	if r.text_offset() > 0 {
		return None;
	}
	if dir < 0 {
		r.node_before()
	} else {
		r.node_after()
	}
}

/// The next selection past the selected block or the textblock of the
/// selection's side in direction `dir` (`moveSelectionBlock`).
fn move_selection_block(doc: &Node, sel: Selection, dir: i8) -> Option<Selection> {
	let side = doc.resolve(if dir > 0 { sel.to() } else { sel.from() });
	let start = if !side.parent().inline_content() {
		side
	} else if side.depth() > 0 {
		let d = side.depth();
		doc.resolve(if dir > 0 {
			side.after(d)
		} else {
			side.before(d)
		})
	} else {
		return None;
	};
	Selection::find_from(&start, dir, false)
}

/// The caret position past `r`'s textblock in direction `dir`: the near
/// edge of the next textblock, as a browser's caret crosses blocks.
fn cross_block(doc: &Node, r: &ResolvedPos, dir: i8) -> Option<usize> {
	let d = r.depth();
	if d == 0 {
		return None;
	}
	let edge = doc.resolve(if dir < 0 { r.before(d) } else { r.after(d) });
	Selection::find_from(&edge, dir, true).map(|s| s.head())
}

/// The caret position a grapheme or word from `head` (in inline content)
/// in direction `dir`, crossing into the next textblock at an edge.
fn step(doc: &Node, head: usize, dir: i8, unit: Unit) -> Option<usize> {
	let r = doc.resolve(head);
	let start = r.start(r.depth());
	let text = block_text(r.parent());
	let off = head - start;
	let next = match (unit, dir < 0) {
		(Unit::Word, true) => segment::word_left(text.as_str(), off),
		(Unit::Word, false) => segment::word_right(text.as_str(), off),
		(_, true) => segment::prev_grapheme(text.as_str(), off),
		(_, false) => segment::next_grapheme(text.as_str(), off),
	};
	if next == off {
		cross_block(doc, &r, dir)
	} else {
		Some(start + next)
	}
}

/// The selection after a horizontal motion by `unit` (grapheme or word;
/// [`Unit::Line`] is [`line_edge`]) in direction `dir`, extending it with
/// `extend` (`selectHorizontally`, then the browser's own motion).
///
/// A caret next to an atom (or a node drawn as a unit) selects it, a
/// selected inline node collapses to its side, a block selection moves to
/// the next selection; at a textblock's edge a selectable leaf block
/// beyond is selected, else the caret crosses to the next textblock.
pub fn horizontal(
	view: &DocView,
	doc: &Node,
	sel: Selection,
	dir: i8,
	unit: Unit,
	extend: bool,
) -> Option<Selection> {
	match sel {
		Selection::Text { anchor, head } => {
			if extend {
				let r = doc.resolve(head);
				if let Some(node) = side_node(&r, dir).filter(|n| !n.is_text() && n.is_leaf()) {
					let size = node.node_size();
					let head = if dir < 0 { head - size } else { head + size };
					return Some(Selection::text(anchor, head));
				}
				return step(doc, head, dir, unit).map(|h| Selection::text(anchor, h));
			}
			if !sel.empty() {
				// The browser collapses a range to its side first.
				return Some(Selection::cursor_at(if dir < 0 { sel.from() } else { sel.to() }));
			}
			let r = doc.resolve(head);
			if at_block_edge(&r, dir) {
				if let Some(next @ Selection::Node { .. }) = move_selection_block(doc, sel, dir) {
					return Some(next);
				}
				return cross_block(doc, &r, dir).map(Selection::cursor_at);
			}
			if unit == Unit::Char
				&& let Some(node) = side_node(&r, dir).filter(|n| !n.is_text())
			{
				let size = node.node_size();
				let node_pos = if dir < 0 { head - size } else { head };
				if node.is_atom() || view.is_unit(node_pos) {
					if Selection::is_selectable(&node) {
						return Some(Selection::Node { from: node_pos, to: node_pos + size });
					}
					// Past an unselectable leaf (a hard break) at once.
					return Some(Selection::cursor_at(if dir < 0 { node_pos } else { node_pos + size }));
				}
			}
			step(doc, head, dir, unit).map(Selection::cursor_at)
		},
		Selection::Node { from, to } if sel.selected_node(doc).is_some_and(|n| n.is_inline()) => {
			Some(Selection::cursor_at(if dir > 0 { to } else { from }))
		},
		_ => move_selection_block(doc, sel, dir),
	}
}

/// Whether caret rects `a` and `b` are on the same visual line: their
/// vertical middles are within half the shorter one's height.
fn same_line(a: Rect, b: Rect) -> bool {
	let mid = |r: Rect| r.y + r.h / 2.0;
	(mid(a) - mid(b)).abs() < a.h.min(b.h).max(1.0) / 2.0
}

/// Scrolls the block holding `pos` into view when nothing at `pos` is laid
/// out (its section is away from the viewport), so its geometry exists.
pub fn reveal(view: &DocView, ui: &mut Document, doc: &Node, pos: usize) {
	if let Some(dom) = reveal_target(view, ui, doc, pos) {
		ui.scroll_into_view(dom, ScrollBlock::Nearest);
	}
}

/// The block to reveal before measuring a caret in a skipped section.
pub(in crate::edit) fn reveal_target(
	view: &DocView,
	ui: &Document,
	doc: &Node,
	pos: usize,
) -> Option<NodeId> {
	let r = doc.resolve(pos);
	let target = if r.depth() > 0 && r.parent().inline_content() {
		r.before(r.depth())
	} else {
		pos.min(doc.content().size())
	};
	view.node_dom(target).map(|d| {
		if ui.node(d).is_text() {
			ui.parent(d).unwrap_or(d)
		} else {
			d
		}
	})
}

/// The caret rect of `pos` (`side` < 0: on the line before a soft wrap),
/// scrolling its block into view first when it is not laid out.
pub fn caret_coords(
	view: &DocView,
	ui: &mut Document,
	doc: &Node,
	pos: usize,
	side: i8,
) -> Option<Rect> {
	view.flush(ui);
	if let Some(r) = view.coords_at_pos(ui, pos, side) {
		return Some(r);
	}
	reveal(view, ui, doc, pos);
	view.coords_at_pos(ui, pos, side)
}

/// The edge of the visual line holding `head` in direction `dir`.
///
/// `head` is in inline content, drawn with caret side `assoc`. Returns the
/// edge and the caret side that shows it there (the line's end before a
/// soft wrap draws on that line).
pub fn line_edge(
	view: &DocView,
	ui: &mut Document,
	doc: &Node,
	head: usize,
	assoc: i8,
	dir: i8,
) -> Option<(usize, i8)> {
	let r = doc.resolve(head);
	if !r.parent().inline_content() {
		return None;
	}
	let start = r.start(r.depth());
	let text = block_text(r.parent());
	let caret = caret_coords(view, ui, doc, head, assoc)?;
	let mut off = head - start;
	if dir < 0 {
		while off > 0 {
			let prev = segment::prev_grapheme(text.as_str(), off);
			match view.coords_at_pos(ui, start + prev, 1) {
				Some(rect) if same_line(rect, caret) => off = prev,
				_ => break,
			}
		}
		Some((start + off, 1))
	} else {
		while off < text.len() {
			let next = segment::next_grapheme(text.as_str(), off);
			match view.coords_at_pos(ui, start + next, -1) {
				Some(rect) if same_line(rect, caret) => off = next,
				_ => break,
			}
		}
		Some((start + off, -1))
	}
}

/// A vertical motion's result: the selection and the goal column (viewport
/// x) later vertical motions keep.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertical {
	/// The new selection.
	pub selection: Selection,
	/// The goal column.
	pub goal:      Option<f32>,
}

/// The selection a line up (`dir` < 0) or down from `sel`, extending it
/// with `extend` (`selectVertically`, then the browser's own motion).
///
/// From a block selection or gap cursor, or at a textblock's first or last
/// line with a selectable leaf block beyond, the next selection; else the
/// caret goes to the position at the goal column (`goal`, else the caret's
/// x) on the next line: in its textblock, or the next textblock's nearest
/// line. Past the first or last line of the document it goes to that
/// line's start or end.
pub fn vertical(
	view: &DocView,
	ui: &mut Document,
	doc: &Node,
	sel: Selection,
	(dir, extend): (i8, bool),
	(assoc, goal): (i8, Option<f32>),
) -> Option<Vertical> {
	let ud = if dir < 0 { Dir::Up } else { Dir::Down };
	let rf = sel.rfrom(doc);
	let inline = rf.parent().inline_content();
	if (!sel.is_text() || sel.empty()) && !extend {
		if (!inline || view.end_of_textblock(ui, sel.head(), ud))
			&& let Some(next @ Selection::Node { .. }) = move_selection_block(doc, sel, dir)
		{
			return Some(Vertical { selection: next, goal });
		}
		if !inline {
			let side = if dir < 0 { rf } else { sel.rto(doc) };
			let beyond = if sel.is_all() {
				Some(Selection::near(&side, dir))
			} else {
				Selection::find_from(&side, dir, false)
			};
			return beyond.map(|selection| Vertical { selection, goal });
		}
	}
	let from = if extend {
		sel.head()
	} else if dir < 0 {
		sel.from()
	} else {
		sel.to()
	};
	let r = doc.resolve(from);
	if !r.parent().inline_content() {
		return None;
	}
	let caret = caret_coords(view, ui, doc, from, assoc)?;
	let x = goal.unwrap_or(caret.x);
	let target = if view.end_of_textblock(ui, from, ud) {
		if let Some(p) = cross_block(doc, &r, dir) {
			let side = if dir < 0 { -1 } else { 1 };
			let line = caret_coords(view, ui, doc, p, side);
			let rp = doc.resolve(p);
			let block = rp.before(rp.depth());
			line
				.and_then(|l| view.pos_at_coords(ui, x, l.y + l.h / 2.0))
				.map(|hit| hit.pos)
				.filter(|&q| in_textblock(doc, block, q))
				.unwrap_or(p)
		} else {
			// The first or last line of the document: its start or end.
			let d = r.depth();
			if dir < 0 { r.start(d) } else { r.end(d) }
		}
	} else {
		let y = if dir < 0 {
			caret.y - 1.0
		} else {
			caret.bottom() + 1.0
		};
		let block = r.before(r.depth());
		view
			.pos_at_coords(ui, x, y)
			.map(|hit| hit.pos)
			.filter(|&q| in_textblock(doc, block, q))
			.unwrap_or(from)
	};
	let selection = if extend {
		Selection::between(doc, sel.anchor(), target, None)
	} else {
		Selection::between(doc, target, target, Some(dir))
	};
	Some(Vertical { selection, goal: Some(x) })
}

/// Whether `pos` is inside the textblock that starts at `before`.
fn in_textblock(doc: &Node, before: usize, pos: usize) -> bool {
	let r = doc.resolve(pos);
	r.depth() > 0 && r.parent().inline_content() && r.before(r.depth()) == before
}

/// The range a native deletion by `unit` from caret `head` in direction
/// `dir` removes, when no keymap command handled the key.
///
/// `prosemirror-view`'s `stopNativeHorizontalDelete`, then the browser's
/// deletion: nothing at a textblock's edge (joining is the keymap's), a
/// whole inline leaf next to the caret, else a grapheme (going back,
/// what [`segment::backspace`] takes), the rest of a
/// word or of the visual line.
pub fn delete_range(
	view: &DocView,
	ui: &mut Document,
	doc: &Node,
	(head, assoc): (usize, i8),
	dir: i8,
	unit: Unit,
) -> Option<(usize, usize)> {
	let r = doc.resolve(head);
	if !r.parent().inline_content() || at_block_edge(&r, dir) {
		return None;
	}
	let start = r.start(r.depth());
	let other = match unit {
		Unit::Char => {
			if let Some(node) = side_node(&r, dir).filter(|n| !n.is_text()) {
				let size = node.node_size();
				if dir < 0 { head - size } else { head + size }
			} else {
				let text = block_text(r.parent());
				let off = head - start;
				start
					+ if dir < 0 {
						segment::backspace(text.as_str(), off)
					} else {
						segment::next_grapheme(text.as_str(), off)
					}
			}
		},
		Unit::Word => {
			let text = block_text(r.parent());
			let off = head - start;
			start
				+ if dir < 0 {
					segment::word_left(text.as_str(), off)
				} else {
					segment::word_right(text.as_str(), off)
				}
		},
		Unit::Line => line_edge(view, ui, doc, head, assoc, dir)?.0,
	};
	(other != head).then(|| (head.min(other), head.max(other)))
}

/// The word around `pos` (double-click): its range in the textblock, or
/// the run of other characters there.
pub fn word_selection(doc: &Node, pos: usize) -> Option<Selection> {
	let r = doc.resolve(pos);
	if !r.parent().inline_content() {
		return None;
	}
	let start = r.start(r.depth());
	let text = block_text(r.parent());
	let (a, b) = segment::word_at(text.as_str(), pos - start);
	Some(Selection::text(start + a, start + b))
}

/// The atom clicked (`inside`: the position before the innermost node the
/// point is in) as a node selection, when it is a selectable atom
/// (`selectClickedLeaf`).
pub fn clicked_leaf(doc: &Node, inside: Option<usize>) -> Option<Selection> {
	let pos = inside?;
	let node = doc.resolve(pos).node_after()?;
	(node.is_atom() && Selection::is_selectable(&node))
		.then(|| Selection::Node { from: pos, to: pos + node.node_size() })
}

/// What a triple click selects: the whole text of a textblock.
///
/// The innermost textblock around `inside` (the position before the
/// innermost node the point is in), as a text selection; where no
/// textblock holds the point, the innermost selectable node.
pub fn textblock_selection(doc: &Node, inside: Option<usize>) -> Option<Selection> {
	let pos = inside?;
	let r = doc.resolve(pos);
	for i in (1..=r.depth() + 1).rev() {
		let node = if i > r.depth() {
			r.node_after()?
		} else {
			r.node(i).clone()
		};
		let node_pos = r.before(i);
		if node.inline_content() {
			return Some(Selection::text(node_pos + 1, node_pos + 1 + node.content().size()));
		}
		if Selection::is_selectable(&node) {
			return Some(Selection::Node { from: node_pos, to: node_pos + node.node_size() });
		}
	}
	None
}

/// The scroll container the user scrolls `node` in: its nearest ancestor
/// with something to scroll vertically.
pub fn scroller(ui: &Document, node: NodeId) -> Option<NodeId> {
	ui.ancestors(node).find(|&a| ui.user_scrollable(a)[1])
}

/// The visible part (viewport px) of scroll container `s`.
fn visible_rect(ui: &Document, s: NodeId) -> Rect {
	let rect = ui.rect_now(s).raw();
	let stencil_ui::gfx::Size { w, h } = ui.client_size(s);
	Rect::new(rect.x, rect.y, w, h)
}

/// Scrolls `s` the least that brings `rect` (viewport px) `margin` px
/// inside its visible part.
pub fn scroll_rect_into_view(ui: &mut Document, s: NodeId, rect: Rect, margin: f32) {
	let view = visible_rect(ui, s);
	let (left, top) = {
		let s = ui.node(s).scroll;
		(s.x, s.y)
	};
	let dy = if rect.y < view.y + margin {
		rect.y - view.y - margin
	} else if rect.bottom() > view.bottom() - margin {
		(rect.bottom() - view.bottom() + margin).min(rect.y - view.y - margin)
	} else {
		0.0
	};
	if dy != 0.0 {
		ui.scroll_to(s, left, top + dy, ScrollBehavior::Instant);
	}
}

/// Scrolls every sideways-scrolling container between `node` and `root`
/// (a code block's or table's overflow) the least that brings `rect`
/// (viewport px) `margin` px inside it, innermost first, so a caret moved
/// past a long line's visible end stays in sight.
pub fn scroll_rect_into_view_x(
	ui: &mut Document,
	node: NodeId,
	root: NodeId,
	rect: Rect,
	margin: f32,
) {
	let boxes: Vec<NodeId> = ui
		.ancestors(node)
		.take_while(|&a| a != root)
		.filter(|&a| ui.user_scrollable(a)[0])
		.collect();
	let mut rect = rect;
	for s in boxes {
		let view = visible_rect(ui, s);
		let margin = margin.min(view.w / 4.0);
		let dx = if rect.x < view.x + margin {
			rect.x - view.x - margin
		} else if rect.right() > view.right() - margin {
			(rect.right() - view.right() + margin).min(rect.x - view.x - margin)
		} else {
			0.0
		};
		if dx != 0.0 {
			let [left, top] = [ui.node(s).scroll.x, ui.node(s).scroll.y];
			ui.scroll_to(s, left + dx, top, ScrollBehavior::Instant);
			let moved = ui.node(s).scroll.x - left;
			rect.x -= moved;
		}
	}
}

/// Scrolls `s` by `dy` px at once; returns how far it moved.
pub fn scroll_by(ui: &mut Document, s: NodeId, dy: f32) -> f32 {
	let (left, top) = {
		let s = ui.node(s).scroll;
		(s.x, s.y)
	};
	ui.scroll_to(s, left, top + dy, ScrollBehavior::Instant);
	ui.node(s).scroll[1] - top
}

/// While a drag selects past `s`'s visible part, scrolls it toward the
/// pointer (by the distance beyond the edge) and returns the point
/// clamped into the visible part, where the selection's head goes.
pub fn autoscroll(ui: &mut Document, s: NodeId, x: f32, y: f32) -> Vec2 {
	let view = visible_rect(ui, s);
	let dy = if y < view.y {
		y - view.y
	} else if y > view.bottom() {
		y - view.bottom()
	} else {
		0.0
	};
	if dy != 0.0 {
		scroll_by(ui, s, dy);
	}
	Vec2::new(x.clamp(view.x, view.right() - 1.0), y.clamp(view.y, view.bottom() - 1.0))
}

/// The caret position a page up (`dir` < 0) or down from caret `head`
/// gives, and the goal column.
///
/// The scroll container `s` scrolls by its visible height and the caret
/// goes where it was on screen, at the goal column; at the scroll's end,
/// to the document's start or end.
pub fn page(
	view: &DocView,
	ui: &mut Document,
	doc: &Node,
	s: Option<NodeId>,
	(head, assoc): (usize, i8),
	(dir, goal): (i8, Option<f32>),
) -> Option<(usize, Option<f32>)> {
	let edge = || {
		if dir < 0 {
			Selection::at_start(doc).from()
		} else {
			Selection::at_end(doc).to()
		}
	};
	let Some(s) = s else {
		return Some((edge(), goal));
	};
	let caret = caret_coords(view, ui, doc, head, assoc)?;
	let x = goal.unwrap_or(caret.x);
	let h = ui.client_size(s).h;
	let moved = scroll_by(ui, s, f32::from(dir) * h);
	if moved.abs() < 1.0 {
		return Some((edge(), Some(x)));
	}
	let pos = view
		.pos_at_coords(ui, x, caret.y + caret.h / 2.0)
		.map_or_else(edge, |hit| hit.pos);
	Some((pos, Some(x)))
}
