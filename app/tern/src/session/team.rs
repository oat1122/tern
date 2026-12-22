//! The window's agent team ([`crate::team`]) over its blocks: starting it,
//! and handing each agent what it is to hear between its turns.

use std::path::PathBuf;

use super::{Pane, Session};
use crate::{
	plugins::{cx::agents::state, ops::agents::exited},
	settings::AgentPlacement,
	team::{Act, Role, Team},
};

impl Session {
	/// Starts a team on `goal` in `dir`: a block per member, `(name, role,
	/// command)`, the lead's in a tab of its own and the others beside it.
	/// The keyboard goes to the lead.
	///
	/// # Errors
	/// A team still at work, or one [`Team::new`] refuses.
	pub fn start_team(
		&mut self,
		goal: String,
		dir: PathBuf,
		members: Vec<(String, Role, String)>,
	) -> Result<(), &'static str> {
		if self.team.as_ref().is_some_and(Team::live) {
			return Err("a team is still at work");
		}
		// Refused before any block opens.
		let named = |panes: &[u64]| {
			members
				.iter()
				.zip(panes)
				.map(|((name, role, _), &pane)| (pane, name.clone(), *role))
				.collect::<Vec<_>>()
		};
		let blanks = vec![0; members.len()];
		Team::new(goal.clone(), dir.clone(), named(&blanks))?;
		let panes: Vec<u64> = members
			.iter()
			.enumerate()
			.map(|(i, (_, _, command))| {
				let how = if i == 0 {
					AgentPlacement::NewTab
				} else {
					AgentPlacement::Split
				};
				self.new_agent(dir.clone(), command.clone(), Some(how))
			})
			.collect();
		self.team = Some(Team::new(goal, dir, named(&panes))?);
		if let Some(&lead) = panes.first() {
			self.focus(lead);
		}
		Ok(())
	}

	/// Starts a team on `goal` led by the agent already running in block
	/// `lead`, each of `others` in a block beside it, in the lead's folder.
	/// The keyboard stays where it is. The lead reads its brief as the reply.
	///
	/// # Errors
	/// A block without an agent, a team still at work, or one [`Team::new`]
	/// refuses.
	pub fn lead_team(
		&mut self,
		lead: u64,
		goal: String,
		others: Vec<(String, Role, String)>,
	) -> Result<(), &'static str> {
		if !self.pane(lead).is_some_and(Pane::is_agent) {
			return Err("only an agent running in a block can lead a team");
		}
		if self.team.as_ref().is_some_and(Team::live) {
			return Err("a team is still at work; `tern team` shows it");
		}
		let whole = |panes: &[u64]| {
			std::iter::once((lead, String::from("Lead"), Role::Lead))
				.chain(
					others
						.iter()
						.zip(panes)
						.map(|((name, role, _), &pane)| (pane, name.clone(), *role)),
				)
				.collect::<Vec<_>>()
		};
		// Refused before any block opens.
		Team::new(goal.clone(), PathBuf::new(), whole(&vec![0; others.len()]))?;
		let before = self.focus_id();
		self.focus(lead);
		let dir = self.start_dir();
		let panes: Vec<u64> = others
			.iter()
			.map(|(_, _, command)| {
				self.new_agent(dir.clone(), command.clone(), Some(AgentPlacement::Split))
			})
			.collect();
		let mut team = Team::new(goal, dir, whole(&panes))?;
		team.brief_lead();
		self.team = Some(team);
		if let Some(before) = before {
			self.focus(before);
		}
		Ok(())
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

	/// Follows the members' turns and hands the idle ones their next message
	/// ([`crate::plugins::ops::agents::poll`] delivers it). Whether the team
	/// changed.
	pub(super) fn poll_team(&mut self) -> bool {
		let Some(team) = self.team.as_mut().filter(|team| team.live()) else {
			return false;
		};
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
