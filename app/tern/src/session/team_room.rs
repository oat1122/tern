//! Where an agent team ([`crate::team`]) sits among the blocks: its room
//! beside the lead, and the other members in one tab of their own after it.
//!
//! The room is a block without a program and keeps nothing but the number of
//! its team, which the published structure records so it comes back. What it
//! shows is that team of the window (`view::team`), so closing it ends nothing
//! at work, and [`Session::show_room`] opens it again.

use super::{Body, Pane, Session, Tab, hosts};
use crate::{layout::Dir, team::Team};

/// What the room calls itself where no language is chosen (`tern ls`).
pub const TITLE: &str = "Team room";
/// The most characters of a goal the members' tab is named by.
const NAMED: usize = 60;

/// The tabs of one agent team that stand side by side
/// ([`Session::team_tabs`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamTabs {
	/// The team's number.
	pub team:  u64,
	/// The session they are in.
	pub space: u64,
	/// The tabs' ids, in order: two or more.
	pub tabs:  Vec<u64>,
}

/// The goal of `team` as the members' tab is named by it.
fn goal_in_tab(team: &Team) -> String {
	let goal = team.goal.lines().next().unwrap_or_default();
	goal.chars().take(NAMED).collect()
}

impl Pane {
	/// The room of team number `team` in `cwd` (the lead's directory, where a
	/// block opened from it starts).
	pub(super) fn team_block(id: u64, cwd: std::path::PathBuf, team: u64) -> Self {
		Self { body: Body::Team(team), ..Self::new(id, cwd, None) }
	}

	/// The number of the agent team whose room this is.
	pub const fn team(&self) -> Option<u64> {
		match self.body {
			Body::Team(id) => Some(id),
			_ => None,
		}
	}
}

impl Session {
	/// Opens the blocks of new `team`, whose lead has its own: the room beside
	/// the lead, and the others in one tab right after it, out of sight. The
	/// team the lead had before, which ended, leaves its room to this one. The
	/// keyboard stays where it is.
	pub(super) fn arrange_team(&mut self, team: &mut Team) {
		let lead = team.members[0].pane;
		let had = self
			.teams
			.extract_if(.., |team| team.members[0].pane == lead);
		let had: Vec<u64> = had.map(|team| team.id).collect();
		let with_lead = self.tab_of(lead);
		let rooms = self.panes.iter().filter(|pane| {
			let shows = pane.team();
			shows.is_some_and(|id| had.contains(&id))
		});
		let (here, away): (Vec<u64>, Vec<u64>) = rooms
			.map(|pane| pane.id)
			.partition(|&id| with_lead.is_some() && self.tab_of(id) == with_lead);
		if let (Some(&room), Some(at)) = (here.first(), with_lead) {
			self.tabs[at].zoomed = false;
			if let Some(room) = self.pane_mut(room) {
				room.body = Body::Team(team.id);
			}
		} else {
			self.open_room(team.id, Some(lead));
		}

		for at in 1..team.members.len() {
			let command = team.members[at].command.clone();
			self.seat(team, at, command);
		}
		self.lay_out_members(team);
		// Last, so that a window whose only tab held it keeps a tab.
		for room in away {
			self.close_pane(room);
		}
		self.touch();
	}

	/// Opens a block that runs `command` for member `at` of `team`, which has
	/// none: beside the others out of sight, in a tab named by the goal after
	/// the lead's where it is the first; the lead beside the room. The keyboard
	/// stays where it is.
	pub(super) fn seat(&mut self, team: &mut Team, at: usize, command: String) {
		let lead = team.members[0].pane;
		let host = hosts::host_of(lead);
		let pane = self.add_pane_on(host, team.dir.clone(), Some(command), None, None);
		team.members[at].pane = pane;
		let mut others = team.members[1..].iter().rev().map(|member| member.pane);
		let others = others.find(|&id| id != pane && self.tab_of(id).is_some());
		if at == 0 {
			let room = self.room(team.id);
			if let Some(room) = room.filter(|&room| self.tab_of(room).is_some()) {
				self.put_beside(pane, room, Dir::Left);
			} else {
				self.tab_after(others.unwrap_or(pane), pane, None);
			}
		} else if let Some(beside) = others {
			let (place, split) = (self.placement(beside), self.id_on(host));
			if let Some(at) = self.tab_of(beside) {
				self.tabs[at].root.place(place, pane, split);
			}
		} else {
			let name = stencil_i18n::tr!("stage.team.tab", goal = goal_in_tab(team));
			self.tab_after(lead, pane, Some(name));
		}
	}

	/// Lays the members of `team` out in two rows where five or six share a tab
	/// that holds nothing else, so that each keeps a readable width; fewer stay
	/// as they were placed.
	pub(super) fn lay_out_members(&mut self, team: &Team) {
		let others: Vec<u64> = team.there().skip(1).map(|(_, m)| m.pane).collect();
		let tab = others.first().and_then(|&first| self.tab_of(first));
		let Some(tab) = tab.filter(|_| others.len() > 4) else {
			return;
		};
		let root = &mut self.tabs[tab].root;
		let leaves = root.leaves();
		if leaves.len() == others.len() && others.iter().all(|pane| leaves.contains(pane)) {
			root.two_rows();
		}
	}

	/// The block that shows the room of team number `team`.
	pub fn room(&self, team: u64) -> Option<u64> {
		let mut rooms = self.panes.iter().filter(|pane| pane.team() == Some(team));
		rooms
			.find(|pane| self.tab_of(pane.id).is_some() || self.parked(pane.id))
			.map(|pane| pane.id)
	}

	/// Whether the tab shown has the room of team number `team` in it.
	pub fn shows_room(&self, team: u64) -> bool {
		let shown = self.visible();
		let mut rooms = self.panes.iter().filter(|pane| pane.team() == Some(team));
		rooms.any(|room| shown.contains(&room.id))
	}

	/// Goes to the room of team number `team`, opened again beside its lead if
	/// it was closed, or with the lead gone beside the focused block. Its block.
	pub fn show_room(&mut self, team: u64) -> u64 {
		let room = self.room(team).unwrap_or_else(|| {
			let lead = self.team(team).map(|team| team.members[0].pane);
			let beside = lead
				.filter(|&lead| self.tab_of(lead).is_some())
				.or_else(|| self.focus_id());
			self.open_room(team, beside)
		});
		self.focus(room);
		room
	}

	/// The teams at work whose tabs stand side by side, in a frame of their own
	/// in the tab lists: the lead's tab and those next to it that hold another
	/// member or the room. One tab alone is no group, so a team's frame comes
	/// and goes as its tabs are moved, closed or taken to another session.
	pub fn team_tabs(&self) -> Vec<TeamTabs> {
		let mut taken: Vec<u64> = Vec::new();
		let mut groups = Vec::new();
		for team in self.teams.iter().filter(|team| team.live()) {
			let room = self.panes.iter().filter(|p| p.team() == Some(team.id));
			let blocks = team.members.iter().map(|m| m.pane);
			let its: Vec<usize> = blocks
				.chain(room.map(|p| p.id))
				.filter_map(|pane| self.tab_of(pane))
				.filter(|&at| !taken.contains(&self.tabs[at].id))
				.collect();
			let Some(&first) = its.first() else { continue };
			let space = self.tabs[first].space;
			let tabs = self.space_tabs(space);
			let run = tabs
				.split(|at| !its.contains(at))
				.find(|run| run.contains(&first));
			let Some(run) = run.filter(|run| run.len() > 1) else {
				continue;
			};
			let tabs: Vec<u64> = run.iter().map(|&at| self.tabs[at].id).collect();
			taken.extend(&tabs);
			groups.push(TeamTabs { team: team.id, space, tabs });
		}
		groups
	}

	/// How many members have their block in `tab` of `group`, when that is the
	/// tab they were given and it goes by the name it got then ([`Self::seat`]):
	/// in the group's frame, which says the goal, it needs no more. `None` for
	/// the lead's tab and one the user named.
	pub fn crew_in(&self, group: &TeamTabs, tab: &Tab) -> Option<usize> {
		let team = self
			.team(group.team)
			.filter(|_| group.tabs.contains(&tab.id))?;
		let named = tab.name.as_deref()?;
		if tab.holds(team.members[0].pane) || !named.ends_with(&goal_in_tab(team)) {
			return None;
		}
		let crew = team.members[1..].iter();
		let crew = crew.filter(|m| tab.holds(m.pane)).count();
		(crew > 0).then_some(crew)
	}

	/// Where a tab put in at `at` stands clear of a team's frame: after it.
	pub(super) fn clear_of_team(&self, at: usize) -> usize {
		let before = at.checked_sub(1).and_then(|at| self.tabs.get(at));
		let Some(before) = before.map(|tab| tab.id) else {
			return at;
		};
		let groups = self.team_tabs();
		let group = groups.iter().find(|group| group.tabs.contains(&before));
		let last = group.and_then(|group| self.tab_index(*group.tabs.last()?));
		last.map_or(at, |last| last + 1)
	}

	/// Opens the room of team number `team` right of block `beside`, or in a tab
	/// after it when that has its tab to itself ([`Self::indivisible`]); without
	/// one, in a new tab. Only the latter shows it.
	fn open_room(&mut self, team: u64, beside: Option<u64>) -> u64 {
		let beside = beside.filter(|&id| self.tab_of(id).is_some());
		let host = hosts::host_of(beside.unwrap_or(self.space));
		let dir = beside
			.and_then(|id| self.pane(id))
			.map_or_else(|| self.start_dir(), |pane| self.inherited_dir(pane));
		let room = self.id_on(host);
		self.push_pane(Pane::team_block(room, dir, team));
		if let Some(beside) = beside {
			self.put_beside(room, beside, Dir::Right);
		} else {
			self.place_tab(self.space, room);
		}
		self.touch();
		room
	}

	/// Opens the room `team` had when Tern was closed, which did not come back
	/// with the blocks. With its lead gone too, it stands in a tab of its own,
	/// where that is started again ([`Self::seat`]). The keyboard stays where it
	/// is.
	pub(super) fn reopen_room(&mut self, team: &Team) {
		let lead = team.members[0].pane;
		if self.tab_of(lead).is_some() {
			self.open_room(team.id, Some(lead));
			return;
		}
		let room = self.id_on(hosts::host_of(lead));
		self.push_pane(Pane::team_block(room, team.dir.clone(), team.id));
		self.tab_after(room, room, None);
		self.touch();
	}

	/// Puts new block `pane` on side `dir` of block `beside`, or in a tab after
	/// it when that has its tab to itself ([`Self::indivisible`]).
	fn put_beside(&mut self, pane: u64, beside: u64, dir: Dir) {
		let leaf = self.leaf_under(beside);
		if self.indivisible(leaf) {
			self.tab_after(beside, pane, None);
		} else if let Some(at) = self.tab_of(leaf) {
			let split = self.id_on(hosts::host_of(pane));
			let tab = &mut self.tabs[at];
			tab.root.insert(leaf, pane, split, dir);
			tab.zoomed = false;
		}
	}

	/// Puts new block `pane` in a tab called `name` right after the one block
	/// `beside` is in (else after every tab); the tab shown stays shown.
	fn tab_after(&mut self, beside: u64, pane: u64, name: Option<String>) {
		let id = self.id_on(hosts::host_of(pane));
		let Some(at) = self.tab_of(beside) else {
			self.push_tab(Tab { name, ..Tab::alone(id, self.space, pane) });
			return;
		};
		tracing::debug!(id, pane, "tab created");
		self
			.plugin
			.events
			.push(crate::plugins::Event::TabCreated { tab: id });
		let space = self.tabs[at].space;
		self
			.tabs
			.insert(at + 1, Tab { name, ..Tab::alone(id, space, pane) });
		if self.nav.active > at {
			self.nav.active += 1;
		}
	}
}
