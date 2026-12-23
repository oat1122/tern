//! The window's agent teams ([`crate::team`]) over its blocks: starting one
//! ([`super::team_room`] seats it), and handing each agent what it is to hear
//! between its turns. An agent is at work in one team at a time.

use super::{Pane, Session, shell_events::SessionHandle};
use crate::{
	plugins::{cx::agents::state, ops::agents::exited},
	settings::AgentPlacement,
	team::{Act, Role, Team},
};

/// `members`, `(name, role, command)`, before their blocks open.
fn unseated(members: &[(String, Role, String)]) -> impl Iterator<Item = (u64, String, Role)> {
	members
		.iter()
		.map(|(name, role, _)| (0, name.clone(), *role))
}

impl Session {
	/// Team number `id`.
	pub fn team(&self, id: u64) -> Option<&Team> {
		self.teams.iter().find(|team| team.id == id)
	}

	/// Team number `id`.
	pub fn team_mut(&mut self, id: u64) -> Option<&mut Team> {
		self.teams.iter_mut().find(|team| team.id == id)
	}

	/// The team the agent in block `pane` works for: the one still at work, else
	/// the last one that ended.
	pub fn team_of(&self, pane: u64) -> Option<&Team> {
		let own = |team: &&Team| team.member_of(pane).is_some();
		let teams = self.teams.iter().filter(own);
		teams.max_by_key(|team| (team.live(), team.id))
	}

	/// What `tern team` reads in block `pane`: the team it works for, and
	/// outside one every team at work, or the last one that ended. `None`
	/// without a team.
	pub fn team_text(&self, pane: Option<u64>) -> Option<String> {
		if let Some(team) = pane.and_then(|pane| self.team_of(pane)) {
			return Some(team.text(pane));
		}
		let live = self.teams.iter().filter(|team| team.live());
		let live: Vec<String> = live.map(|team| team.text(pane)).collect();
		if live.is_empty() {
			self.teams.last().map(|team| team.text(pane))
		} else {
			Some(live.join("\n"))
		}
	}

	/// Starts a team on `goal` in the folder a new block would open in: a
	/// block per member, `(name, role, command)`, the lead's first, in a tab of
	/// its own beside the team's room, and the others out of sight
	/// ([`Self::arrange_team`]). The keyboard goes to the lead.
	///
	/// # Errors
	/// What [`Team::new`] refuses; no block opens.
	pub fn start_team(
		&mut self,
		goal: String,
		members: Vec<(String, Role, String)>,
	) -> Result<(), &'static str> {
		let mut team = Team::new(goal, unseated(&members).collect())?;
		let dir = self.start_dir();
		let mut commands = members.into_iter().map(|(_, _, command)| command);
		let lead = commands.next().ok_or("a team needs a lead")?;
		team.members[0].pane = self.new_agent(dir, lead, Some(AgentPlacement::NewTab));
		self.arrange_team(&mut team, commands);
		self.focus(team.members[0].pane);
		self.teams.push(team);
		Ok(())
	}

	/// Starts a team on `goal` led by the agent already running in block
	/// `lead`: the team's room opens beside it, and `others` work out of sight
	/// in the lead's folder ([`Self::arrange_team`]). The keyboard stays where
	/// it is. The lead reads its brief as the reply.
	///
	/// # Errors
	/// A block without an agent, one that works in a team already, or what
	/// [`Team::new`] refuses; no block opens.
	pub fn lead_team(
		&mut self,
		lead: u64,
		goal: String,
		others: Vec<(String, Role, String)>,
	) -> Result<(), &'static str> {
		if !self.pane(lead).is_some_and(Pane::is_agent) {
			return Err("only an agent running in a block can lead a team");
		}
		if let Some(team) = self.team_of(lead).filter(|team| team.live()) {
			return Err(if team.members[0].pane == lead {
				"your team is still at work; `tern team` shows it"
			} else {
				"you work in a team already, so you can't lead another"
			});
		}
		let leader = (lead, String::from("Lead"), Role::Lead);
		let members = std::iter::once(leader).chain(unseated(&others));
		let mut team = Team::new(goal, members.collect())?;
		self.arrange_team(&mut team, others.into_iter().map(|(_, _, command)| command));
		team.brief_lead();
		self.teams.push(team);
		Ok(())
	}

	/// The agent in block `pane` acts on its team.
	///
	/// # Errors
	/// No team, or what [`Team::act`] refuses.
	pub fn team_act(&mut self, pane: u64, act: Act) -> Result<(), String> {
		if self.teams.is_empty() {
			return Err(String::from("there is no team"));
		}
		let id = self.team_of(pane).map(|team| team.id);
		let team = id
			.and_then(|id| self.team_mut(id))
			.ok_or("you are not in a team")?;
		let reply = team.act(pane, act)?;
		if let Some(at) = team.member_of(pane) {
			team.members[at].reply = reply;
		}
		Ok(())
	}

	/// The messages agents sent each other since the last call, as the blocks
	/// they went from and to, oldest first; those to a chat no block here shows
	/// are left out.
	pub fn take_letters(&mut self) -> Vec<(u64, u64)> {
		let sent = std::mem::take(&mut self.out.letters);
		let mut letters: Vec<(u64, u64)> = sent
			.into_iter()
			.filter_map(|(from, session)| {
				let chat = Some(SessionHandle::Acp(session));
				let to = self
					.panes
					.iter()
					.find(|pane| pane.reported_chat() == chat)?;
				Some((from, to.id))
			})
			.collect();
		for team in &mut self.teams {
			letters.append(&mut team.letters);
		}
		letters
	}

	/// Follows the teams at work ([`Self::follow`]), and lets go of those that
	/// ended once the user closed their room. Whether one changed.
	pub(super) fn poll_team(&mut self) -> bool {
		let mut teams = std::mem::take(&mut self.teams);
		let before = teams.len();
		teams.retain_mut(|team| {
			let open = self.room(team.id).is_some();
			let closed = std::mem::replace(&mut team.shown, open) && !open;
			team.live() || !closed
		});
		let mut changed = teams.len() != before;
		for team in teams.iter_mut().filter(|team| team.live()) {
			changed |= self.follow(team);
		}
		self.teams = teams;
		changed
	}

	/// Follows the turns of `team`'s members and hands the idle ones their next
	/// message ([`crate::plugins::ops::agents::poll`] delivers it). Whether the
	/// team changed.
	fn follow(&mut self, team: &mut Team) -> bool {
		let mut changed = false;
		for at in 0..team.members.len() {
			if team.members[at].gone {
				continue;
			}
			let id = team.members[at].pane;
			let Some(pane) = self
				.panes
				.iter_mut()
				.find(|p| p.id == id)
				.filter(|p| !exited(p))
			else {
				team.left(at);
				changed = true;
				continue;
			};
			let idle = state(pane) == "idle";
			team.observe(at, !idle);
			if idle
				&& pane.agent.prompt.is_none()
				&& let Some(prompt) = team.next_prompt(at)
			{
				pane.agent.prompt = Some(prompt);
				pane.agent.pending = true;
				changed = true;
			}
		}
		changed | team.watch()
	}

	/// Interrupts nothing by itself: ends team number `id` and answers the
	/// blocks of the members still working, for the caller to interrupt.
	pub fn stop_team(&mut self, id: u64) -> Vec<u64> {
		let Some(team) = self.teams.iter_mut().find(|team| team.id == id) else {
			return Vec::new();
		};
		team.stop();
		let mut working = Vec::new();
		for member in &team.members {
			if let Some(pane) = self.panes.iter_mut().find(|p| p.id == member.pane) {
				// A message not taken up yet is not delivered any more.
				if pane.agent.prompt.take().is_some() {
					pane.agent.pending = false;
				} else if pane.working() {
					working.push(pane.id);
				}
			}
		}
		working
	}
}
