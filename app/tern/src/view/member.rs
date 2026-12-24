//! The name plate over the chat of an agent team's member (`.mb`,
//! `styles/member.css`): what it is called, its part, which agent it is and
//! how hard that thinks, then what it does now or waits for, and the
//! subagents it runs. The lead's chat has one too. It is there while the team
//! works; after that its members' chats are chats as any other.
//!
//! A member other than the lead gets its work from the team, so its composer
//! stays away until the user presses the plate's button or types at the chat
//! ([`seat`], [`typed`]): the first key opens it, ↵ alone sends nothing the
//! user doesn't see ([`take_enter`]). What the agent asks the user shows
//! either way.
//!
//! The subagents are what the chat's own document says of them
//! ([`discover`]), read again only once it changed ([`Subagents`]). A press
//! on one shows what it did in the chat. The team's room lists the same under
//! each member's desk ([`Branches`]).

use jiff::Timestamp;
use stencil_hash::HashMap;
use stencil_i18n::tr;
use stencil_term::{Key as TermKey, Mods};
use stencil_termview::Sending;
use stencil_ui::{
	Document, Event, Key, KeyPress, Modifiers, NodeId, PatchChild, Sheet, Tag, TimerId, sheet, ui,
};
use tern_icons::Icon;
use tern_surface::Seat;

use super::{
	Tern, tabcard, team,
	workplane::{
		ring::discover::{self, Found, Stamp},
		xp,
	},
};
use crate::{
	program::Program,
	session::Session,
	team::{Member, Phase, Role, Task, TaskState, Team},
};

const SHEET: Sheet = sheet!("../../styles/member.css");
/// The rows of subagents a list shows at most.
const ROWS: usize = 6;
/// How many of those are for ones that ended.
const ENDED: usize = 3;

/// How the chat in block `pane` stands in its window.
pub(super) fn seat(session: &Session, pane: u64) -> Seat {
	let Some(team) = session.team_of(pane).filter(|team| team.live()) else {
		return Seat::None;
	};
	let writes = session.pane(pane).is_some_and(|pane| pane.agent.writes);
	if writes || team.member_of(pane) == Some(0) {
		Seat::Plate
	} else {
		Seat::Sealed
	}
}

/// What `member` is there for.
fn role_of(member: &Member) -> String {
	if !member.part.is_empty() {
		return team::there_for(member);
	}
	let role = match member.role {
		Role::Lead => tr!("stage.team.lead_name"),
		Role::Builder => tr!("stage.team.builder"),
		Role::Reviewer => tr!("stage.team.reviewer_name"),
	};
	role.into_owned()
}

/// What a member does, or waits for.
enum Doing<'a> {
	/// Its program ended.
	Left,
	/// Its plan is used up until then, and nobody can go on for it.
	Spent(Timestamp),
	/// It works on the plan.
	Plans,
	/// It asked the user something.
	Asks,
	/// The lead has no plan yet.
	WaitsPlan,
	/// The user has to approve the plan.
	WaitsApproval,
	/// It reads what someone wrote to it.
	Reads,
	/// It works on a task.
	Works(&'a Task),
	/// It checks a task.
	Checks(&'a Task),
	/// Its task cannot go on without the user.
	Stuck(&'a Task),
	/// The team is paused.
	Paused,
	/// A task of its own is still to come.
	WaitsTurn(&'a Task),
	/// Another looks at its work.
	InReview(&'a Task),
	/// It has nothing to do yet, or no more.
	Rests,
	/// It leads the others.
	Leads,
	/// The others work.
	WaitsCrew,
}

/// What member `at` of `team` does.
fn doing(team: &Team, at: usize) -> Doing<'_> {
	let member = &team.members[at];
	let with = |state: TaskState| {
		let its = |task: &&Task| task.state == state && task.owner == at;
		team.tasks.iter().find(its)
	};
	let checked = || {
		team
			.tasks
			.iter()
			.find(|task| task.state == TaskState::Review)
	};
	let planning = team.phase == Phase::Planning && !team.ready;
	let lead = member.role == Role::Lead;
	if member.gone {
		return Doing::Left;
	}
	if let Some(until) = team.rests_until(at) {
		return Doing::Spent(until);
	}
	if team.answers(at) {
		return Doing::Reads;
	}
	if lead && planning {
		return if team.at_work(at) {
			Doing::Plans
		} else {
			Doing::Asks
		};
	}
	if let Some(task) = with(TaskState::Blocked) {
		return Doing::Stuck(task);
	}
	if team.phase == Phase::Paused {
		return Doing::Paused;
	}
	if let Some(task) = with(TaskState::Working) {
		return Doing::Works(task);
	}
	if member.role == Role::Reviewer
		&& let Some(task) = checked()
	{
		return Doing::Checks(task);
	}
	if planning {
		return Doing::WaitsPlan;
	}
	if team.awaits_approval() {
		return Doing::WaitsApproval;
	}
	if lead {
		return if team.at_work(at) {
			Doing::Leads
		} else {
			Doing::WaitsCrew
		};
	}
	if let Some(task) = with(TaskState::Todo) {
		return Doing::WaitsTurn(task);
	}
	with(TaskState::Review).map_or(Doing::Rests, Doing::InReview)
}

impl Doing<'_> {
	/// It in words.
	fn words(&self) -> String {
		let about = |what: String, task: &Task| {
			let title = task.text.lines().next().unwrap_or_default();
			format!("{what} · {title}")
		};
		let plain = match *self {
			Self::Works(task) => return about(tr!("stage.team.works_on", task = task.id), task),
			Self::Checks(task) => return about(tr!("stage.team.checks", task = task.id), task),
			Self::Stuck(task) => return about(tr!("stage.member.stuck", task = task.id), task),
			Self::WaitsTurn(task) => return about(tr!("stage.member.turn", task = task.id), task),
			Self::InReview(task) => return about(tr!("stage.member.review", task = task.id), task),
			Self::Spent(until) => {
				let when = team::jobs::moment(until, &team::jobs::now());
				return tr!("stage.team.plan_back", when = when.as_str());
			},
			Self::Left => tr!("stage.team.closed"),
			Self::Plans => tr!("stage.team.plans"),
			Self::Asks => tr!("stage.team.waits_for_you"),
			Self::WaitsPlan => tr!("stage.member.plan"),
			Self::WaitsApproval => tr!("stage.member.approval"),
			Self::Reads => tr!("stage.team.answers"),
			Self::Paused => tr!("stage.team.paused"),
			Self::Rests => tr!("stage.team.waits"),
			Self::Leads => tr!("stage.member.leads"),
			Self::WaitsCrew => tr!("stage.member.crew"),
		};
		plain.into_owned()
	}

	/// How it shows: at work, in need of the user, or neither.
	const fn tone(&self) -> &'static str {
		match self {
			Self::Plans | Self::Reads | Self::Works(_) | Self::Checks(_) | Self::Leads => "on",
			Self::Asks | Self::WaitsApproval | Self::Stuck(_) | Self::Spent(_) => "ask",
			_ => "rest",
		}
	}
}

/// Who does what in `team`, and since when: for the card of its tabs' head.
pub(super) fn crew(session: &Session, team: &Team) -> Vec<tabcard::Doing> {
	let members = team.members.iter().enumerate();
	members
		.filter(|(_, member)| member.is_in())
		.map(|(at, member)| {
			let block = session.pane(member.pane);
			let does = doing(team, at);
			tabcard::Doing {
				icon:  block.map_or(Icon::Users, |block| Program::of(block).icon()),
				who:   team::part_of(session, member.pane).unwrap_or_else(|| member.name.clone()),
				what:  does.words(),
				since: match does {
					Doing::Works(task) | Doing::Checks(task) => Some(task.moved),
					_ => None,
				},
			}
		})
		.collect()
}

// ------------------------------------------------------------ subagents

/// What the documents of chats say of the subagents they run, each read again
/// only once it changed.
#[derive(Default)]
pub struct Subagents {
	read: HashMap<u64, Read>,
}

struct Read {
	stamp: Stamp,
	/// When (document ms): what a subagent at work has run counts on from
	/// there.
	at:    f64,
	found: Vec<Found>,
}

/// One subagent in a list.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Sub {
	id:   String,
	/// Its row in the chat, where that shows what it did when asked.
	row:  Option<String>,
	/// What it was asked, else what it is called.
	what: String,
	/// `on` while it runs, else how it ended.
	how:  &'static str,
	/// How long it ran, or has run.
	time: String,
}

/// A list of subagents: those that run, the last few that ended, and how many
/// more there are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Branches {
	pane: u64,
	rows: Vec<Sub>,
	more: usize,
	/// Whether it hangs under a desk, where a hover says what is cut there.
	desk: bool,
}

impl Subagents {
	/// The subagents the agent in block `pane` runs, at `now` (document ms).
	pub(super) fn of(&mut self, session: &Session, pane: u64, now: f64) -> Branches {
		let term = session.pane(pane).and_then(|pane| pane.term.as_ref());
		let Some(surface) = term.and_then(|term| term.screen().surfaces().live()) else {
			self.read.remove(&pane);
			return Branches::default();
		};
		let stamp = discover::stamp(surface.key(), surface.doc());
		let read = match self.read.get(&pane) {
			Some(read) if read.stamp == stamp => read,
			_ => {
				let mut found = discover::discover(surface.doc());
				#[expect(clippy::cast_precision_loss, reason = "ms of this age")]
				let wall = stencil_time::clock::now().as_millisecond() as f64;
				let before = self
					.read
					.get(&pane)
					.map(|read| (&*read.found, now - read.at));
				catch_up(&mut found, wall, before);
				let read = Read { stamp, at: now, found };
				self.read.insert(pane, read);
				&self.read[&pane]
			},
		};
		branches(pane, &read.found, now - read.at)
	}

	/// Forgets the chats that are gone.
	pub(super) fn retain(&mut self, session: &Session) {
		self.read.retain(|&pane, _| session.pane(pane).is_some());
	}
}

/// Brings what each of `found` at work has run up to `wall`, the time of day in
/// ms: a chat says it once, when the row is drawn. Counts from its start where
/// that is known, and at least on from the read `before`, so many ms ago (the
/// clock of the machine it runs on may be ahead).
fn catch_up(found: &mut [Found], wall: f64, before: Option<(&[Found], f64)>) {
	for sub in found.iter_mut().filter(|sub| sub.live()) {
		let read = before.and_then(|(before, ago)| {
			let was = before.iter().find(|was| was.id == sub.id && was.live())?;
			Some(was.ms? + ago)
		});
		let since = sub.at.map(|at| wall - at);
		sub.ms = sub.ms.into_iter().chain(since).chain(read).reduce(f64::max);
	}
}

/// The list of `found`, the subagents of block `pane`, `since` ms after its
/// chat said so.
fn branches(pane: u64, found: &[Found], since: f64) -> Branches {
	let (on, ended): (Vec<&Found>, Vec<&Found>) = found.iter().partition(|sub| sub.live());
	let last = ended.len().min(ENDED).min(ROWS.saturating_sub(on.len()));
	let shown = on.iter().take(ROWS).chain(ended.iter().rev().take(last));
	let rows: Vec<Sub> = shown
		.map(|sub| Sub {
			id:   sub.id.clone(),
			row:  sub.shows.then(|| sub.node.clone()),
			what: asked(sub).to_owned(),
			how:  match sub.status.as_str() {
				_ if sub.live() => "on",
				"done" => "done",
				"failed" => "failed",
				_ => "ended",
			},
			time: sub
				.ms
				.map_or_default(|ms| lasted(if sub.live() { ms + since } else { ms })),
		})
		.collect();
	Branches { pane, more: found.len() - rows.len(), rows, desk: false }
}

/// What `sub` was asked, on one line; without it, what it is called.
fn asked(sub: &Found) -> &str {
	let whole = sub.assignment.as_deref().unwrap_or_default();
	let first = whole.lines().map(str::trim).find(|line| !line.is_empty());
	Some(sub.task.as_str())
		.filter(|task| !task.is_empty())
		.or(first)
		.unwrap_or(&sub.name)
}

/// `ms` in its largest unit: `42s`, `3m`.
fn lasted(ms: f64) -> String {
	#[expect(clippy::cast_possible_truncation, reason = "seconds of a run")]
	let secs = (ms.max(0.0) / 1000.0) as i64;
	if secs < 60 {
		tr!("stage.workplane_ring.seconds", value = secs)
	} else {
		stencil_time::ago(secs, 0, stencil_time::Format::COMPACT)
	}
}

impl Branches {
	/// The list as it hangs under a desk of the team's room.
	pub(super) fn at_desk(self) -> Self {
		Self { desk: true, ..self }
	}

	/// Whether one of them runs, so that its time goes on.
	fn runs(&self) -> bool {
		self.rows.iter().any(|sub| sub.how == "on")
	}
}

impl PatchChild for &Branches {
	fn patch_child(self, doc: &mut Document, old: Option<NodeId>) -> Option<NodeId> {
		let pane = self.pane;
		let node = old.unwrap_or_else(|| {
			let node = doc.create(Tag::Div);
			doc.attach_component_sheets(node, "tn-member", &[SHEET]);
			node
		});
		let word = |how: &str| match how {
			"on" => tr!("stage.workplane_ring.working"),
			"done" => tr!("stage.team.done"),
			"failed" => tr!("stage.deck.failed"),
			_ => tr!("stage.workplane_ring.stopped"),
		};
		ui!(patch doc, node =>
			<div class="mb-subs" class:desk={self.desk} class:off={self.rows.is_empty()}>
				for sub in &self.rows, key = sub.id.clone() {
					<button class={format!("mb-sub {}", sub.how)}
						title={self.desk.then(|| format!("{} · {}", sub.what, sub.time))}
						aria-label={format!("{}, {}, {}", sub.what, word(sub.how), sub.time)}
						on:click={{
							let sub = sub.clone();
							move |doc: &mut Document, ev: &mut Event| {
								ev.stop();
								let sub = sub.clone();
								super::defer(doc, move |app| show(app, pane, &sub));
							}
						}}>
						<span class="mb-sub-i">
							if sub.how == "on" { <i class="mb-dot"/> }
							else if sub.how == "done" { <i:check/> }
							else { <i:x/> }
						</span>
						<span class="mb-sub-n">{sub.what.as_str()}</span>
						<span class="mb-sub-t">{sub.time.as_str()}</span>
					</button>
				}
				if self.more > 0 {
					<span class="mb-more">{tr!("stage.member.more", count = self.more)}</span>
				}
			</div>
		);
		Some(node)
	}
}

/// Shows what `sub` did, in the chat of block `pane` that runs it.
fn show(app: &mut Tern, pane: u64, sub: &Sub) {
	app.session.focus(pane);
	app.render();
	let Some(row) = &sub.row else {
		xp::show_agent(app, pane, &sub.id);
		return;
	};
	let Tern { session, stage, .. } = app;
	let term = session.pane(pane).and_then(|pane| pane.term.as_ref());
	let view = term.and_then(|term| stage.surfaces_only_mut(pane)?.live_mut(term));
	if let Some(view) = view {
		view.menu_chosen(row, None, "agent.show");
		app.render();
	}
}

// ------------------------------------------------------------ the plate

/// What a plate says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Facts {
	icon:   Icon,
	name:   String,
	/// Its part, when its name does not say it.
	role:   Option<String>,
	/// Which agent it is and how hard that thinks.
	runs:   String,
	does:   String,
	tone:   &'static str,
	/// The team whose room has the answer to what it waits for.
	room:   Option<u64>,
	/// Whether its composer shows; `None` for the lead, whose always does.
	writes: Option<bool>,
	subs:   Branches,
	locale: u64,
}

/// What the plate of block `pane` says; `None` without one.
pub(super) fn facts(
	session: &Session,
	subagents: &mut Subagents,
	pane: u64,
	now: f64,
) -> Option<Facts> {
	let team = session.team_of(pane).filter(|team| team.live())?;
	let at = team.member_of(pane)?;
	let (member, block) = (&team.members[at], session.pane(pane)?);
	let name = team::part_of(session, pane)?;
	let role = Some(role_of(member)).filter(|role| !name.starts_with(role));
	let (agent, how) = team::runs_as(block, member).unwrap_or_default();
	let runs: Vec<String> = [Some(agent), how].into_iter().flatten().collect();
	let does = doing(team, at);
	// The plan is the lead's to have approved; the others only wait for it.
	let tone = match does {
		Doing::WaitsApproval if at > 0 => "rest",
		_ => does.tone(),
	};
	Some(Facts {
		icon: Program::of(block).icon(),
		name,
		role,
		runs: runs.join(" · "),
		does: does.words(),
		tone,
		room: matches!(does, Doing::Stuck(_)).then_some(team.id),
		writes: (at > 0).then_some(block.agent.writes),
		subs: subagents.of(session, pane, now),
		locale: stencil_i18n::revision(),
	})
}

/// The plate of one block.
#[derive(Default)]
pub(super) struct Plate {
	root:  Option<NodeId>,
	shown: Option<Facts>,
	/// Goes on to the next second while a subagent runs.
	timer: Option<TimerId>,
}

impl Plate {
	/// Shows `facts` over what `body`, the body of block `pane`, holds; `None`
	/// takes the plate away.
	pub(super) fn sync(
		&mut self,
		doc: &mut Document,
		body: NodeId,
		pane: u64,
		facts: Option<Facts>,
	) {
		if self.shown == facts {
			return;
		}
		doc.toggle_class(body, "plated", facts.is_some());
		self.shown = facts;
		let Some(facts) = &self.shown else {
			if let Some(root) = self.root.take() {
				doc.remove(root);
			}
			self.timer = None;
			return;
		};
		let root = *self.root.get_or_insert_with(|| {
			let root = doc.create(Tag::Header);
			let first = doc.children(body).first().copied();
			doc.insert_before(body, root, first);
			doc.attach_component_sheets(root, "tn-member", &[SHEET]);
			root
		});
		ui!(patch doc, root =>
			<header class="mb">
				<div class="mb-top">
					<span class="mb-i" aria-hidden="true"><Icon props={facts.icon}/></span>
					<span class="mb-n">{facts.name.as_str()}</span>
					if let Some(role) = &facts.role {
						<span class="mb-r">{role.as_str()}</span>
					}
					<span class="mb-a">{facts.runs.as_str()}</span>
					if let Some(writes) = facts.writes {
						<button class="btn sm quiet mb-w"
							on:click={move |doc, _| super::defer(doc, move |app| write(app, pane, !writes))}>
							{if writes { tr!("stage.member.hide") } else { tr!("stage.member.write") }}
						</button>
					}
				</div>
				<div class={format!("mb-now {}", facts.tone)}>
					<span class="mb-does">{facts.does.as_str()}</span>
					if let Some(room) = facts.room {
						<button class="btn sm" on:click={move |doc, _| super::defer(doc, move |app| team::go(app, room))}>
							{tr!("stage.team.open_team")}
						</button>
					}
				</div>
				{&facts.subs}
			</header>
		);
		let runs = facts.subs.runs();
		if let Some(timer) = self.timer.take() {
			doc.cancel_timer_for(root, timer);
		}
		if runs {
			self.timer = Some(doc.after_for(root, 1000.0, |doc| super::defer(doc, Tern::render)));
		}
	}

	/// Whether it shows.
	pub(super) const fn on(&self) -> bool {
		self.shown.is_some()
	}
}

/// Shows or hides the composer of the member in block `pane`.
fn write(app: &mut Tern, pane: u64, on: bool) {
	if let Some(block) = app.session.pane_mut(pane) {
		block.agent.writes = on;
	}
	app.session.focus(pane);
	app.render();
	super::stage::focus_grid(app);
}

// ------------------------------------------------------------ keys

/// Whether what the user types in block `pane` would go into a composer that
/// is out of sight.
fn sealed(app: &Tern, pane: u64) -> bool {
	if seat(&app.session, pane) != Seat::Sealed {
		return false;
	}
	let term = app.session.pane(pane).and_then(|pane| pane.term.as_ref());
	let view = term
		.zip(app.stage.surfaces(pane))
		.and_then(|(term, views)| Some((views.live(term)?, term.screen().surfaces().live()?)));
	view.is_some_and(|(view, surface)| view.sealed(&app.ui, surface))
}

/// Whether `press` is ↵ alone.
pub(super) fn enter(press: &KeyPress) -> bool {
	press.key == Key::Enter && press.mods == Modifiers::default()
}

/// Whether ↵ would send a draft the user doesn't see.
pub(super) fn holds_enter(app: &Tern) -> bool {
	app.session.focus_id().is_some_and(|pane| sealed(app, pane))
}

/// Takes ↵ where it would send a draft the user doesn't see: it opens the
/// composer instead.
pub(super) fn take_enter(app: &mut Tern, press: &KeyPress) -> bool {
	let plain = enter(press);
	let Some(pane) = app
		.session
		.focus_id()
		.filter(|&pane| plain && sealed(app, pane))
	else {
		return false;
	};
	write(app, pane, true);
	true
}

/// The user typed `input` at block `pane`: a composer that was out of sight
/// comes up with it.
pub(super) fn typed(app: &mut Tern, pane: u64, input: Sending<'_>) {
	let writes = match input {
		Sending::Text(text) | Sending::Paste(text) => !text.is_empty(),
		Sending::Key(key, mods, _) => {
			let edits = matches!(
				key,
				TermKey::Char(_) | TermKey::None | TermKey::Backspace | TermKey::Up | TermKey::Down
			);
			edits && !mods.intersects(Mods::CTRL | Mods::ALT | Mods::META | Mods::SUPER)
		},
	};
	if writes && sealed(app, pane) {
		write(app, pane, true);
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::team::Act;

	#[test]
	fn a_plate_says_what_its_member_waits_for() {
		let members = [("Lead", Role::Lead), ("Ann", Role::Builder), ("Reviewer", Role::Reviewer)];
		let members = members.into_iter().zip(1..);
		let mut team = Team::new(
			"ship it".into(),
			members
				.map(|((name, role), pane)| (pane, name.to_owned(), role))
				.collect(),
		)
		.expect("a team");
		assert!(matches!(doing(&team, 1), Doing::WaitsPlan));

		let add =
			Act::Add { to: "Ann".into(), files: Vec::new(), text: "the menu\nin two rows".into() };
		team.act(1, add).expect("the lead adds");
		team.act(1, Act::Ready).expect("a plan");
		assert!(matches!(doing(&team, 1), Doing::WaitsApproval));

		team.approve_plan();
		let first = |doing: Doing<'_>| {
			let words = doing.words();
			(words.contains("the menu") && !words.contains("two rows"), doing.tone())
		};
		assert_eq!(first(doing(&team, 1)), (true, "on"), "it works on the task, in one line");
		team
			.act(2, Act::Block { task: 1, note: "which menu?".into() })
			.expect("it is stuck");
		assert_eq!(first(doing(&team, 1)), (true, "ask"));
	}

	#[test]
	fn a_list_of_subagents_keeps_those_at_work() {
		let sub = |id: usize, status: &str, ms: f64| Found {
			id: format!("s{id}"),
			task: format!("job {id}"),
			status: status.into(),
			ms: Some(ms),
			..Found::default()
		};
		let mut found: Vec<Found> = (0..5).map(|id| sub(id, "done", 9000.0)).collect();
		found.extend((5..9).map(|id| sub(id, "running", 60_000.0)));
		let list = branches(1, &found, 60_000.0);
		let ids: Vec<&str> = list.rows.iter().map(|row| row.id.as_str()).collect();
		assert_eq!(ids, ["s5", "s6", "s7", "s8", "s4", "s3"], "then the last that ended");
		assert_eq!(list.more, 3);
		assert!(list.rows[0].time.contains('2'), "its time goes on: {}", list.rows[0].time);
		assert!(list.rows[4].time.contains('9'), "that of one that ended stands");
	}

	#[test]
	fn the_time_of_a_subagent_goes_on_when_its_chat_is_read_again() {
		let sub = |id: &str, status: &str, at: Option<f64>| Found {
			id: id.into(),
			status: status.into(),
			ms: Some(100.0),
			at,
			..Found::default()
		};
		let mut found = vec![
			sub("dated", "running", Some(1_000.0)),
			sub("seen", "running", Some(9_000.0)),
			sub("ended", "done", None),
		];
		let before = [sub("seen", "running", None), sub("ended", "running", None)];
		catch_up(&mut found, 6_000.0, Some((&before, 2_000.0)));
		let ran: Vec<f64> = found.iter().filter_map(|sub| sub.ms).collect();
		assert_eq!(ran, [5_000.0, 2_100.0, 100.0]);
	}
}
