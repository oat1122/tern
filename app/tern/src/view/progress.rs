//! How far the work under way is, as a small ring where the work is: at the
//! head of an agent team's tabs ([`Head`]), and on the tab of a chat of one
//! agent that keeps a to-do list.
//!
//! A ring has a piece for each step: done, at work, in trouble; one still to
//! do is a gap. It turns while a lead plans and there is no step yet, and its
//! track takes the warning's color while the job waits for the user. That is
//! all it does: what needs the user comes to the middle of the window by
//! itself ([`crate::needs`]), and a job that is merely done says so where it
//! ran.
//!
//! [`look`] reads the jobs once a render, before the tab lists and the
//! needs-you cards draw from them.

use stencil_hash::{HashMap, HashSet};
use stencil_term::{
	status::State,
	surface::{EpochId, SurfaceId},
};
use stencil_ui::{Document, NodeId, PatchChild, Tag, ui};

use super::{
	Tern,
	park::{self, Plan, Step},
};
use crate::{
	plugins::ops::agents::chat,
	session::{Pane, Session, Tab, team_room::TeamTabs},
	team::{Phase as TeamPhase, Task, TaskState, Team},
};

/// More steps than this are no pieces of their own in a ring: it shows shares.
const PIECES: usize = 14;
/// The space between two pieces of a ring, in degrees.
const GAP: f32 = 24.0;

/// One step of a job, as its piece of the ring shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Piece {
	Done,
	Trouble,
	Now,
	Waits,
}

impl Piece {
	const fn class(self) -> &'static str {
		match self {
			Self::Done => "good",
			Self::Trouble => "odd",
			Self::Now => "now",
			Self::Waits => "",
		}
	}
}

/// How far a job is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Ring {
	pub steps:   Vec<Piece>,
	/// It waits for the user, or a check failed.
	pub trouble: bool,
	/// Its lead plans it: there are no steps yet.
	pub plans:   bool,
}

impl Ring {
	/// How many steps are done, and how many there are; `None` before there
	/// are any.
	pub fn count(&self) -> Option<(usize, usize)> {
		let done = self.steps.iter().filter(|&&s| s == Piece::Done).count();
		(!self.steps.is_empty()).then_some((done, self.steps.len()))
	}
}

/// What stands before the tabs of an agent team, in their frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Head {
	pub group: TeamTabs,
	/// The team's name: the start of its goal.
	pub name:  String,
	pub ring:  Ring,
}

/// The to-do list of a chat, as of the last look.
#[derive(Default)]
struct Read {
	/// The chat's document then.
	stamp: Option<(SurfaceId, EpochId)>,
	plan:  Option<Plan>,
}

/// The jobs under way, as of the last look.
#[derive(Default)]
pub struct Jobs {
	chats: HashMap<u64, Read>,
	/// The rings of the chats that work through a list.
	lists: HashMap<u64, Ring>,
	heads: Vec<Head>,
	/// The rings of the teams, by number.
	teams: HashMap<u64, Ring>,
}

impl Jobs {
	/// The heads of the frames around teams' tabs in session `space`.
	pub(super) fn heads(&self, space: u64) -> impl Iterator<Item = &Head> {
		self
			.heads
			.iter()
			.filter(move |head| head.group.space == space)
	}

	/// The frame tab `tab` is in.
	pub(super) fn head_of(&self, tab: u64) -> Option<&Head> {
		self
			.heads
			.iter()
			.find(|head| head.group.tabs.contains(&tab))
	}

	/// The ring on `tab` itself: of the team led there or of a chat in it, one
	/// in trouble first. None in a team's frame, whose head has it.
	pub(super) fn on_tab(&self, session: &Session, tab: &Tab) -> Option<&Ring> {
		if self.head_of(tab.id).is_some() {
			return None;
		}
		let led = |team: &&Team| tab.holds(team.members[0].pane);
		let teams = session.teams.iter().filter(led);
		let teams = teams.filter_map(|team| self.teams.get(&team.id));
		let blocks = tab.blocks();
		let lists = blocks.iter().filter_map(|pane| self.lists.get(pane));
		let mut rings: Vec<&Ring> = teams.chain(lists).collect();
		rings.sort_by_key(|ring| !ring.trouble);
		rings.first().copied()
	}
}

/// Reads the jobs, for this render's tab lists and needs-you cards. Whether a
/// ring or a frame changed.
pub(super) fn look(app: &mut Tern) -> bool {
	let mut jobs = std::mem::take(&mut app.progress);
	let session = &app.session;
	jobs.chats.retain(|&id, _| session.pane(id).is_some());
	let mut asks = HashSet::default();
	let mut lists = HashMap::default();
	for pane in &session.panes {
		if session.team_of(pane.id).is_some_and(Team::live) {
			continue;
		}
		if let Some(plan) = plan_of(pane, &mut jobs.chats) {
			asks.insert(pane.id);
			lists.extend(of_chat(pane, plan).map(|ring| (pane.id, ring)));
		}
	}
	let live = session.teams.iter().filter(|team| team.live());
	let teams: HashMap<u64, Ring> = live.map(|team| (team.id, of_team(team))).collect();
	let heads = session.team_tabs().into_iter().filter_map(|group| {
		let team = session.team(group.team)?;
		Some(Head { name: short(&team.goal), ring: teams.get(&team.id)?.clone(), group })
	});
	let heads: Vec<Head> = heads.collect();
	let changed = lists != jobs.lists || teams != jobs.teams || heads != jobs.heads;
	app.needs.model.lists = asks;
	app.progress = Jobs { chats: jobs.chats, lists, heads, teams };
	changed
}

/// The start of a goal, for a name: its first line up to where it explains.
pub(super) fn short(goal: &str) -> String {
	let line = goal.lines().next().unwrap_or_default().trim();
	let end = [" (", ": ", " - ", ", ", ". "]
		.iter()
		.filter_map(|stop| line.find(stop))
		.filter(|&at| at > 0)
		.min();
	line[..end.unwrap_or(line.len())].to_owned()
}

/// How far `team` is.
fn of_team(team: &Team) -> Ring {
	let steps: Vec<Piece> = team.tasks.iter().map(piece).collect();
	let trouble = team.calls_user().is_some() || steps.contains(&Piece::Trouble);
	let plans = steps.is_empty() && !trouble && team.phase == TeamPhase::Planning;
	Ring { steps, trouble, plans }
}

/// The piece `task` is of its team's ring.
fn piece(task: &Task) -> Piece {
	match task.state {
		TaskState::Done => Piece::Done,
		TaskState::Blocked => Piece::Trouble,
		TaskState::Working if failed(task).is_some() => Piece::Trouble,
		TaskState::Working | TaskState::Review => Piece::Now,
		TaskState::Proposed | TaskState::Todo => Piece::Waits,
	}
}

/// The command that failed when `task` was checked last.
pub(super) fn failed(task: &Task) -> Option<&str> {
	let last = task.checks.last().filter(|check| check.code != 0)?;
	Some(last.cmd.lines().next().unwrap_or_default())
}

/// The to-do list of the agent in `pane`; `None` without one or an empty one.
fn plan_of<'a>(pane: &Pane, chats: &'a mut HashMap<u64, Read>) -> Option<&'a Plan> {
	let stamp = pane.with_agent_summary(|summary| summary.chat_doc)??;
	let read = chats.entry(pane.id).or_default();
	if read.stamp != Some(stamp) {
		let surface = chat(pane)?;
		read.stamp = Some((surface.key(), surface.doc().epoch()));
		read.plan = park::todos(surface.doc());
	}
	read.plan.as_ref().filter(|plan| !plan.steps.is_empty())
}

/// How far the agent in `pane` is with `plan`; `None` while it rests.
fn of_chat(pane: &Pane, plan: &Plan) -> Option<Ring> {
	let state = pane.state();
	let trouble = state.is_some_and(|state| matches!(state, State::Blocked | State::Error));
	if !trouble && !pane.working() {
		return None;
	}
	let steps = plan.steps.iter().map(|step| match step {
		Step::Done => Piece::Done,
		Step::Now if trouble => Piece::Trouble,
		Step::Now => Piece::Now,
		Step::Todo => Piece::Waits,
	});
	Some(Ring { steps: steps.collect(), trouble, plans: false })
}

/// A [`Ring`], drawn (`.tn-dial`, `styles/tab-group.css`).
pub(super) struct Dial<'a>(pub &'a Ring);

impl PatchChild for Dial<'_> {
	fn patch_child(self, doc: &mut Document, old: Option<NodeId>) -> Option<NodeId> {
		let Self(ring) = self;
		let node = old.unwrap_or_else(|| doc.create(Tag::Span));
		ui!(patch doc, node =>
			<span class="tn-dial" class:odd={ring.trouble} class:plans={ring.plans} aria-hidden="true">
				<svg viewBox="0 0 28 28">
					<circle class="tn-dial-t" cx="14" cy="14" r="11"/>
					if ring.plans {
						<path class="now" d={arc(0.0, 90.0)}/>
					}
					for (i, (kind, line)) in pieces(&ring.steps).into_iter().enumerate(), key = i {
						<path class={kind.class()} d={line}/>
					}
				</svg>
			</span>
		);
		Some(node)
	}
}

/// The pieces of a ring for `steps`, clockwise from the top: what each shows,
/// and its line in a box of 28. Too many to tell apart are shares instead.
fn pieces(steps: &[Piece]) -> Vec<(Piece, String)> {
	let mut parts: Vec<(Piece, usize)> = Vec::new();
	if steps.len() > PIECES {
		for kind in [Piece::Done, Piece::Trouble, Piece::Now, Piece::Waits] {
			let many = steps.iter().filter(|&&step| step == kind).count();
			if many > 0 {
				parts.push((kind, many));
			}
		}
	} else {
		parts.extend(steps.iter().map(|&step| (step, 1)));
	}
	let whole = 360.0 / steps.len().max(1) as f32;
	let single = parts.len() == 1;
	let mut from = 0;
	let drawn = parts.into_iter().map(|(kind, many)| {
		let (start, end) = (from as f32 * whole, (from + many) as f32 * whole);
		from += many;
		let line = if single {
			// An arc from a point to itself would be none.
			format!("{} {}", arc(0.0, 180.0), arc(180.0, 360.0))
		} else {
			let gap = GAP.min((end - start) / 2.0) / 2.0;
			arc(start + gap, end - gap)
		};
		(kind, line)
	});
	drawn.filter(|(kind, _)| *kind != Piece::Waits).collect()
}

/// The line along the ring between two angles, in degrees from the top.
fn arc(start: f32, end: f32) -> String {
	let at = |angle: f32| {
		let (sin, cos) = angle.to_radians().sin_cos();
		(11.0f32.mul_add(sin, 14.0), 11.0f32.mul_add(-cos, 14.0))
	};
	let ((x, y), (to_x, to_y)) = (at(start), at(end));
	let large = u8::from(end - start > 180.0);
	format!("M{x:.2} {y:.2}A11 11 0 {large} 1 {to_x:.2} {to_y:.2}")
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_ring_has_a_piece_for_each_step_and_shares_for_many() {
		use Piece::{Done, Now, Waits};
		let kinds = |steps: &[Piece]| -> Vec<Piece> {
			pieces(steps).into_iter().map(|(kind, _)| kind).collect()
		};
		assert_eq!(kinds(&[Done, Done, Now, Waits]), [Done, Done, Now]);
		let mut many = vec![Done; 12];
		many.extend([Now, Waits, Waits, Waits]);
		assert_eq!(kinds(&many), [Done, Now]);
		let (_, whole) = &pieces(&[Done])[0];
		assert_eq!(whole.matches('A').count(), 2, "one step is a whole ring: {whole}");
	}

	#[test]
	fn a_team_goes_by_the_start_of_its_goal() {
		assert_eq!(short("เว็บ lenamiu (หน้าแรก, ภาพ)\nรายละเอียด"), "เว็บ lenamiu");
		assert_eq!(short("Fix the login: it fails on iOS"), "Fix the login");
		assert_eq!(short("(all of it)"), "(all of it)");
	}
}
