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
	/// Gives new `team`, whose lead has its block, a number no other has and
	/// opens its blocks: the room beside the lead, and the others, running
	/// `commands` in the lead's folder, in one tab right after it, out of sight.
	/// The team the lead had before, which ended, leaves its room to this one.
	/// The keyboard stays where it is.
	pub(super) fn arrange_team(
		&mut self,
		team: &mut Team,
		commands: impl IntoIterator<Item = String>,
	) {
		while self.team(team.id).is_some() {
			team.id += 1;
		}
		let lead = team.members[0].pane;
		let host = hosts::host_of(lead);
		let dir = self
			.pane(lead)
			.map_or_else(|| self.start_dir(), |pane| self.inherited_dir(pane));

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

		let mut last = None;
		for (member, command) in team.members[1..].iter_mut().zip(commands) {
			let pane = self.add_pane_on(host, dir.clone(), Some(command), None, None);
			member.pane = pane;
			if let Some(beside) = last {
				let (place, split) = (self.placement(beside), self.id_on(host));
				if let Some(at) = self.tab_of(beside) {
					self.tabs[at].root.place(place, pane, split);
				}
			} else {
				let goal = team.goal.lines().next().unwrap_or_default();
				let goal: String = goal.chars().take(NAMED).collect();
				self.tab_after(lead, pane, Some(stencil_i18n::tr!("stage.team.tab", goal = goal)));
			}
			last = Some(pane);
		}
		// Last, so that a window whose only tab held it keeps a tab.
		for room in away {
			self.close_pane(room);
		}
		self.touch();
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

	/// How far the team led from `tab` is, while it is at work
	/// ([`Team::done_of`]).
	pub fn tab_progress(&self, tab: &Tab) -> Option<(usize, usize)> {
		let at = |pane| self.tab_of(pane).and_then(|at| self.tabs.get(at));
		let led = |team: &&Team| at(team.members[0].pane).is_some_and(|its| its.id == tab.id);
		let mut teams = self.teams.iter().filter(|team| team.live());
		teams.find(led)?.done_of()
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
		let Some(beside) = beside else {
			self.place_tab(self.space, room);
			return room;
		};
		let leaf = self.leaf_under(beside);
		if self.indivisible(leaf) {
			self.tab_after(beside, room, None);
		} else if let Some(at) = self.tab_of(leaf) {
			let split = self.id_on(host);
			let tab = &mut self.tabs[at];
			tab.root.insert(leaf, room, split, Dir::Right);
			tab.zoomed = false;
		}
		self.touch();
		room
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
