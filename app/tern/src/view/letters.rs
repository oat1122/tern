//! Letters between agents (`styles/letters.css`): when one writes to another,
//! an envelope flies from its block to the other's and says there who wrote.
//! A block in another tab gets it at that tab.
//!
//! They come from agent chats, which tell which session a sent message went to
//! ([`crate::session::shell_events::SENT_VAR`]), and from the Agent team: a
//! task handed out, work handed in for review, a review sent back, a message
//! ([`crate::team::Team::letters`]).

use stencil_kit::motion::{Keyframe, timing};
use stencil_math::Vec2;
use stencil_ui::{
	NodeId, Sheet, Tag,
	anim::Fill,
	css::{Property, TimingFunction, Transform},
	sheet,
	top_layer::{InputTrap, LayerTier},
	ui,
};
use tern_icons::Icon;

use super::{
	Tern,
	reactive::{self, Change, Phase, Reaction},
	vtabs,
};

const SHEET: Sheet = sheet!("../../styles/letters.css");
/// How long an envelope flies (ms); letters.css times its landing by it.
const FLIGHT_MS: f64 = 720.0;
/// How long it stays in all (ms): the flight, then the note who wrote.
const STAY_MS: f64 = 3200.0;
/// How near the window's edges it may come: half an envelope and some.
const MARGIN: f32 = 20.0;
/// Half the widest note (letters.css).
const NOTE: f32 = 152.0;
/// Points of the arc; the motion between them is straight.
const STEPS: u8 = 24;

struct View;

impl Reaction for View {
	type Props = ();

	const PHASE: Phase = Phase::Effects;

	fn react(app: &mut Tern, _: NodeId, _: &(), _: Change) {
		for (from, to) in app.session.take_letters() {
			fly(app, from, to);
		}
	}
}

/// Follows the letters while `owner` (the tab bar) lives.
pub(super) fn install(app: &mut Tern, owner: NodeId) {
	reactive::install::<View>(&mut app.ui, owner, ());
}

/// Flies an envelope from block `from` to block `to`, unless neither shows or
/// both stand behind the same tab.
fn fly(app: &mut Tern, from: u64, to: u64) {
	// In the open team room it goes from robot to robot, and the chat there
	// says what it is.
	let seats = super::team::seat(app, from).zip(super::team::seat(app, to));
	let (start, end, at_tab) = if let Some((start, end)) = seats {
		(start, end, false)
	} else if let (Some((start, _)), Some((end, at_tab))) = (spot(app, from), spot(app, to)) {
		(start, end, at_tab)
	} else {
		return;
	};
	// A side bar that is tucked away holds its tabs beyond the edge.
	let view = app.ui.viewport;
	let inside = |p: Vec2| {
		Vec2::new(p.x.min(view.w - MARGIN).max(MARGIN), p.y.min(view.h - MARGIN).max(MARGIN))
	};
	let (start, end) = (inside(start), inside(end));
	if start.distance(end) < 1.0 {
		return;
	}
	let member = app.session.team.as_ref().and_then(|team| {
		let sender = team.members.iter().find(|m| m.pane == from)?;
		Some(sender.name.clone())
	});
	let Some(name) = member.or_else(|| app.session.pane(from).map(|pane| pane.label())) else {
		return;
	};
	let sign = app.session.pane(from).and_then(crate::session::Pane::sign);
	let note = NOTE * super::zoom::factor(app);
	let (left, right) = (end.x < note, end.x > view.w - note);
	let ui = &mut app.ui;
	let start = if ui.reduced_motion { end } else { start };
	let body = ui.body();
	// An element of its own: several may be under way at once.
	let root = ui.create(Tag::Div);
	ui.append(body, root);
	ui!(patch ui, root =>
		<div class="tn-letter" class:below={at_tab} class:start={left} class:end={right && !left} aria-hidden="true">
			<i class="tn-letter-e"/>
			if seats.is_none() {
				<span class="tn-letter-n">
					if let Some(sign) = sign {
						<i:{sign.icon()}/>
					}
					<span>{stencil_i18n::tr!("stage.letters.from", name = name.as_str())}</span>
				</span>
			}
		</div>
	);
	ui.attach_component_sheets(root, "tn-letter", &[SHEET]);
	ui.show_top_layer(root, LayerTier::Tooltip, InputTrap::None);
	let keys = arc(start, end)
		.map(|p| Keyframe::new().set(Property::Transform, Transform::translate(p.x, p.y)))
		.collect();
	ui.animate(root, keys, timing(FLIGHT_MS, TimingFunction::EASE_IN_OUT, Fill::Both));
	ui.after_for(root, STAY_MS, move |doc| {
		doc.hide_top_layer(root);
		doc.remove(root);
	});
}

/// Where block `pane` is met: its middle while it shows (another may cover its
/// tab whole), else the middle of its tab (`true`).
fn spot(app: &mut Tern, pane: u64) -> Option<(Vec2, bool)> {
	let index = app.session.tab_of(pane)?;
	let middle = |app: &mut Tern, node| {
		let rect = app.ui.rect(node).raw();
		(rect.w > 0.0 && rect.h > 0.0)
			.then(|| Vec2::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0))
	};
	if index == app.session.nav.active
		&& let Some(root) = app.stage.pane_root(pane)
		&& let Some(at) = middle(app, root)
	{
		return Some((at, false));
	}
	let tab = app.session.tabs[index].id;
	let mut nodes = vtabs::tab_nodes(app).into_iter();
	let (_, node) = nodes.find(|&(id, _)| id == tab)?;
	Some((middle(app, node)?, true))
}

/// Points along the arc from `start` to `end`, rising over the straight line
/// by a fifth of its length.
fn arc(start: Vec2, end: Vec2) -> impl Iterator<Item = Vec2> {
	let rise = (start.distance(end) / 5.0).clamp(24.0, 140.0);
	let over = (start + end) / 2.0 - Vec2::new(0.0, rise * 2.0);
	(0..=STEPS).map(move |i| {
		let t = f32::from(i) / f32::from(STEPS);
		start.lerp(over, t).lerp(over.lerp(end, t), t)
	})
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{
		session::Session,
		settings::Settings,
		team::{Role, Team},
	};

	#[test]
	fn letters_sent_at_once_fly_side_by_side() {
		let mut session = Session::new(Settings::default(), std::env::temp_dir(), true);
		for _ in 0..2 {
			session.new_tab();
		}
		let panes: Vec<u64> = session.tabs.iter().map(|tab| tab.focus).collect();
		let team = Team::new("ship it".into(), vec![
			(panes[0], "Lead".into(), Role::Lead),
			(panes[1], "Builder".into(), Role::Builder),
			(panes[2], "Reviewer".into(), Role::Reviewer),
		]);
		session.team = team.ok();
		let mut app = Tern::new(session);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		app.ui.update(16.0);
		let team = app.session.team.as_mut().expect("a team");
		team.letters = vec![(panes[0], panes[1]), (panes[0], panes[2])];
		app.render();
		let flying = app.ui.query_all_in(app.ui.root(), ".tn-letter-e");
		assert_eq!(flying.expect("a selector").len(), 2);
	}

	#[test]
	fn an_envelope_leaves_the_sender_rises_and_lands_on_the_other() {
		let (start, end) = (Vec2::new(100.0, 400.0), Vec2::new(900.0, 420.0));
		let points: Vec<Vec2> = arc(start, end).collect();
		assert_eq!((points[0], points[points.len() - 1]), (start, end));
		let top = points.iter().fold(f32::MAX, |top, p| top.min(p.y));
		assert!((250.0..300.0).contains(&top), "{top}");
	}
}
