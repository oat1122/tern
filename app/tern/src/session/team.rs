//! The window's agent teams ([`crate::team`]) over its blocks: starting one
//! ([`super::team_room`] seats it), handing each agent what it is to hear
//! between its turns, and keeping them on disk ([`crate::team::ledger`]), from
//! where the window takes them up again. An agent is at work in one team at a
//! time.

#[cfg(native)]
use std::{
	path::{Path, PathBuf},
	sync::{Arc, OnceLock},
	time::{Duration, Instant},
};

#[cfg(desktop)]
use super::rounds::Relief;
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
	team::{Act, Member, Phase, Proposal, Role, Team, Tree},
};

/// How long members may take to be there again before the user is asked.
#[cfg(native)]
const PATIENCE: Duration = Duration::from_mins(1);

/// Which members of a team by itself another agent takes over from, and which
/// rest, as one look at them has it.
#[cfg(desktop)]
#[derive(Default)]
struct Shift {
	/// The agents that can take over, each with its command.
	agents: Vec<(String, String)>,
	/// Members to be started again, each with what runs it.
	starts: Vec<(usize, String)>,
	/// Members that get nothing to do before `until`.
	held:   Vec<usize>,
	until:  Option<jiff::Timestamp>,
	/// Blocks of members that cannot work.
	gone:   Vec<u64>,
}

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
	/// else for sure; only this machine's daemon was asked.
	fn is_gone(&self, member: &Member) -> bool {
		let chat = member.session.as_deref().unwrap_or_default();
		let running = self.running.as_ref();
		let running = running.filter(|_| host_of(member.pane) == LOCAL);
		running.is_some_and(|running| {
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

	/// The folder of all ledgers; `None`: teams are not kept.
	#[cfg(desktop)]
	pub(super) fn root(&self) -> Option<&Path> {
		self.root.as_deref()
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
	let fresh = member.replaced || (member.session.is_some() && session != member.session);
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
pub(super) fn acp(pane: &Pane) -> Option<String> {
	match pane.reported_chat()? {
		SessionHandle::Acp(chat) => Some(chat),
		SessionHandle::Omp(_) => None,
	}
}

/// `command` as a member of a team runs it: an ACP chat that compacts at the
/// size set for teams and has its agent read up after (`tern acp --member`).
fn as_member(mut command: String) -> String {
	const FLAG: &str = " --member";
	if command.starts_with("tern acp ") && !command.contains(FLAG) {
		command.push_str(FLAG);
	}
	command
}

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
	/// What [`Team::new`] refuses, or a team that cannot be kept; no block
	/// opens.
	pub fn start_team(
		&mut self,
		goal: String,
		members: Vec<(String, Role, String)>,
	) -> Result<(), &'static str> {
		let mut team = Team::new(goal, unseated(&members).collect())?;
		let dir = self.start_dir();
		team.dir.clone_from(&dir);
		for (member, (_, _, command)) in team.members.iter_mut().zip(members) {
			member.command = as_member(command);
		}
		self.number(&mut team);
		#[cfg(native)]
		self.kept.open(&self.window_key, &mut team)?;
		let lead = team.members[0].command.clone();
		team.members[0].pane = self.new_agent(dir, lead, Some(AgentPlacement::NewTab));
		self.arrange_team(&mut team);
		self.focus(team.members[0].pane);
		self.kept.save(&mut team);
		self.teams.push(team);
		Ok(())
	}

	/// Starts a team that works by itself, within `alone`, on `goal` in `dir`:
	/// the same blocks as [`Self::start_team`] opens, out of sight, with the
	/// keyboard where it is. Its number.
	///
	/// # Errors
	/// As [`Self::start_team`].
	#[cfg(desktop)]
	pub(super) fn start_alone(
		&mut self,
		goal: String,
		dir: PathBuf,
		members: Vec<(String, Role, String)>,
		alone: crate::team::alone::Alone,
	) -> Result<u64, &'static str> {
		let mut team = Team::new(goal, unseated(&members).collect())?.by_itself(alone);
		team.dir = dir;
		for (member, (_, _, command)) in team.members.iter_mut().zip(members) {
			member.command = as_member(command);
		}
		self.number(&mut team);
		self.kept.open(&self.window_key, &mut team)?;
		let lead = team.members[0].command.clone();
		self.seat(&mut team, 0, lead);
		self.arrange_team(&mut team);
		self.kept.save(&mut team);
		let id = team.id;
		self.teams.push(team);
		Ok(id)
	}

	/// Starts a team on `goal` led by the agent already running in block
	/// `lead`, which is alone in it for now: the team's room opens beside it,
	/// and the members it proposes ([`Self::propose`]) get their blocks once the
	/// user approves the plan ([`Self::approve_plan`]). The keyboard stays where
	/// it is. The lead reads its brief as the reply.
	///
	/// # Errors
	/// A block without an agent, one that works in a team already, a blank
	/// goal, or a team that cannot be kept; no block opens.
	pub fn lead_team(&mut self, lead: u64, goal: String) -> Result<(), &'static str> {
		let Some(pane) = self.pane(lead).filter(|pane| pane.is_agent()) else {
			return Err("only an agent running in a block can lead a team");
		};
		let command = pane.agent.command.clone().unwrap_or_default();
		let dir = self.inherited_dir(pane);
		if let Some(team) = self.team_of(lead).filter(|team| team.live()) {
			return Err(if team.members[0].pane == lead {
				"your team is still at work; `tern team` shows it"
			} else {
				"you work in a team already, so you can't lead another"
			});
		}
		let mut team = Team::led(lead, goal)?;
		team.dir = dir;
		team.members[0].command = command;
		self.number(&mut team);
		#[cfg(native)]
		self.kept.open(&self.window_key, &mut team)?;
		self.arrange_team(&mut team);
		team.brief_lead();
		self.kept.save(&mut team);
		self.teams.push(team);
		Ok(())
	}

	/// The agent in block `pane` would have `new` in its team
	/// ([`Team::propose`]).
	///
	/// # Errors
	/// No team, or what [`Team::propose`] refuses.
	pub fn propose(&mut self, pane: u64, mut new: Proposal) -> Result<(), String> {
		new.command = as_member(new.command);
		self.on_team(pane, |team| team.propose(pane, new))
	}

	/// The user approves the plan of team number `id` and who does it: the
	/// blocks of its new members open in its folder, out of sight
	/// ([`Self::seat`]), and their tasks start.
	pub fn approve_plan(&mut self, id: u64) {
		let Some(at) = self.teams.iter().position(|team| team.id == id) else {
			return;
		};
		let mut team = self.teams.remove(at);
		team.admit();
		let new: Vec<usize> = team
			.there()
			.filter(|(_, member)| member.pane == 0)
			.map(|(at, _)| at)
			.collect();
		for &at in &new {
			let command = team.members[at].command.clone();
			self.seat(&mut team, at, command);
		}
		if !new.is_empty() {
			self.lay_out_members(&team);
			self.touch();
		}
		team.approve_plan();
		self.kept.save(&mut team);
		self.teams.insert(at, team);
	}

	/// Gives new `team` a number no other of the window has.
	fn number(&self, team: &mut Team) {
		while self.team(team.id).is_some() {
			team.id += 1;
		}
	}

	/// Writes the teams down once the user changed one.
	pub(crate) fn keep_team(&mut self) {
		for team in &mut self.teams {
			self.kept.save(team);
		}
	}

	/// The agent in block `pane` acts on its team.
	///
	/// # Errors
	/// No team, or what [`Team::act`] refuses.
	pub fn team_act(&mut self, pane: u64, act: Act) -> Result<(), String> {
		self.on_team(pane, |team| team.act(pane, act))
	}

	/// Does `act` for the agent in block `pane`, to the team it works for, and
	/// keeps what it answers for the agent to read.
	fn on_team(
		&mut self,
		pane: u64,
		act: impl FnOnce(&mut Team) -> Result<String, String>,
	) -> Result<(), String> {
		if self.teams.is_empty() {
			return Err(String::from("there is no team"));
		}
		let id = self.team_of(pane).map(|team| team.id);
		let mut teams = self.teams.iter_mut();
		let team = teams
			.find(|team| Some(team.id) == id)
			.ok_or("you are not in a team")?;
		let reply = act(team)?;
		if let Some(at) = team.member_of(pane) {
			team.members[at].reply = reply;
		}
		self.kept.save(team);
		Ok(())
	}

	/// Google Colab machines called `names` run ([`Team::machines`]).
	#[cfg(native)]
	pub(crate) fn team_machines(&mut self, names: &[&str]) {
		for team in &mut self.teams {
			if team.machines(names) {
				self.kept.save(team);
			}
		}
	}

	/// Whether a round of a job may spend Google Colab units
	/// ([`Team::counts_units`]).
	#[cfg(desktop)]
	pub(crate) fn counts_units(&self) -> bool {
		self.teams.iter().any(Team::counts_units)
	}

	/// The Google Colab machines called `names` run, in an account with `all`
	/// machines that uses `rate` units an hour ([`Team::spends`]): the names of
	/// those to be shut down.
	#[cfg(desktop)]
	pub(crate) fn spend_units(&mut self, names: &[&str], all: usize, rate: f32) -> Vec<String> {
		let now = stencil_time::clock::now().as_second();
		let mut ends = Vec::new();
		for team in self.teams.iter_mut().filter(|team| team.counts_units()) {
			ends.append(&mut team.spends(names, all, rate, now));
			self.kept.save(team);
		}
		ends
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

	/// Takes up the teams the window had before Tern was closed, beside any it
	/// started since: all that were at work, and those that ended whose room is
	/// still open. A room that was open but did not come back with the blocks
	/// opens again. Whether there are any.
	#[cfg(native)]
	fn reopen_teams(&mut self) -> bool {
		if self.kept.looked || !self.local_settled() {
			return false;
		}
		self.kept.looked = true;
		let Some(root) = self.kept.root.as_deref() else {
			return false;
		};
		let teams = Ledger::load(root, &self.window_key, |id| self.room(id).is_some());
		let any = !teams.is_empty();
		for (ledger, mut team) in teams {
			team.reopened();
			let book = Book { team: team.id, ledger: Some(ledger), seen: None, due: None };
			self.kept.books.push(book);
			if team.shown && self.room(team.id).is_none() {
				self.reopen_room(&team);
			}
			self.teams.push(team);
		}
		any
	}

	/// Follows the teams at work ([`Self::follow`]), and lets go of those that
	/// ended once the user closed their room. Whether one changed.
	pub(super) fn poll_team(&mut self) -> bool {
		#[cfg(native)]
		let mut changed = self.reopen_teams();
		#[cfg(wasm)]
		let mut changed = false;
		let mut teams = std::mem::take(&mut self.teams);
		let before = teams.len();
		teams.retain_mut(|team| {
			let open = self.room(team.id).is_some();
			let turned = std::mem::replace(&mut team.shown, open) != open;
			if turned {
				self.kept.save(team);
			}
			// Its chats still have to be left to the user.
			let answers = team.alone.as_ref().is_some_and(|alone| !alone.left);
			team.live() || open || answers || !turned
		});
		changed |= teams.len() != before;
		for team in teams.iter_mut().filter(|team| team.live()) {
			changed |= self.follow(team);
		}
		self.teams = teams;
		#[cfg(native)]
		self
			.kept
			.books
			.retain(|book| self.teams.iter().any(|team| team.id == book.team));
		#[cfg(desktop)]
		if self.kept.looked {
			changed |= self.poll_rounds();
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
		#[cfg(desktop)]
		let mut shift = Shift::default();
		#[cfg(desktop)]
		if team.alone.is_some() {
			shift.agents = self.stand_ins();
		} else {
			self.note_spent();
			shift.agents = self.others();
		}
		for at in 0..team.members.len() {
			// One the user has yet to approve has no block.
			if !team.members[at].is_in() {
				continue;
			}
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
			// How a chat nobody watches ends whose agent would act without asking
			// (`--alone`), or cannot begin: it would again.
			let refused = team.alone.is_some() && pane.as_ref().is_some_and(|p| p.exited == Some(1));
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
				if sure != Some(false) && !refused && team.can_return(at) {
					lost = true;
					coming |= sure.is_none();
					if sure.is_some() {
						fallen.push(at);
					}
					continue;
				}
				#[cfg(desktop)]
				if refused {
					self.rounds.refused(team, at);
				}
				#[cfg(desktop)]
				if sure == Some(true)
					&& let Relief::Agent(agent, command) =
						self.rounds.relief(&shift.agents, team, at, None, &wake)
				{
					team.hand_over(at, command.clone(), &agent);
					shift.starts.push((at, command));
					(changed, lost, coming) = (true, true, true);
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
			#[cfg(desktop)]
			match self
				.rounds
				.relief(&shift.agents, team, at, Some(pane), &wake)
			{
				Relief::None => changed |= team.plan_is_back(at),
				Relief::Agent(agent, command) => {
					if team.alone.is_some() {
						team.hand_over(at, command.clone(), &agent);
					} else {
						let known = self.agents.list().iter().find(|known| known.id == agent);
						let name = known.map_or(&agent, |known| &known.name);
						team.swap(at, command.clone(), name, crate::team::crew::makes_images(&agent));
					}
					shift.starts.push((at, command));
					(changed, lost, coming) = (true, true, true);
					continue;
				},
				Relief::Rest(until) => {
					shift.held.push(at);
					shift.until = Some(shift.until.map_or(until, |first| first.min(until)));
					if team.alone.is_none() {
						changed |= team.waits_for_plan(at, until);
					} else if settled
						&& state(pane) == "working"
						&& let Some(command) = team.rests(at)
					{
						shift.starts.push((at, command));
						(changed, lost, coming) = (true, true, true);
						continue;
					}
				},
				Relief::Gone => {
					shift.gone.push(id);
					lost = true;
					continue;
				},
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
			#[cfg(desktop)]
			let idle = idle && !shift.held.contains(&at);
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
		if !coming {
			changed |= team.see_to_itself();
		}
		#[cfg(desktop)]
		if team.alone.is_some() {
			changed |= self.rounds.read_changes(team, &wake);
			if let Some(until) = shift.until {
				self.rest_until(team, until, &shift.held);
				changed |= !team.live();
			}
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
		#[cfg(desktop)]
		{
			for (at, command) in shift.starts {
				self.start_again(team, at, command);
			}
			for pane in shift.gone {
				self.close_pane(pane);
			}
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
	/// block, or in a new one where that was ([`Self::seat`]).
	fn start_again(&mut self, team: &mut Team, at: usize, command: String) {
		let command = as_member(command);
		let id = team.members[at].pane;
		if let Some(pane) = self.pane_mut(id) {
			pane.agent.command = Some(command);
			self.restart(id);
			return;
		}
		self.seat(team, at, command);
		self.touch();
		self.kept.save(team);
	}

	/// Interrupts nothing by itself: ends team number `id` and answers the
	/// blocks of the members still working, for the caller to interrupt.
	pub fn stop_team(&mut self, id: u64) -> Vec<u64> {
		let Some(team) = self.teams.iter_mut().find(|team| team.id == id) else {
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
