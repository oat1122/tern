//! The bar over text selected in a chat (`styles/reply-bar.css`): Reply puts
//! the selection into the chat's composer as a quote to answer under
//! ([`composer::reply`]), Copy copies it.
//!
//! It opens when the mouse lets go of a new selection the composer can quote
//! ([`composer::reply_quote`]), above the text, or below it or over its top
//! where the pane has no room there. It follows the text while the agent
//! writes on, and closes on a press or scroll outside it, on Escape and on
//! any other key. A finger's selection has the edit menu instead
//! ([`super::term_select`]).

use stencil_i18n::tr;
use stencil_kit::{Popover, PopoverAnchor, PopoverDismiss, PopoverFocus, PopoverHandle};
use stencil_ui::{
	Document, EventKind, Key, NodeId, PointerButton, PxRect, Sheet,
	gfx::{Rect, Vec2},
	input::{Selection, selection_rects},
	placement::Side,
	sheet,
	top_layer::KeyScope,
	ui,
};
use tern_icons::Icon;

use super::{
	Tern, composer,
	reactive::{self, Change, Phase, Reaction},
};

const SHEET: Sheet = sheet!("../../styles/reply-bar.css");
/// The bar's sheet host.
const HOST: &str = "tn-reply-bar";
/// The room the bar takes above its anchor, at the default font size: its
/// height in the sheet and the popover's gap on both sides.
const ROOM: f32 = 36.0 + 2.0 * 4.0;
/// How far (px) a press may move and still be a click.
const SLOP: f32 = 4.0;

/// The window's bar, kept on the body.
#[derive(Default)]
struct Bar {
	open:  Option<Open>,
	/// What was selected when the mouse went down, and where it did.
	press: Option<(Option<Selection>, Vec2)>,
}

/// The bar while it shows.
#[derive(Clone, Copy)]
struct Open {
	pane:   u64,
	handle: PopoverHandle,
	anchor: Rect,
}

#[derive(Clone, Copy)]
enum Action {
	Reply,
	Copy,
}

struct Follow;

impl Reaction for Follow {
	type Props = ();

	const PHASE: Phase = Phase::Overlays;
	const SCREENS: bool = true;

	fn react(app: &mut Tern, _: NodeId, _: &(), _: Change) {
		follow(app);
	}
}

pub(super) fn install(app: &mut Tern) {
	let body = app.ui.body();
	app.ui.set_state(body, Bar::default());
	reactive::install::<Follow>(&mut app.ui, body, ());
	app.ui
		.on_capture(body, EventKind::PointerDown, move |doc, ev| {
			let selected = doc.input().selection();
			if let Some(bar) = doc.state_mut::<Bar>(body) {
				bar.press = Some((selected, Vec2::new(ev.x, ev.y)));
			}
		});
	app.ui
		.on_capture(body, EventKind::PointerUp, move |doc, ev| {
			let press = doc.state_mut::<Bar>(body).and_then(|bar| bar.press.take());
			if ev.button != PointerButton::Primary || doc.direct(ev.pointer) {
				return;
			}
			let selected = doc.input().selection();
			let Some((before, at)) = press else {
				return;
			};
			// A click that left the selection alone (a button that keeps it)
			// doesn't bring back a bar the user closed.
			let moved = (ev.x - at.x).abs().max((ev.y - at.y).abs()) > SLOP;
			if selected.is_none_or(|s| s.anchor == s.focus) || (before == selected && !moved) {
				return;
			}
			super::defer_tracked(doc, show);
		});
	app.ui.on_capture(body, EventKind::KeyDown, move |doc, ev| {
		let keeps = match ev.key {
			// Escape reaches it as the top layer.
			Some(Key::Escape) | None => true,
			Some(Key::Other(code)) => code.is_modifier(),
			Some(_) => false,
		};
		if !keeps {
			close(doc);
		}
	});
}

/// Opens the bar over the focused pane's selection, if its composer can quote
/// it.
fn show(app: &mut Tern) {
	close(&mut app.ui);
	if super::phone::on(app) {
		return;
	}
	let Some(pane) = app.session.focus_id() else {
		return;
	};
	let Some(anchor) = anchor(app, pane) else {
		return;
	};
	let body = app.ui.body();
	let handle = Popover::new()
		.anchor(PopoverAnchor::Rect(PxRect::new(anchor)))
		.prefer(Side::Above)
		.dismiss(PopoverDismiss::Light { invoker: None })
		.focus(PopoverFocus::Keep)
		.role("toolbar", tr!("core.menus.reply_with_selection"))
		.open_window_with(&mut app.ui, move |doc| {
			if let Some(bar) = doc.state_mut::<Bar>(body) {
				bar.open = None;
			}
		});
	let ui = &mut app.ui;
	ui.add_class(handle.root, HOST);
	// A press on it keeps the keyboard and the selection where they are.
	ui.set_attr(handle.root, "data-preserve-focus", "");
	ui.set_layer_key_scope(handle.root, KeyScope::Back);
	ui.attach_component_sheets(handle.root, HOST, &[SHEET]);
	ui.on_action::<Action>(handle.root, |doc, action| {
		let action = *action;
		super::defer(doc, move |app| act(app, action));
		true
	});
	ui!(retain ui, handle.root =>
		<button class="btn quiet" on:click={Action::Reply}><i:text-quote/>{tr!("core.reply_bar.reply")}</button>
	);
	ui!(retain ui, handle.root =>
		<button class="btn quiet" on:click={Action::Copy}><i:copy/>{tr!("core.menus.copy")}</button>
	);
	if let Some(bar) = ui.state_mut::<Bar>(body) {
		bar.open = Some(Open { pane, handle, anchor });
	}
}

fn act(app: &mut Tern, action: Action) {
	let Some(Open { pane, .. }) = open(&app.ui) else {
		return;
	};
	match action {
		Action::Reply => {
			let quoted = composer::reply_quote(app, pane);
			close(&mut app.ui);
			if let Some(quoted) = quoted {
				app.ui.clear_selection();
				composer::reply(app, pane, &quoted);
			}
		},
		Action::Copy => {
			super::keys::copy(app, pane);
			close(&mut app.ui);
		},
	}
}

/// Keeps the open bar at its text; closes it when that is gone or out of
/// sight.
fn follow(app: &mut Tern) {
	let Some(Open { pane, handle, anchor: was }) = open(&app.ui) else {
		return;
	};
	let here = (app.session.focus_id() == Some(pane))
		.then(|| anchor(app, pane))
		.flatten();
	let Some(at) = here else {
		close(&mut app.ui);
		return;
	};
	if at == was {
		return;
	}
	handle.reposition(&mut app.ui, PopoverAnchor::Rect(PxRect::new(at)));
	let body = app.ui.body();
	if let Some(open) = app
		.ui
		.state_mut::<Bar>(body)
		.and_then(|bar| bar.open.as_mut())
	{
		open.anchor = at;
	}
}

fn open(doc: &Document) -> Option<Open> {
	doc.state::<Bar>(doc.body())?.open
}

fn close(doc: &mut Document) {
	let body = doc.body();
	if let Some(open) = doc.state_mut::<Bar>(body).and_then(|bar| bar.open.take()) {
		open.handle.close(doc);
	}
}

/// The line the bar sits on for pane `id`'s selection; `None` when there is
/// nothing to quote or none of it is in sight.
fn anchor(app: &mut Tern, id: u64) -> Option<Rect> {
	composer::reply_quote(app, id)?;
	let root = app.stage.pane_root(id)?;
	let dock = app.stage.grid(&app.ui, id)?.dock();
	// Measuring the pane also lays out what changed, for the selection's boxes.
	let pane = app.ui.rect(root).raw();
	let dock = app.ui.rect(dock).raw();
	let bottom = if dock.is_empty() {
		pane.bottom()
	} else {
		dock.y.clamp(pane.y, pane.bottom())
	};
	let area = Rect::new(pane.x, pane.y, pane.w, bottom - pane.y);
	line(&selection_rects(&app.ui), area, ROOM * super::zoom::factor(app))
}

/// Where a bar that takes `room` above its anchor goes for text at `rects`
/// seen through `area`: on the text's top, else far enough under it to clear
/// it, else over the top of the text.
fn line(rects: &[Rect], area: Rect, room: f32) -> Option<Rect> {
	let mut seen = rects
		.iter()
		.map(|r| r.intersect(&area))
		.filter(|r| !r.is_empty());
	let first = seen.next()?;
	let (mut top, mut bottom) = (first, first.bottom());
	for r in seen {
		bottom = bottom.max(r.bottom());
		if r.y < top.y {
			top = r;
		}
	}
	let y = if top.y - area.y >= room {
		top.y
	} else if area.bottom() - bottom >= room {
		bottom + room
	} else {
		area.y + room
	};
	Some(Rect::new(top.x, y, top.w, 0.0))
}

#[cfg(test)]
mod tests {
	use super::*;

	const AREA: Rect = Rect::new(100.0, 40.0, 600.0, 500.0);

	/// The top of a 44px bar for text from `top` to `bottom`.
	fn bar(top: f32, bottom: f32) -> Option<f32> {
		let text = [Rect::new(300.0, top, 200.0, 20.0), Rect::new(120.0, bottom - 20.0, 500.0, 20.0)];
		line(&text, AREA, 44.0).map(|at| at.y - 44.0)
	}

	#[test]
	fn the_bar_stays_in_its_pane_and_off_the_text_where_there_is_room() {
		assert_eq!(bar(200.0, 260.0), Some(156.0), "above the text");
		assert_eq!(bar(50.0, 110.0), Some(110.0), "below text at the pane's top");
		assert_eq!(bar(-900.0, 900.0), None, "both ends out of sight");
		assert_eq!(bar(45.0, 535.0), Some(40.0), "in the pane when the text fills it");
	}

	#[test]
	fn the_bar_starts_where_the_first_line_in_sight_does() {
		let text = [Rect::new(300.0, 10.0, 200.0, 20.0), Rect::new(120.0, 300.0, 500.0, 20.0)];
		assert_eq!(line(&text, AREA, 44.0), Some(Rect::new(120.0, 300.0, 500.0, 0.0)));
	}
}
