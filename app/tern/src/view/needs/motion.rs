//! The needs-you cards' motion ([`super`]): what follows from where things
//! were, which the stylesheet cannot know.
//!
//! A change to what a surface lays out (a stack folded or unfolded, a card
//! or a stack come or gone: its [`Shape`]) is a FLIP. [`before`] reads where
//! every card, header and the pill shows; the change lays everything out at
//! once; [`settle`] has each travel from where it showed to its new place on
//! one spring: [`UNFOLD`] when a stack folds or unfolds, its cards
//! [`STAGGER`] apart front to back (back to front folding), [`GLIDE`]
//! otherwise. A card travels by its bottom edge and its width, so the edge
//! it is behind a folded front (`needs.css`: a level lower, narrower and a
//! hair tilted back) opens into the card it is in the list and closes back.
//! A change landing mid-flight starts from where things show.
//!
//! What comes: a stack slides in from the right and fades in; a card joining
//! a folded stack slides out from under its front and the count on the
//! front's icon bumps ([`bump`]). While keys go to a terminal a newcomer
//! only fades in and nothing travels. What goes is lifted, where it showed,
//! onto the surface's ghost layer and leaves there (`--leave`, `.closing`):
//! put off for later ([`put_off`]) it slides right, else it sinks away,
//! while what stood under it glides up. A group's header fades in after its
//! cards set off and out as they fold ([`head`]).
//!
//! A card opening (›), the eyebrow, the answered line, the clock's colors
//! and the hover controls are the stylesheet's own transitions. Time is the
//! document's; nothing waits on a motion (keys act on the new state at
//! once). Under reduced motion the engine holds every travel at its end and
//! keeps the fades.

use stencil_hash::HashMap;
use stencil_kit::motion::{self as kit, Keyframe, OUT, fling::SpringParams, spring_frames, timing};
use stencil_ui::{
	Document, NodeId, Zoom,
	anim::{AnimId, Fill, Timing},
	css::{Keyword, Property as P, TimingFunction, Transform},
	gfx::Rect,
};

use super::{Plan, Tern, surface, surface_mut};
use crate::needs::{Group, Key, Shelf};

/// A stack folding or unfolding: its spring's duration (s) and bounce.
const UNFOLD: (f64, f64) = (0.42, 0.12);
/// Everything else gliding to a new place: no bounce.
const GLIDE: (f64, f64) = (0.38, 0.0);
/// Between one card of a folding or unfolding stack setting off and the
/// next (ms).
const STAGGER: f64 = 30.0;
/// Cards past this many steps set off together.
const STAGGER_MAX: usize = 6;
/// A group's header starts to show this long after its cards set off (ms).
const HEAD_DELAY: f64 = 120.0;
/// How long a group's header takes to show (ms).
const HEAD_MS: f64 = 240.0;
/// How far right of its place a newcomer starts (px).
const ARRIVE: f32 = 28.0;
/// How far up under its front a card joining a folded stack starts (px):
/// one level of depth.
const TUCK: f32 = 8.0;
/// A newcomer's fade (ms).
const FADE_MS: f64 = 220.0;
/// The count's bump (ms).
const BUMP_MS: f64 = 360.0;

/// What a surface lays out: its stacks in order, each folded or not, and
/// their cards' fronts. Motion plays only when it changes.
pub(super) type Shape = Vec<(Group, bool, Vec<Key>)>;

/// The shape `plan` lays out.
pub(super) fn shape(plan: &Plan) -> Shape {
	plan
		.iter()
		.map(|(group, folded, cards)| (*group, *folded, cards.iter().map(|(k, _)| *k).collect()))
		.collect()
}

/// One surface's motion state.
#[derive(Debug, Default)]
pub(super) struct Motion {
	/// The layer what leaves is lifted onto (`.tn-nd-ghosts`).
	ghosts:  NodeId,
	/// What the surface lays out, as last settled.
	shape:   Shape,
	/// Whether it settled once: what it shows first appears without motion.
	seeded:  bool,
	/// The travels under way.
	flights: Vec<AnimId>,
	/// Cards put off by hand since the last change: they slide off.
	off:     Vec<Key>,
}

impl Motion {
	/// The motion state of a surface whose ghost layer is `ghosts`.
	pub(super) fn on(ghosts: NodeId) -> Self {
		Self { ghosts, ..Self::default() }
	}
}

/// What a FLIP follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Part {
	/// The card fronted by this item.
	Card(Key),
	/// This group's header.
	Head(Group),
	/// This group's whole stack (measured for when it leaves).
	Stack(Group),
	/// The "N more" pill.
	More,
}

/// Where a part showed before a change.
#[derive(Clone, Copy, Debug)]
struct Was {
	/// Its box as drawn (window px), a travel under way included.
	rect:  Rect,
	/// How many levels behind a folded front it stood (0: none).
	depth: u8,
}

/// Where a surface's parts showed before a change ([`before`]).
#[derive(Debug)]
pub(super) struct Before(HashMap<Part, Was>);

/// What a change brought ([`super::apply`] fills it), for [`settle`].
#[derive(Debug, Default)]
pub(super) struct Cue {
	/// The cards it mounted.
	pub cards:   Vec<Key>,
	/// The stacks it mounted.
	pub stacks:  Vec<Group>,
	/// The stacks it unfolded (true) or folded.
	pub toggled: Vec<(Group, bool)>,
	/// Keys go to a terminal: newcomers only fade in, nothing travels.
	pub quiet:   bool,
}

/// How many levels behind a folded front a card stands: `at` its place in
/// the stack, `plate` whether it is an edge there. The stylesheet draws two.
const fn depth(plate: bool, at: usize) -> u8 {
	match (plate, at) {
		(false, _) => 0,
		(true, 0 | 1) => 1,
		(true, _) => 2,
	}
}

/// Whether showing `next` changes what surface `shelf` lays out.
pub(super) fn changes(app: &Tern, shelf: Shelf, next: &Shape) -> bool {
	surface(app, shelf).motion.shape != *next
}

/// Whether anything still leaves surface `shelf` (the stage stays shown for
/// it).
pub(super) fn leaving(app: &Tern, shelf: Shelf) -> bool {
	let layer = surface(app, shelf).motion.ghosts;
	app.ui.contains(layer) && !app.ui.children(layer).is_empty()
}

/// Cards `keys` of surface `shelf` are put off by hand (×, ⌫, a swipe):
/// leaving with the next change, they slide off to the right.
pub(super) fn put_off(app: &mut Tern, shelf: Shelf, keys: &[Key]) {
	surface_mut(app, shelf).motion.off.extend_from_slice(keys);
}

/// Start travels at what was actually shown. Don't lay out pending changes
/// to the window just to measure a tree we're about to rearrange.
pub(super) fn before(app: &mut Tern, shelf: Shelf) -> Before {
	let sf = surface(app, shelf);
	let was =
		sf.cards
			.iter()
			.map(|(&k, c)| (Part::Card(k), c.root, depth(c.plate, c.spot.1)))
			.chain(sf.stacks.iter().flat_map(|st| {
				[(Part::Head(st.group), st.head, 0), (Part::Stack(st.group), st.root, 0)]
			}))
			.chain(sf.more.map(|n| (Part::More, n, 0)))
			.map(|(part, node, depth)| (part, Was { rect: app.ui.rect_now(node).raw(), depth }))
			.collect();
	for anim in std::mem::take(&mut surface_mut(app, shelf).motion.flights) {
		app.ui.anim_cancel(anim);
	}
	Before(was)
}

/// Takes the stacks and cards `next` no longer holds out of surface `shelf`
/// and has them leave where they showed (`was`): a whole stack as one, a
/// card of a stack that stays alone; a card that stood behind a folded
/// front just goes.
pub(super) fn lift(app: &mut Tern, shelf: Shelf, next: &Shape, Before(was): &Before) {
	let sf = surface_mut(app, shelf);
	// `apply` placed every surviving stack and updated every live card's
	// spot. Check that one slot, not the whole plan, for each key.
	let mut stacks: Vec<_> = sf.stacks.drain(next.len()..).map(|st| (st, true)).collect();
	let cards: Vec<_> = sf
		.cards
		.extract_if(|key, c| {
			let (si, ci) = c.spot;
			next.get(si).and_then(|(_, _, keys)| keys.get(ci)) != Some(key)
		})
		.collect();
	for (key, card) in cards {
		let later = surface(app, shelf).motion.off.contains(&key)
			|| app
				.needs
				.model
				.item(key)
				.is_some_and(|i| i.later || i.snoozed.is_some());
		let parent = app.ui.parent(card.root);
		if let Some((_, all_later)) = stacks.iter_mut().find(|(st, _)| Some(st.cards) == parent) {
			*all_later &= later;
			continue;
		}
		match was.get(&Part::Card(key)) {
			Some(w) if !card.plate => ghost(app, shelf, card.root, w.rect, later),
			_ => drop_node(app, card.root),
		}
	}
	for (stack, later) in stacks {
		match was.get(&Part::Stack(stack.group)) {
			Some(w) if !app.ui.children(stack.cards).is_empty() => {
				ghost(app, shelf, stack.root, w.rect, later)
			},
			_ => drop_node(app, stack.root),
		}
	}
}

/// Removes `node` at once.
fn drop_node(app: &mut Tern, node: NodeId) {
	if app.ui.contains(node) {
		app.ui.remove(node);
	}
}

/// Lifts `node` onto surface `shelf`'s ghost layer where it showed (`at`,
/// window px) and has it leave there (`later`: sliding off), removed once
/// its exit played. The stage, left empty, hides with its last ghost.
fn ghost(app: &mut Tern, shelf: Shelf, node: NodeId, at: Rect, later: bool) {
	let sf = surface(app, shelf);
	let (layer, root, list) = (sf.motion.ghosts, sf.root, sf.list);
	let stage = shelf != Shelf::Center;
	let ui = &mut app.ui;
	if !ui.contains(node) {
		return;
	}
	if !ui.contains(layer) || at.w <= 0.0 || at.h <= 0.0 {
		ui.remove(node);
		return;
	}
	// The same layout as `at`, even when several ghosts leave together.
	let origin = ui.rect_now(layer).raw();
	let zoom = Zoom::new(ui.node(layer).style().computed.zoom());
	// Lifted, not detached: what plays on it (a hand's offset fading, the
	// answered line) goes on where it was.
	ui.lift(node);
	ui.append(layer, node);
	ui.style(node)
		.set(P::Position, Keyword::Absolute)
		.set(P::Left, zoom.local(at.x - origin.x))
		.set(P::Top, zoom.local(at.y - origin.y))
		.set(P::Width, zoom.local(at.w))
		.clear(P::Transform);
	ui.add_class(node, "tn-nd-ghost");
	ui.toggle_class(node, "later", later);
	kit::leave(ui, node, move |ui| {
		ui.remove(node);
		if stage && ui.children(list).is_empty() && ui.children(layer).is_empty() {
			ui.set_attr(root, "hidden", true);
		}
	});
}

/// One card's travel.
#[derive(Clone, Copy, Debug)]
struct Travel {
	/// The card.
	node:   NodeId,
	/// Where it showed (window px).
	from:   Rect,
	/// Where it rests now, as drawn.
	to:     Rect,
	/// Its box as laid out, before its own transform.
	layout: Rect,
	/// How far it leaned back and leans now (deg).
	lean:   (f64, f64),
	/// How long it waits before setting off (ms).
	delay:  f64,
	/// It is new: it fades in on the way.
	came:   bool,
}

/// After surface `shelf` changed to lay out `shape`: every part travels from
/// where it showed (`before`; `None`: the shape stayed, nothing moves) to
/// where it rests, and what `cue` says came arrives.
pub(super) fn settle(
	app: &mut Tern,
	shelf: Shelf,
	before: Option<Before>,
	cue: &Cue,
	shape: Shape,
) {
	let m = &mut surface_mut(app, shelf).motion;
	m.shape = shape;
	// What was put off by hand left with this change, or stays (the Center).
	m.off.clear();
	let seeded = std::mem::replace(&mut m.seeded, true);
	let Some(Before(was)) = before else {
		return;
	};
	if !seeded {
		return;
	}
	let sf = surface(app, shelf);
	let (root, more) = (sf.root, sf.more);
	// Each stack: its group, root, header and cards' holder.
	let stacks: Vec<(Group, NodeId, NodeId, NodeId)> = sf
		.stacks
		.iter()
		.map(|st| (st.group, st.root, st.head, st.cards))
		.collect();
	// Each card: its key, root, group, place in its stack and whether it is
	// an edge there.
	let cards: Vec<(Key, NodeId, Group, usize, bool)> = sf
		.cards
		.iter()
		.filter_map(|(&k, c)| Some((k, c.root, sf.shown.get(c.spot.0)?.group, c.spot.1, c.plate)))
		.collect();
	let fresh = |g: Group| cue.stacks.contains(&g);
	if cue.quiet && !(cue.cards.is_empty() && cue.stacks.is_empty()) {
		let ui = &mut app.ui;
		for &(group, node, ..) in &stacks {
			if fresh(group) {
				fade(ui, node);
			}
		}
		for &(key, node, group, ..) in &cards {
			if cue.cards.contains(&key) && !fresh(group) {
				fade(ui, node);
			}
		}
		return;
	}
	// Resolve the new layout once, read every place, then start the travels.
	let zoom = app.ui.current_zoom(root);
	let tilt = tilt(app, root);
	let mut travels = Vec::with_capacity(cards.len());
	for &(key, node, group, at, plate) in &cards {
		// A new stack's cards arrive with it.
		if fresh(group) {
			continue;
		}
		let to = app.ui.rect_now(node).raw();
		let layout = match stacks.iter().find(|s| s.0 == group) {
			Some(s) if plate => app.ui.rect_now(s.3).raw(),
			_ => to,
		};
		let lean = tilt * f64::from(depth(plate, at));
		let (from, leaned, came) = match was.get(&Part::Card(key)) {
			Some(w) if w.rect.w > 0.0 => (w.rect, tilt * f64::from(w.depth), false),
			// A newcomer: out from under the front, or in from the right.
			_ if plate => (Rect::new(to.x, to.y - TUCK * zoom, to.w, to.h), lean, true),
			_ => (Rect::new(to.x + ARRIVE * zoom, to.y, to.w, to.h), lean, true),
		};
		let delay = cue
			.toggled
			.iter()
			.find(|t| t.0 == group)
			.map_or(0.0, |&(_, open)| {
				let count = cards.iter().filter(|c| c.2 == group).count();
				let step = if open {
					at
				} else {
					count.saturating_sub(at + 1)
				};
				STAGGER * f64::from(u8::try_from(step.min(STAGGER_MAX)).unwrap_or(0))
			});
		travels.push(Travel { node, from, to, layout, lean: (leaned, lean), delay, came });
	}
	// The headers that stay and the pill slide with the cards.
	let mut slides = Vec::new();
	let stays = stacks
		.iter()
		.filter(|s| !app.ui.is_exiting(s.2))
		.map(|s| (Part::Head(s.0), s.2))
		.chain(more.map(|n| (Part::More, n)));
	for (part, node) in stays {
		let Some(from) = was.get(&part).map(|w| w.rect).filter(|r| r.h > 0.0) else {
			continue;
		};
		let to = app.ui.rect_now(node).raw();
		if to.h > 0.0 {
			slides.push((node, from, to));
		}
	}
	let (duration, bounce) = if cue.toggled.is_empty() {
		GLIDE
	} else {
		UNFOLD
	};
	let spring = SpringParams::from_duration(duration, bounce);
	let ui = &mut app.ui;
	let mut flights = Vec::with_capacity(travels.len() + slides.len());
	for t in &travels {
		flights.extend(travel(ui, t, spring, zoom));
		if t.came {
			fade(ui, t.node);
		}
	}
	for (node, from, to) in slides {
		flights.extend(slide(ui, node, from, to, spring, zoom));
	}
	for &(group, node, ..) in &stacks {
		if fresh(group) {
			flights.push(arrive(ui, node, spring));
			fade(ui, node);
		}
	}
	surface_mut(app, shelf).motion.flights.extend(flights);
}

/// How far back a card leans a level behind a folded front (deg): the
/// stylesheet's `--nd-tilt` on surface root `root`.
fn tilt(app: &Tern, root: NodeId) -> f64 {
	app.ui
		.node(root)
		.style()
		.computed
		.var_value("--nd-tilt")
		.and_then(|v| v.trim().strip_suffix("deg")?.trim().parse().ok())
		.unwrap_or(0.0)
}

/// Has a card travel on `spring` from where it showed to where it rests:
/// by its bottom edge's middle and its width (the edge a folded stack shows
/// of it), scaled evenly, leaning as it goes. `transform` alone, about the
/// bottom edge's middle as the stylesheet sets it; `zoom` turns window px
/// into the card's own. `None` when it shows where it rests.
fn travel(ui: &mut Document, t: &Travel, spring: SpringParams, zoom: f32) -> Option<AnimId> {
	let mid = |r: Rect| f64::from(r.x) + f64::from(r.w) / 2.0;
	let foot = |r: Rect| f64::from(r.y) + f64::from(r.h);
	let (x0, x1, y0, y1) = (mid(t.from), mid(t.to), foot(t.from), foot(t.to));
	let (w0, w1) = (f64::from(t.from.w), f64::from(t.to.w));
	let (lean0, lean1) = t.lean;
	let near = |a: f64, b: f64| (a - b).abs() < 0.5;
	if t.layout.w <= 0.0
		|| (near(x0, x1) && near(y0, y1) && near(w0, w1) && (lean0 - lean1).abs() < 0.01)
	{
		return None;
	}
	let zoom = f64::from(zoom).max(0.01);
	let (lx, ly, lw) = (mid(t.layout), foot(t.layout), f64::from(t.layout.w));
	let flat = lean0.abs() < 0.01 && lean1.abs() < 0.01;
	let (keys, ms) = spring_frames(spring.k, spring.c, |x, _, _| {
		let at = |a: f64, b: f64| (b - a).mul_add(x, a);
		let translate = Transform::translate((at(x0, x1) - lx) / zoom, (at(y0, y1) - ly) / zoom);
		let scale = Transform::scale((at(w0, w1) / lw).max(0.01) as f32);
		if flat {
			return Keyframe::new().set(P::Transform, [translate, scale]);
		}
		let lean = Transform::rotate_x(at(lean0, lean1) as f32);
		Keyframe::new().set(P::Transform, [translate, scale, lean])
	});
	let timing = Timing {
		duration: ms,
		delay: t.delay,
		easing: TimingFunction::Linear,
		fill: Fill::Backwards,
		..Timing::default()
	};
	Some(ui.animate(t.node, keys, timing))
}

/// Has `node`, resting at `to`, slide there from `from` (window px) on
/// `spring`; `None` when it didn't move.
fn slide(
	ui: &mut Document,
	node: NodeId,
	from: Rect,
	to: Rect,
	spring: SpringParams,
	zoom: f32,
) -> Option<AnimId> {
	let zoom = f64::from(zoom).max(0.01);
	let (dx, dy) = (f64::from(from.x - to.x) / zoom, f64::from(from.y - to.y) / zoom);
	if dx.abs() < 0.5 && dy.abs() < 0.5 {
		return None;
	}
	let (keys, ms) = spring_frames(spring.k, spring.c, |x, _, _| {
		Keyframe::new().set(P::Transform, Transform::translate(dx * (1.0 - x), dy * (1.0 - x)))
	});
	Some(ui.animate(node, keys, timing(ms, TimingFunction::Linear, Fill::Backwards)))
}

/// Has a new stack slide in from the right on `spring`.
fn arrive(ui: &mut Document, node: NodeId, spring: SpringParams) -> AnimId {
	let (keys, ms) = spring_frames(spring.k, spring.c, |x, _, _| {
		Keyframe::new().set(P::Transform, Transform::translate(f64::from(ARRIVE) * (1.0 - x), 0.0))
	});
	ui.animate(node, keys, timing(ms, TimingFunction::Linear, Fill::Backwards))
}

/// Fades a newcomer in, to whatever opacity it rests at.
fn fade(ui: &mut Document, node: NodeId) {
	let keys = vec![Keyframe::new().at(0.0).set(P::Opacity, 0.0_f32), Keyframe::new().at(1.0)];
	ui.animate(node, keys, timing(FADE_MS, OUT, Fill::Backwards));
}

/// Shows or hides a group's header `head` on surface `shelf` as its stack
/// unfolds (`open`) or folds. It fades in a beat after the cards set off
/// and fades out where it stood (`--leave`); at once for a stack just
/// mounted (`fresh`) or a surface showing its first cards.
pub(super) fn head(app: &mut Tern, shelf: Shelf, head: NodeId, open: bool, fresh: bool) {
	let moving = !fresh && surface(app, shelf).motion.seeded;
	let ui = &mut app.ui;
	match (open, moving) {
		(true, _) => {
			ui.cancel_exit(head);
			ui.set_attr(head, "hidden", false);
		},
		(false, true) => kit::leave(ui, head, move |ui| ui.set_attr(head, "hidden", true)),
		(false, false) => {
			ui.cancel_exit(head);
			ui.set_attr(head, "hidden", true);
		},
	}
	if open && moving {
		let keys = vec![
			Keyframe::new()
				.set(P::Opacity, 0.0_f32)
				.set(P::Transform, Transform::translate_y(-6.0)),
			Keyframe::new()
				.set(P::Opacity, 1.0_f32)
				.set(P::Transform, Transform::translate_y(0.0)),
		];
		let timing = Timing {
			duration: HEAD_MS,
			delay: HEAD_DELAY,
			easing: OUT,
			fill: Fill::Backwards,
			..Timing::default()
		};
		let anim = ui.animate(head, keys, timing);
		surface_mut(app, shelf).motion.flights.push(anim);
	}
}

/// Bumps the count `count` on a folded front's icon: a card joined its
/// stack.
pub(super) fn bump(ui: &mut Document, count: NodeId) {
	let keys = vec![
		Keyframe::new()
			.set(P::Transform, Transform::scale(1.0))
			.ease(OUT),
		Keyframe::new()
			.at(0.4)
			.set(P::Transform, Transform::scale(1.18))
			.ease(TimingFunction::CubicBezier(0.2, 0.7, 0.2, 1.0)),
		Keyframe::new().set(P::Transform, Transform::scale(1.0)),
	];
	ui.animate(count, keys, timing(BUMP_MS, TimingFunction::Linear, Fill::None));
}
