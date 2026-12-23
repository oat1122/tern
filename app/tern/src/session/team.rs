//! The window's agent team ([`crate::team`]) over its blocks: starting it,
//! handing each agent what it is to hear between its turns, and keeping it on
//! disk ([`crate::team::ledger`]), from where the window takes it up again.

#[cfg(native)]
use std::{
	path::{Path, PathBuf},
	sync::{Arc, OnceLock},
	time::{Duration, Instant},
};

use super::{
	Pane, Session,
	hosts::{LOCAL, host_of, native},
	shell_events::{SessionHandle, command_was_quit},
};
#[cfg(native)]
use crate::team::ledger::Ledger;
use crate::{
	daemon::client::Client,
	plugins::{
		cx::agents::state,
		ops::agents::{chat, content, exited, listens},
	},
	settings::AgentPlacement,
	team::{Act, Member, Phase, Role, Team, Tree},
};

/// How long members may take to be there again before the user is asked.
#[cfg(native)]
const PATIENCE: Duration = Duration::from_mins(1);

/// Where the window's teams are kept.
#[derive(Default)]
pub(super) struct Kept {
	/// The folder of all ledgers; `None`: teams are not kept.
	#[cfg(native)]
	root:   Option<PathBuf>,
	/// The window looked for the teams it had before.
	#[cfg(native)]
	looked: bool,
	#[cfg(native)]
	books:  Vec<Book>,
}

/// What the window has of a team besides itself.
#[cfg(native)]
struct Book {
	/// [`Team::id`].
	team:   u64,
	ledger: Option<Ledger>,
	/// What was asked for, and when, while members are not settled.
	seen:   Option<(Instant, Arc<OnceLock<Seen>>)>,
	/// When those have taken too long.
	due:    Option<Instant>,
}

/// What has to be known before a member goes on.
#[derive(Default)]
struct Seen {
	/// The team's folder.
	tree:    Tree,
	/// The blocks this machine's daemon runs programs in, whatever window shows
	/// them, with the arguments of each; `None` when it did not say.
	running: Option<Vec<(u64, Vec<String>)>>,
}

impl Seen {
	/// Whether `member`, whose block this window no longer has, runs nowhere
	/// else for sure.
	fn is_gone(&self, member: &Member) -> bool {
		let chat = member.session.as_deref().unwrap_or_default();
		self.running.as_ref().is_some_and(|running| {
			!running.iter().any(|(pane, args)| {
				*pane == native(member.pane) || args.iter().any(|arg| arg.contains(chat))
			})
		})
	}
}

#[cfg(native)]
impl Kept {
	pub(super) fn new(ephemeral: bool) -> Self {
		let state = if ephemeral {
			None
		} else {
			crate::daemon::state_dir()
		};
		Self { root: state.map(|dir| dir.join("teams")), ..Self::default() }
	}

	/// Makes a place on disk for new `team` of the window `window`.
	fn open(&mut self, window: &str, team: &mut Team) -> Result<(), &'static str> {
		let ledger = match &self.root {
			Some(root) => Some(Ledger::create(root, window, team).map_err(|error| {
				tracing::error!(%error, "cannot make a team's ledger");
				"Tern cannot write to its state folder, where it keeps the team's work"
			})?),
			None => None,
		};
		self
			.books
			.push(Book { team: team.id, ledger, seen: None, due: None });
		Ok(())
	}

	fn book(&mut self, team: &Team) -> Option<&mut Book> {
		self.books.iter_mut().find(|book| book.team == team.id)
	}

	/// Writes `team` down: after every change, before what it decided leaves the
	/// window (a prompt, an agent's answer, a stop). Whether it is written; a
	/// team that cannot be pauses.
	fn save(&mut self, team: &mut Team) -> bool {
		let Some(ledger) = self.book(team).and_then(|book| book.ledger.as_mut()) else {
			return true;
		};
		team.begun(|dir| {
			let repo = stencil_vcs::git::GitRepo::discover(dir).ok()??;
			repo.head_sha().ok()?
		});
		let saved = ledger.save(team);
		if let Err(error) = &saved {
			tracing::error!(%error, "cannot write a team's ledger");
			team.unsaved();
		}
		saved.is_ok()
	}

	/// Writes down that `team` was stopped, so that no window takes it up again.
	fn stop(&mut self, team: &mut Team) {
		if !self.save(team)
			&& let Some(ledger) = self.book(team).and_then(|book| book.ledger.as_mut())
		{
			ledger.forget();
		}
	}

	/// What has to be known before a member of `team` goes on, found out away
	/// from the window's thread; `daemon` runs its programs.
	fn seen(
		&mut self,
		team: &Team,
		daemon: Option<&Client>,
		wake: &stencil_thread::Wake,
	) -> Option<&Seen> {
		let book = self.book(team)?;
		let now = stencil_time::clock::instant();
		// What was so a while ago need not be any more.
		let old = |(asked, seen): &(Instant, Arc<OnceLock<Seen>>)| {
			seen.get().is_some() && now.duration_since(*asked) > PATIENCE
		};
		if book.seen.as_ref().is_some_and(old) {
			book.seen = None;
		}
		let (_, seen) = book.seen.get_or_insert_with(|| {
			let seen: Arc<OnceLock<Seen>> = Arc::default();
			let (found, daemon) = (Arc::clone(&seen), daemon.cloned());
			let (dir, wake) = (team.dir.clone(), wake.clone());
			stencil_thread::pool(stencil_thread::Qos::User).spawn(move || {
				let _ = found.set(Seen {
					tree:    tree_of(&dir).unwrap_or_default(),
					running: daemon.and_then(|daemon| running(&daemon)),
				});
				wake.wake();
			});
			(now, seen)
		});
		seen.get()
	}

	/// Every member of `team` is settled: the next time one is not, all is found
	/// out again.
	fn settled(&mut self, team: &Team) {
		if let Some(book) = self.book(team) {
			book.seen = None;
		}
	}

	/// Whether members of `team` that are still `coming` have taken too long.
	fn overdue(&mut self, team: &Team, coming: bool, wake: &stencil_thread::Wake) -> bool {
		let Some(book) = self.book(team) else {
			return false;
		};
		if !coming {
			book.due = None;
			return false;
		}
		let due = *book.due.get_or_insert_with(|| {
			let wake = wake.clone();
			stencil_os::io(stencil_thread::Qos::User).spawn(async move {
				tokio::time::sleep(PATIENCE).await;
				wake.wake();
			});
			stencil_time::clock::instant() + PATIENCE
		});
		let over = stencil_time::clock::instant() >= due;
		if over {
			book.due = None;
		}
		over
	}
}

/// A browser keeps no team.
#[cfg(wasm)]
#[expect(clippy::unused_self, clippy::missing_const_for_fn, reason = "as where teams are kept")]
impl Kept {
	fn save(&self, _: &Team) -> bool {
		true
	}

	fn stop(&self, _: &Team) {}

	fn seen(&self, _: &Team, _: Option<&Client>, _: &stencil_thread::Wake) -> Option<&Seen> {
		static NONE: Seen = Seen { tree: Tree { head: None, changed: Vec::new() }, running: None };
		Some(&NONE)
	}

	fn settled(&self, _: &Team) {}

	fn overdue(&self, _: &Team, _: bool, _: &stencil_thread::Wake) -> bool {
		false
	}
}

/// What git says of `dir`; `None` outside a repository.
#[cfg(native)]
fn tree_of(dir: &Path) -> Option<Tree> {
	let repo = stencil_vcs::git::GitRepo::discover(dir).ok()??;
	let status = repo
		.status()
		.inspect_err(|error| tracing::warn!(%error, "cannot read the git status of a team's folder"));
	let changed = status.map_or_default(|status| status.entries);
	Some(Tree {
		head:    repo.head_sha().ok().flatten(),
		changed: changed
			.iter()
			.map(|entry| String::from_utf8_lossy(&entry.path).into_owned())
			.collect(),
	})
}

/// The blocks `daemon` runs programs in, with their arguments.
#[cfg(native)]
fn running(daemon: &Client) -> Option<Vec<(u64, Vec<String>)>> {
	let inspect = daemon
		.inspect()
		.inspect_err(|error| tracing::warn!(%error, "cannot ask the daemon for a team's agents"));
	let alive = inspect
		.ok()?
		.panes
		.into_iter()
		.filter(|p| p.exited.is_none());
	Some(alive.map(|p| (p.pane, p.args)).collect())
}

/// Takes in where member `at` of `team` stands, whose `pane` was out of reach
/// or runs another chat than it did. Whether that is known now.
fn settle(team: &mut Team, at: usize, pane: &mut Pane, tree: &Tree) -> bool {
	let session = acp(pane);
	let member = &team.members[at];
	let fresh = member.session.is_some() && session != member.session;
	let asks = state(pane) == "waiting_input";
	if (fresh && (session.is_none() || pane.working())) || !(asks || listens(pane)) {
		return false;
	}
	// One that waits in the block goes out as soon as it can.
	if pane.agent.prompt.is_none() {
		if member.handed.is_some() {
			let heard = if fresh {
				Some(false)
			} else {
				chat(pane).and_then(|surface| {
					let doc = surface.doc();
					team.heard(at, &content(doc, doc.root()))
				})
			};
			match heard {
				Some(true) => {
					team.taken(at);
				},
				// It may still show it once it has its answer.
				_ if asks => return false,
				Some(false) => team.untaken(at),
				None => team.unsure(at),
			}
		}
		pane.agent.pending = false;
	}
	if session.is_some() {
		team.members[at].session = session;
	}
	team.settled(at, fresh, state(pane) == "working", tree);
	true
}

/// The `tern acp` chat in `pane`, `<agent>:<session>`.
fn acp(pane: &Pane) -> Option<String> {
	match pane.reported_chat()? {
		SessionHandle::Acp(chat) => Some(chat),
		SessionHandle::Omp(_) => None,
	}
}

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
	/// A team still at work, one [`Team::new`] refuses, or one that cannot be
	/// kept; no block opens.
	pub fn start_team(
		&mut self,
		goal: String,
		members: Vec<(String, Role, String)>,
	) -> Result<(), &'static str> {
		self.no_live_team()?;
		let mut team = Team::new(goal, unseated(&members).collect())?;
		let dir = self.start_dir();
		team.dir.clone_from(&dir);
		#[cfg(native)]
		self.kept.open(&self.window_key, &mut team)?;
		for (i, (_, _, command)) in members.into_iter().enumerate() {
			let how = if i == 0 {
				AgentPlacement::NewTab
			} else {
				AgentPlacement::Split
			};
			team.members[i].command.clone_from(&command);
			team.members[i].pane = self.new_agent(dir.clone(), command, Some(how));
		}
		self.focus(team.members[0].pane);
		self.kept.save(&mut team);
		self.seat_team(team);
		Ok(())
	}

	/// Starts a team on `goal` led by the agent already running in block
	/// `lead`, each of `others` in a block beside it, in the lead's folder.
	/// The keyboard stays where it is. The lead reads its brief as the reply.
	///
	/// # Errors
	/// A block without an agent, a team still at work, one [`Team::new`]
	/// refuses, or one that cannot be kept; no block opens.
	pub fn lead_team(
		&mut self,
		lead: u64,
		goal: String,
		others: Vec<(String, Role, String)>,
	) -> Result<(), &'static str> {
		let Some(pane) = self.pane(lead).filter(|pane| pane.is_agent()) else {
			return Err("only an agent running in a block can lead a team");
		};
		let command = pane.agent.command.clone().unwrap_or_default();
		let dir = self.inherited_dir(pane);
		self.no_live_team()?;
		let leader = (lead, String::from("Lead"), Role::Lead);
		let members = std::iter::once(leader).chain(unseated(&others));
		let mut team = Team::new(goal, members.collect())?;
		team.members[0].command = command;
		team.dir.clone_from(&dir);
		#[cfg(native)]
		self.kept.open(&self.window_key, &mut team)?;
		let before = self.focus_id();
		self.focus(lead);
		for (member, (_, _, command)) in team.members[1..].iter_mut().zip(others) {
			member.command.clone_from(&command);
			member.pane = self.new_agent(dir.clone(), command, Some(AgentPlacement::Split));
		}
		team.brief_lead();
		self.kept.save(&mut team);
		self.seat_team(team);
		if let Some(before) = before {
			self.focus(before);
		}
		Ok(())
	}

	/// Makes `team` the window's, in place of one that ended.
	fn seat_team(&mut self, team: Team) {
		#[cfg(native)]
		self.kept.books.retain(|book| book.team == team.id);
		self.team = Some(team);
	}

	/// Writes the team down once the user changed it.
	pub(crate) fn keep_team(&mut self) {
		if let Some(team) = &mut self.team {
			self.kept.save(team);
		}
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
		self.kept.save(team);
		Ok(())
	}

	/// Google Colab machines called `names` run ([`Team::machines`]).
	#[cfg(native)]
	pub(crate) fn team_machines(&mut self, names: &[String]) {
		if self.team.as_mut().is_some_and(|team| team.machines(names)) {
			self.keep_team();
		}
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

	/// Takes up the teams the window had before Tern was closed. Whether there
	/// are any.
	#[cfg(native)]
	fn reopen_teams(&mut self) -> bool {
		if self.kept.looked || !self.local_settled() {
			return false;
		}
		self.kept.looked = true;
		let Some(root) = self.kept.root.as_deref().filter(|_| self.team.is_none()) else {
			return false;
		};
		for (ledger, mut team) in Ledger::load(root, &self.window_key) {
			team.reopened();
			let book = Book { team: team.id, ledger: Some(ledger), seen: None, due: None };
			self.kept.books.push(book);
			self.seat_team(team);
		}
		self.team.is_some()
	}

	/// Follows the window's team ([`Self::follow`]). Whether it changed.
	pub(super) fn poll_team(&mut self) -> bool {
		#[cfg(native)]
		let mut changed = self.reopen_teams();
		#[cfg(wasm)]
		let mut changed = false;
		if let Some(mut team) = self.team.take() {
			changed |= team.live() && self.follow(&mut team);
			self.team = Some(team);
		}
		changed
	}

	/// Follows the turns of `team`'s members and hands the idle ones their next
	/// message ([`crate::plugins::ops::agents::poll`] delivers it), waking those
	/// that sleep. Whether the team changed.
	fn follow(&mut self, team: &mut Team) -> bool {
		let wake = self.waker();
		let daemon = self
			.host(LOCAL)
			.and_then(|host| host.link.client().cloned());
		let mut changed = false;
		let said = team.log.len();
		// Members out of reach, and those of them expected back soon.
		let (mut lost, mut coming) = (false, false);
		let (mut due, mut asleep, mut fallen) = (Vec::new(), Vec::new(), Vec::new());
		for at in 0..team.members.len() {
			self.find_member(&mut team.members[at]);
			let Member { pane: id, gone, settled, .. } = team.members[at];
			let pane = self.panes.iter_mut().find(|p| p.id == id);
			// Its program may still work, or is about to.
			if let Some(pane) = pane.as_ref().filter(|p| p.lost || p.restarting) {
				team.members[at].settled = false;
				lost = true;
				coming |= pane.restarting;
				continue;
			}
			// Whether its program ended by itself, not through the user.
			let fell = match &pane {
				None => !settled,
				Some(p) => {
					p.agent_ended()
						|| p.error.is_some()
						|| p.exited.is_some_and(|status| !command_was_quit(status))
				},
			};
			let here = |p: &&mut Pane| {
				// Once the daemon crashed it may be a shell.
				let agent = settled || p.term.is_none() || p.is_agent();
				agent && !fell && !exited(p)
			};
			let alone = pane.is_none();
			let Some(pane) = pane.filter(here) else {
				if gone {
					continue;
				}
				// Two agents must never do the work of one.
				let sure = match (fell, alone) {
					(false, _) => Some(false),
					// It is started once the user has the team go on.
					_ if team.phase == Phase::Paused => None,
					(true, false) => Some(true),
					(true, true) => {
						let seen = self.kept.seen(team, daemon.as_ref(), &wake);
						seen.map(|seen| seen.is_gone(&team.members[at]))
					},
				};
				if sure != Some(false) && team.can_return(at) {
					lost = true;
					coming |= sure.is_none();
					if sure.is_some() {
						fallen.push(at);
					}
					continue;
				}
				team.members[at].settled = true;
				team.left(at);
				changed = true;
				continue;
			};
			if gone {
				team.back(at);
				changed = true;
			}
			let session = acp(pane);
			let member = &mut team.members[at];
			if !settled || (member.session.is_some() && member.session != session) {
				let seen = self.kept.seen(team, daemon.as_ref(), &wake);
				if !seen.is_some_and(|seen| settle(team, at, pane, &seen.tree)) {
					team.members[at].settled = false;
					lost = true;
					coming |= state(pane) != "waiting_input";
					asleep.push(id);
					continue;
				}
				changed = true;
			} else if session.is_some() && member.session.is_none() {
				member.session = session;
				changed = true;
			}
			let agent = &pane.agent;
			if agent.prompt.is_none() && !agent.pending && agent.error.is_none() {
				changed |= team.taken(at);
			}
			let idle = state(pane) == "idle";
			team.observe(at, !idle);
			if idle
				&& agent.prompt.is_none()
				&& let Some(prompt) = team.next_prompt(at)
			{
				due.push((at, id, prompt));
			}
		}
		if !lost {
			changed |= team.watch();
			self.kept.settled(team);
		}
		let coming = coming && team.phase != Phase::Paused;
		if self.kept.overdue(team, coming, &wake) {
			team.away();
		}
		let fallen: Vec<_> = fallen
			.into_iter()
			.filter_map(|at| Some((at, team.dropped(at)?)))
			.collect();
		changed |= !due.is_empty() || team.log.len() != said;
		// On record before it leaves.
		if changed && !self.kept.save(team) {
			for (at, ..) in due {
				team.untaken(at);
			}
			for (at, _) in fallen {
				team.undropped(at);
			}
			return true;
		}
		for (at, command) in fallen {
			self.start_again(team, at, command);
		}
		for (_, id, prompt) in due {
			let pane = self.pane_mut(id).expect("a member's block");
			pane.agent.prompt = Some(prompt);
			pane.agent.pending = true;
			asleep.push(id);
		}
		for id in asleep {
			self.wake_pane(id);
		}
		changed
	}

	/// Has `member` be in the block its chat is in now, if its own is gone or
	/// has ended.
	fn find_member(&self, member: &mut Member) {
		if member.session.is_some()
			&& self.pane(member.pane).is_none_or(exited)
			&& let Some(pane) = self
				.panes
				.iter()
				.find(|pane| !exited(pane) && acp(pane) == member.session)
		{
			member.pane = pane.id;
			member.settled = false;
		}
	}

	/// Runs `command` for member `at` of `team`, whose program is gone: in its
	/// block, or in a new one beside another member's.
	fn start_again(&mut self, team: &mut Team, at: usize, command: String) {
		let id = team.members[at].pane;
		if let Some(pane) = self.pane_mut(id) {
			pane.agent.command = Some(command);
			self.restart(id);
			return;
		}
		let before = self.focus_id();
		let mut others = team.members.iter().map(|member| member.pane);
		let member = others.find(|&id| self.pane(id).is_some());
		let how = if member.is_some() {
			AgentPlacement::Split
		} else {
			AgentPlacement::NewTab
		};
		// A tab opens on the host of the one in view; the team is on this one.
		let mut panes = self.panes.iter().map(|pane| pane.id);
		let beside = member.or_else(|| panes.find(|&id| host_of(id) == LOCAL));
		let Some(beside) = beside else {
			team.left(at);
			self.kept.save(team);
			return;
		};
		self.focus(beside);
		team.members[at].pane = self.new_agent(team.dir.clone(), command, Some(how));
		if let Some(before) = before {
			self.focus(before);
		}
		self.kept.save(team);
	}

	/// Interrupts nothing by itself: ends the team and answers the blocks of
	/// the members still working, for the caller to interrupt.
	pub fn stop_team(&mut self) -> Vec<u64> {
		let Some(team) = &mut self.team else {
			return Vec::new();
		};
		team.stop();
		self.kept.stop(team);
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

#[cfg(all(test, desktop))]
mod tests;
