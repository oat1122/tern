//! The window's agent team ([`crate::team`]) over its blocks: starting it,
//! and handing each agent what it is to hear between its turns.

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
	/// Starts a team on `goal` in the folder a new block would open in: a
	/// block per member, `(name, role, command)`, the lead's in a tab of its
	/// own and the others beside it. The keyboard goes to the lead.
	///
	/// # Errors
	/// A team still at work, or one [`Team::new`] refuses; no block opens.
	pub fn start_team(
		&mut self,
		goal: String,
		members: Vec<(String, Role, String)>,
	) -> Result<(), &'static str> {
		self.no_live_team()?;
		let mut team = Team::new(goal, unseated(&members).collect())?;
		let dir = self.start_dir();
		for (i, (_, _, command)) in members.into_iter().enumerate() {
			let how = if i == 0 {
				AgentPlacement::NewTab
			} else {
				AgentPlacement::Split
			};
			team.members[i].pane = self.new_agent(dir.clone(), command, Some(how));
		}
		self.focus(team.members[0].pane);
		self.team = Some(team);
		Ok(())
	}

	/// Starts a team on `goal` led by the agent already running in block
	/// `lead`, each of `others` in a block beside it, in the lead's folder.
	/// The keyboard stays where it is. The lead reads its brief as the reply.
	///
	/// # Errors
	/// A block without an agent, a team still at work, or one [`Team::new`]
	/// refuses; no block opens.
	pub fn lead_team(
		&mut self,
		lead: u64,
		goal: String,
		others: Vec<(String, Role, String)>,
	) -> Result<(), &'static str> {
		if !self.pane(lead).is_some_and(Pane::is_agent) {
			return Err("only an agent running in a block can lead a team");
		}
		self.no_live_team()?;
		let leader = (lead, String::from("Lead"), Role::Lead);
		let members = std::iter::once(leader).chain(unseated(&others));
		let mut team = Team::new(goal, members.collect())?;
		let before = self.focus_id();
		self.focus(lead);
		let dir = self.start_dir();
		for (member, (_, _, command)) in team.members[1..].iter_mut().zip(others) {
			member.pane = self.new_agent(dir.clone(), command, Some(AgentPlacement::Split));
		}
		team.brief_lead();
		self.team = Some(team);
		if let Some(before) = before {
			self.focus(before);
		}
		Ok(())
	}

	fn no_live_team(&self) -> Result<(), &'static str> {
		if self.team.as_ref().is_some_and(Team::live) {
			Err("a team is still at work")
		} else {
			Ok(())
		}
	}

	/// The agent in block `pane` acts on its team.
	///
	/// # Errors
	/// No team, or what [`Team::act`] refuses.
	pub fn team_act(&mut self, pane: u64, act: Act) -> Result<(), String> {
		let team = self.team.as_mut().ok_or("there is no team")?;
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
		if let Some(team) = &mut self.team {
			letters.append(&mut team.letters);
		}
		letters
	}

	/// Follows the members' turns and hands the idle ones their next message
	/// ([`crate::plugins::ops::agents::poll`] delivers it), waking those that
	/// sleep. Whether the team changed.
	pub(super) fn poll_team(&mut self) -> bool {
		let Some(team) = self.team.as_mut().filter(|team| team.live()) else {
			return false;
		};
		let (mut changed, mut lost) = (false, false);
		let mut asleep = Vec::new();
		for at in 0..team.members.len() {
			let id = team.members[at].pane;
			let pane = self.panes.iter_mut().find(|p| p.id == id);
			// Out of reach, it may still work.
			if pane.as_ref().is_some_and(|p| p.lost) {
				lost = true;
				continue;
			}
			let gone = team.members[at].gone;
			let Some(pane) = pane.filter(|p| !exited(p) && !p.agent_ended()) else {
				if !gone {
					team.left(at);
					changed = true;
				}
				continue;
			};
			if gone {
				team.back(at);
				changed = true;
			}
			let idle = state(pane) == "idle";
			team.observe(at, !idle);
			if idle
				&& pane.agent.prompt.is_none()
				&& let Some(prompt) = team.next_prompt(at)
			{
				pane.agent.prompt = Some(prompt);
				pane.agent.pending = true;
				changed = true;
				if pane.hibernated {
					asleep.push(id);
				}
			}
		}
		changed |= !lost && team.watch();
		for id in asleep {
			self.wake_pane(id);
		}
		changed
	}

	/// Interrupts nothing by itself: ends the team and answers the blocks of
	/// the members still working, for the caller to interrupt.
	pub fn stop_team(&mut self) -> Vec<u64> {
		let Some(team) = &mut self.team else {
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
