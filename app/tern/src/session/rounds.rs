//! The jobs a team does by itself ([`crate::auto`]) over the window's blocks:
//! starting a round at its time or when the user says so, reading what its
//! tasks changed, passing the work of an agent whose plan is used up to
//! another, and putting on record what became of the round. Only one round at a
//! time works in a repository; those of other jobs wait for it.
//!
//! Every window keeps watch over the same jobs; [`Jobs::change`] lets one of
//! them start a round. That window has its team, and takes it up again like any
//! other after Tern was closed. A round whose window is gone for good is over:
//! nobody would go on with it ([`Session::end_lost`]).

use std::{
	path::{Path, PathBuf},
	sync::{Arc, OnceLock},
	time::{Duration, Instant},
};

use jiff::{SignedDuration, Timestamp, Zoned};
use tern_carly::schedule::When;

use super::{
	Alert, Pane, Session,
	shell_events::{PLAN_VAR, SessionHandle},
	team::acp,
};
use crate::{
	auto::{
		changes::{self, Start},
		guard::{self, Stop},
		handoff::{self, Next, Plans},
		job::{Came, Job, Round},
		store::Jobs,
	},
	plugins::{cx::agents::state, ops::agents::exited},
	team::{
		Phase, Role, Team,
		alone::{self, Alone, Work},
		crew::{MAKERS, Seat, THINKERS, makes_images},
		ledger,
	},
};

/// How often the jobs are looked for, as another window may change them.
const LOOK: Duration = Duration::from_secs(30);
/// The longest a timer sleeps at once: its clock stands still while the
/// computer sleeps.
const NAP: Duration = Duration::from_mins(1);
/// How long an agent may ask for something, though its chat answers for the
/// user, before another takes over: it wants a sign-in, most of the time.
const PATIENCE: SignedDuration = SignedDuration::from_mins(2);
/// How long Tern's windows may take to open.
const OPENING: Duration = Duration::from_mins(2);
/// The longest a round goes on, rests included, and waits for another one.
const LONGEST: SignedDuration = SignedDuration::from_hours(12);

/// The window's part in the jobs.
#[derive(Default)]
pub(super) struct Rounds {
	jobs:     Jobs,
	/// When they were last looked for, and for the first time.
	looked:   Option<(Instant, Instant)>,
	/// They could not be written: they are left alone until then.
	failed:   Option<Timestamp>,
	/// Jobs whose folder is looked at before their round starts.
	starting: Vec<(u32, Answer<Option<Start>>)>,
	/// Tasks whose changes are being read.
	reading:  Vec<Reading>,
	/// Teams whose work is through: their folders as a whole, over which plan
	/// ([`Team::to_look_over`]).
	over:     Vec<(u64, u32, Answer<Option<Over>>)>,
	/// Teams that ended: whether the main branch has their work.
	merges:   Vec<(u64, Answer<bool>)>,
	/// Which agents used up their plans.
	plans:    Plans,
	/// Which agents turned work down for their plan, whoever gave it to them.
	/// Unlike in `plans`, one that is only near its limit isn't there: the user
	/// may use up all of it.
	down:     Plans,
	/// Members that ask for something, by their block, and since when.
	asking:   Vec<(u64, Timestamp)>,
	/// When the window wakes next to see to all this.
	alarm:    Option<(Timestamp, tokio::task::AbortHandle)>,
}

/// What a thread finds out, once it did.
type Answer<T> = Arc<OnceLock<T>>;

/// What changed in a folder altogether, and the finished tasks' part of it.
type Over = (Vec<String>, Work);

/// A task whose changes are being read.
struct Reading {
	team:  u64,
	task:  u32,
	/// How often it was handed in by then.
	nth:   u32,
	/// What it may not do, and all that changed in the folder.
	found: Answer<(Vec<Stop>, Vec<String>)>,
}

/// What is to happen with a member of a team by itself.
pub(super) enum Relief {
	/// It works on.
	None,
	/// It gets nothing to do before this time.
	Rest(Timestamp),
	/// This agent goes on for it: its id, and the command that runs it.
	Agent(String, String),
	/// It cannot work, and no other agent is there.
	Gone,
}

impl Rounds {
	pub(super) fn new(ephemeral: bool) -> Self {
		let state = if ephemeral {
			None
		} else {
			crate::daemon::state_dir()
		};
		Self::at(state.as_deref())
	}

	/// The jobs kept in `state`.
	pub(super) fn at(state: Option<&Path>) -> Self {
		Self { jobs: Jobs::new(state), ..Self::default() }
	}

	/// The same, long after the window opened.
	#[cfg(test)]
	pub(super) fn opened_long_ago(mut self) -> Self {
		let now = stencil_time::clock::instant();
		self.looked = Some((now, now.checked_sub(OPENING).expect("an earlier time")));
		self
	}

	/// Has the window look again at `at`, if nothing is to be seen to before.
	fn wake_at(&mut self, at: Timestamp, wake: &stencil_thread::Wake) {
		if let Some((set, alarm)) = &self.alarm {
			if *set <= at && *set > stencil_time::clock::now() {
				return;
			}
			alarm.abort();
		}
		let wake = wake.clone();
		let alarm = stencil_os::io(stencil_thread::Qos::User).spawn(async move {
			while let Ok(left) = Duration::try_from(at.duration_since(stencil_time::clock::now()))
				&& !left.is_zero()
			{
				tokio::time::sleep(left.min(NAP)).await;
			}
			wake.wake();
		});
		self.alarm = Some((at, alarm.abort_handle()));
	}

	/// Whether the member in block `pane` `asks` for something for longer than
	/// it takes to be answered.
	fn stuck(&mut self, pane: u64, asks: bool, wake: &stencil_thread::Wake) -> bool {
		if !asks {
			self.asking.retain(|(id, _)| *id != pane);
			return false;
		}
		let now = stencil_time::clock::now();
		let since = self.asking.iter().find(|(id, _)| *id == pane);
		let since = since.map(|(_, since)| *since).unwrap_or_else(|| {
			self.asking.push((pane, now));
			now
		});
		let over = now.duration_since(since) >= PATIENCE;
		if !over {
			self.wake_at(since + PATIENCE, wake);
		}
		over
	}

	/// The agent of member `at` of `team` can't work with nobody there: it has
	/// no other try in this round.
	pub(super) fn refused(&mut self, team: &Team, at: usize) {
		let now = stencil_time::clock::now();
		self
			.plans
			.ran_out(agent_of(team, at), Some(now + LONGEST), now);
	}

	/// What is to happen with member `at` of `team`, which runs in `pane`;
	/// `None`: its program ended and does not come back. `agents` are those
	/// installed that can answer for the user, with their commands.
	pub(super) fn relief(
		&mut self,
		agents: &[(String, String)],
		team: &mut Team,
		at: usize,
		pane: Option<&Pane>,
		wake: &stencil_thread::Wake,
	) -> Relief {
		if team.alone.is_none() {
			return self.swap(agents, team, at, pane, wake);
		}
		let now = stencil_time::clock::now();
		let own = &agent_of(team, at).to_owned();
		if let Some(said) = pane.and_then(|pane| var(pane, PLAN_VAR)) {
			let (used, resets) = handoff::read(&said, now);
			team.uses(own, used);
			let busy = |at| agent_of(team, at) == own && team.at_work(at);
			let busy = (0..team.members.len()).any(busy);
			self.plans.used(own, used, resets, busy, now);
		}
		let asks = |pane: &Pane| state(pane) == "waiting_input";
		let ended = match pane {
			Some(pane) => self.stuck(pane.id, asks(pane), wake),
			None => true,
		};
		if ended {
			self.plans.fell(own, now);
		}
		let Some(rests) = self.plans.rests(own, now) else {
			return Relief::None;
		};
		let role = team.members[at].role;
		let other = |member: &&crate::team::Member| match role {
			Role::Lead => false,
			Role::Builder => member.role == Role::Reviewer,
			Role::Reviewer => member.role == Role::Builder,
		};
		let apart: Vec<&str> = (0..team.members.len())
			.filter(|&at| other(&&team.members[at]))
			.map(|at| agent_of(team, at))
			.collect();
		let best = if role == Role::Builder {
			MAKERS
		} else {
			THINKERS
		};
		let mut ids: Vec<String> = agents.iter().map(|(id, _)| id.clone()).collect();
		ids.sort_by_key(|id| {
			best
				.iter()
				.position(|best| best == id)
				.unwrap_or(best.len())
		});
		let takes_over = |id: String| {
			let command = agents.iter().find(|(agent, _)| *agent == id);
			let command = command.map_or_default(|(_, command)| command.clone());
			let flag = team.alone.as_ref().map_or_default(|alone| alone.flag(&id));
			Relief::Agent(id, command + &flag)
		};
		match self.plans.next(&ids, &apart, now) {
			Next::Agent(id) => takes_over(id),
			// One that only rests can still do the work later.
			_ if ended => self
				.plans
				.back(&ids, &apart, now)
				.map_or(Relief::Gone, takes_over),
			Next::Rest(until) => Relief::Rest(until.min(rests)),
			Next::Nobody => Relief::Rest(rests),
		}
	}

	/// [`Self::relief`] in a team whose user is there. Only an agent that turned
	/// its work down for its plan is relieved, and never the lead, whose chat is
	/// the user's own. Whoever can go on does: first one that can do the work at
	/// all, then one that isn't on the other side of the review, if there is
	/// any.
	fn swap(
		&mut self,
		agents: &[(String, String)],
		team: &Team,
		at: usize,
		pane: Option<&Pane>,
		wake: &stencil_thread::Wake,
	) -> Relief {
		let now = stencil_time::clock::now();
		// In a turn, the user or a paid unit may have it work after all.
		let Some(pane) = pane.filter(|pane| {
			state(pane) == "idle" && pane.agent.prompt.is_none() && !pane.agent.pending
		}) else {
			return Relief::None;
		};
		let said = var(pane, PLAN_VAR);
		let Some(back) = said.and_then(|said| handoff::spent(&said, now)) else {
			return Relief::None;
		};
		let own = agent_of(team, at);
		// Until the one that takes over has its chat, the block has the old
		// one's.
		if acp(pane).is_none_or(|chat| chat.split_once(':').is_none_or(|(agent, _)| agent != own)) {
			return Relief::None;
		}
		self.down.ran_out(own, Some(back), now);
		let role = team.members[at].role;
		let mut until = back;
		if role != Role::Lead && team.needs(at) {
			let draws = team.draws(at);
			let other = if role == Role::Builder {
				Role::Reviewer
			} else {
				Role::Builder
			};
			let apart: Vec<&str> = (0..team.members.len())
				.filter(|&at| team.members[at].is_in() && team.members[at].role == other)
				.map(|at| agent_of(team, at))
				.collect();
			let best = if role == Role::Builder {
				MAKERS
			} else {
				THINKERS
			};
			let mut ids: Vec<String> = agents.iter().map(|(id, _)| id.clone()).collect();
			ids.sort_by_key(|id| {
				let place = best.iter().position(|best| best == id);
				(draws && !makes_images(id), apart.contains(&id.as_str()), place.unwrap_or(best.len()))
			});
			match self.down.next(&ids, &[], now) {
				Next::Agent(id) => {
					let command = agents.iter().find(|(agent, _)| *agent == id);
					let command = command.map_or_default(|(_, command)| command.clone());
					return Relief::Agent(id, command);
				},
				Next::Rest(first) => until = until.min(first),
				Next::Nobody => {},
			}
		}
		self.wake_at(until, wake);
		Relief::Rest(until)
	}

	/// Has what the tasks of `team` changed read away from the window's thread,
	/// and the whole folder once they are through, and tells the team what was
	/// found. Whether it changed.
	pub(super) fn read_changes(&mut self, team: &mut Team, wake: &stencil_thread::Wake) -> bool {
		let mut changed = false;
		self.reading.retain(|reading| {
			let Some((stops, paths)) = reading.found.get().filter(|_| reading.team == team.id) else {
				return true;
			};
			let heard = team.looked_at(reading.task, reading.nth, stops.clone(), paths);
			changed |= heard;
			!heard
		});
		for (id, nth) in team.unseen() {
			let same = |r: &Reading| (r.team, r.task, r.nth) == (team.id, id, nth);
			if self.reading.iter().any(same) {
				continue;
			}
			let Some(task) = team.tasks.iter().find(|task| task.id == id) else {
				continue;
			};
			let base = team.alone.as_ref().and_then(|alone| alone.base.clone());
			let (dir, files) = (team.dir.clone(), task.files.clone());
			let found = away(wake, move || {
				let read = || {
					let base = base?;
					let diff = changes::since(&dir, &base, &files)?;
					Some((guard::read(&diff), changes::changed(&dir, &base)?))
				};
				read().unwrap_or_else(|| (vec![Stop::Unread], Vec::new()))
			});
			self
				.reading
				.push(Reading { team: team.id, task: id, nth, found });
		}

		self.over.retain(|(id, plan, found)| {
			let Some(found) = found.get().filter(|_| *id == team.id) else {
				return true;
			};
			team.looked_over(*plan, found.clone());
			changed = true;
			false
		});
		if let Some(plan) = team.to_look_over()
			&& !self
				.over
				.iter()
				.any(|(id, of, _)| (*id, *of) == (team.id, plan))
		{
			let base = team.alone.as_ref().and_then(|alone| alone.base.clone());
			let (dir, tasks) = (team.dir.clone(), team.tasks.clone());
			let found = away(wake, move || {
				let changed = changes::changed(&dir, &base?)?;
				let done = Team::finished(&tasks, &changed);
				let work = changes::record(&dir, done.into_iter().cloned().collect())?;
				Some((changed, work))
			});
			self.over.push((team.id, plan, found));
		}
		changed
	}

	/// Whether git shows the work of `team`, which ended, in the main branch;
	/// `None`: it is being asked.
	fn merged(&mut self, team: &Team, wake: &stencil_thread::Wake) -> Option<bool> {
		let alone = team.alone.as_ref().filter(|alone| alone.unmerged);
		let asked = alone.and_then(|alone| Some((alone.main()?, alone.work.clone()?)));
		let Some(((branch, head), work)) = asked else {
			return Some(false);
		};
		if let Some(at) = self.merges.iter().position(|(id, _)| *id == team.id) {
			let is = *self.merges[at].1.get()?;
			self.merges.swap_remove(at);
			return Some(is);
		}
		let (dir, branch, head) = (team.dir.clone(), branch.to_owned(), head.to_owned());
		let found = away(wake, move || changes::merged(&dir, &branch, &head, &work));
		self.merges.push((team.id, found));
		None
	}
}

/// Finds something out away from the window's thread, which `wake` wakes then.
fn away<T: Send + Sync + 'static>(
	wake: &stencil_thread::Wake,
	find: impl FnOnce() -> T + Send + 'static,
) -> Answer<T> {
	let answer: Answer<T> = Arc::default();
	let (found, wake) = (Arc::clone(&answer), wake.clone());
	stencil_thread::pool(stencil_thread::Qos::User).spawn(move || {
		let _ = found.set(find());
		wake.wake();
	});
	answer
}

/// The id of the agent that is member `at` of `team`.
fn agent_of(team: &Team, at: usize) -> &str {
	let member = &team.members[at];
	let chat = member
		.session
		.as_deref()
		.and_then(|chat| chat.split_once(':'));
	chat.map_or_else(|| crate::view::agent_tiles::id_of(&member.command), |(agent, _)| agent)
}

/// What the program in `pane` says as user variable `name`.
fn var(pane: &Pane, name: &str) -> Option<String> {
	let vars = pane.term.as_ref()?.screen().user_vars();
	vars
		.iter()
		.find(|(var, _)| var == name)
		.map(|(_, value)| value.clone())
}

/// The agents whose chats in `panes` were turned down for their plan, and until
/// when.
fn turned_down(panes: &[Pane], now: Timestamp) -> impl Iterator<Item = (String, Timestamp)> {
	panes.iter().filter_map(move |pane| {
		let until = handoff::spent(&var(pane, PLAN_VAR)?, now)?;
		let chat = acp(pane)?;
		let (agent, _) = chat.split_once(':')?;
		Some((agent.to_owned(), until))
	})
}

/// The time now, where the user is.
fn now() -> Zoned {
	stencil_time::clock::now().to_zoned(stencil_time::clock::zone())
}

impl Session {
	/// The jobs a team does by itself, in the order they were made.
	pub fn jobs(&self) -> &[Job] {
		self.rounds.jobs.list()
	}

	/// Has `jobs` kept.
	#[cfg(test)]
	pub(crate) fn pretend_jobs(&mut self, jobs: Vec<Job>) {
		self.change_jobs(|kept| *kept = jobs).expect("kept");
	}

	/// Keeps a new job: `goal`, which `members` work toward in `dir` at its
	/// times, changing `files` there alone and spending `units` of Google Colab.
	///
	/// # Errors
	/// When it cannot be written down.
	pub fn add_job(
		&mut self,
		goal: String,
		dir: PathBuf,
		members: Vec<Seat>,
		files: Vec<String>,
		when: Option<When>,
		units: f32,
	) -> Result<(), String> {
		let now = stencil_time::clock::now();
		self.change_jobs(|jobs| {
			let id = jobs.iter().map(|job| job.id).max().unwrap_or_default() + 1;
			let mut job = Job::new(id, goal, dir, members, when, now);
			(job.files, job.units) = (files, units);
			jobs.push(job);
		})?;
		// A quiet window would not look before its time is over.
		self.waker().wake();
		Ok(())
	}

	/// Job `id` starts no rounds for now, or does so again: its times while it
	/// was `paused` were not missed.
	///
	/// # Errors
	/// When that cannot be written down.
	pub fn pause_job(&mut self, id: u32, paused: bool) -> Result<(), String> {
		let now = stencil_time::clock::now();
		self.change_jobs(|jobs| {
			if let Some(job) = jobs.iter_mut().find(|job| job.id == id) {
				job.pause(paused, now);
			}
		})
	}

	/// Forgets job `id`. A round at work goes on.
	///
	/// # Errors
	/// When that cannot be written down.
	pub fn delete_job(&mut self, id: u32) -> Result<(), String> {
		self.change_jobs(|jobs| jobs.retain(|job| job.id != id))
	}

	/// Starts a round of job `id` now, unless one is at work.
	///
	/// # Errors
	/// When that cannot be written down.
	pub fn start_job(&mut self, id: u32) -> Result<(), String> {
		// A window that just opened has not read them yet.
		self.rounds.jobs.look();
		self.end_lost();
		let now = stencil_time::clock::now();
		let started = self.change_jobs(|jobs| {
			let mut jobs = jobs.iter_mut();
			jobs
				.find(|job| job.id == id)
				.is_some_and(|job| job.start(now))
		})?;
		if started {
			self.look_before(id);
		}
		Ok(())
	}

	/// The team of `round` of job `job`, as it is or as it ended.
	pub fn round_team(&self, job: &Job, round: &Round) -> Option<Team> {
		let id = round.team?;
		if let Some(team) = self.team(id) {
			return Some(team.clone());
		}
		let root = self.kept.root()?;
		Some(ledger::find(root, &job.dir, id)?.0)
	}

	/// Whether a team works here with nobody there: the computer has to stay
	/// awake.
	pub fn works_alone(&self) -> bool {
		!self.rounds.starting.is_empty()
			|| self.teams.iter().any(|team| {
				let job = team.alone.as_ref().map(|alone| alone.job);
				team.live() && job.is_some() || job.is_some_and(|job| self.at_work(job, team.id))
			})
	}

	/// Whether team number `team` is the round of job `job` at work.
	fn at_work(&self, job: u32, team: u64) -> bool {
		let job = self.jobs().iter().find(|kept| kept.id == job);
		job.and_then(Job::at_work)
			.is_some_and(|round| round.team == Some(team))
	}

	fn change_jobs<T>(&mut self, change: impl FnOnce(&mut Vec<Job>) -> T) -> Result<T, String> {
		let changed = self.rounds.jobs.change(change);
		self.touch();
		changed.map_err(|error| {
			tracing::error!(%error, "cannot keep the jobs");
			error.to_string()
		})
	}

	/// Starts the rounds that are due and puts on record those that ended.
	/// Whether anything changed.
	pub(super) fn poll_rounds(&mut self) -> bool {
		let clock = stencil_time::clock::instant();
		let looked = self.rounds.looked;
		let mut changed = false;
		if looked.is_none_or(|(at, _)| clock.duration_since(at) >= LOOK) {
			self.rounds.looked = Some((clock, looked.map_or(clock, |(_, first)| first)));
			changed |= self.rounds.jobs.look();
			self.end_lost();
			changed |= self.take_turns();
		}
		let now = now();
		changed |= self.end_late(now.timestamp());
		let failed = self.rounds.failed.is_some_and(|at| at > now.timestamp());
		let comes = |job: &Job| job.next(&now).is_some_and(|at| at <= now.timestamp());
		if !failed && self.jobs().iter().any(comes) {
			self.end_lost();
			let due = self.change_jobs(|jobs| {
				let due = jobs
					.iter_mut()
					.filter_map(|job| job.due(&now).then_some(job.id));
				due.collect::<Vec<_>>()
			});
			match due {
				Ok(due) => {
					for id in due {
						self.look_before(id);
					}
				},
				Err(_) => {
					self.rounds.failed = Some(now.timestamp() + SignedDuration::from_secs(30));
				},
			}
			changed = true;
		}
		changed |= self.begin_rounds();
		if self.end_rounds() {
			changed = true;
			self.take_turns();
		}
		let next = self.jobs().iter().filter_map(|job| job.next(&now)).min();
		let mut next = next.into_iter().chain(self.rounds.failed).max();
		if self.works_alone() || self.jobs().iter().any(|job| job.waits) {
			// Nobody else may wake the window all night.
			let soon = now.timestamp() + SignedDuration::from_secs(LOOK.as_secs().cast_signed());
			next = Some(next.map_or(soon, |next| next.min(soon)));
		}
		if let Some(next) = next {
			let wake = self.waker();
			self.rounds.wake_at(next, &wake);
		}
		changed
	}

	/// Looks at the folder of job `id` before its round starts there.
	fn look_before(&mut self, id: u32) {
		let Some(job) = self.jobs().iter().find(|job| job.id == id) else {
			return;
		};
		let dir = job.dir.clone();
		let found = away(&self.waker(), move || changes::start(&dir));
		self.rounds.starting.push((id, found));
	}

	/// Whether the round of job `id` may work in `repo` now: it has it to itself
	/// from then on, or waits for its turn.
	fn claim(&mut self, id: u32, repo: &Path) -> bool {
		// One whose job is gone may be at work here all the same.
		let at_work = |alone: &Alone| !alone.left && alone.repo == repo;
		let here = self
			.teams
			.iter()
			.any(|team| team.alone.as_ref().is_some_and(at_work));
		let claimed = self.change_jobs(|jobs| {
			let taken = here || jobs.iter().any(|job| job.id != id && job.works_in(repo));
			let mut jobs = jobs.iter_mut();
			let Some(job) = jobs.find(|job| job.id == id && job.at_work().is_some()) else {
				return false;
			};
			(job.repo, job.waits) = (Some(repo.to_owned()), taken);
			if let Some(round) = job.round().filter(|_| !taken) {
				round.at = stencil_time::clock::now();
			}
			!taken
		});
		claimed.unwrap_or_default()
	}

	/// Starts the rounds that waited for another one in their repository, once
	/// that is over; one that waited too long is skipped.
	fn take_turns(&mut self) -> bool {
		let now = stencil_time::clock::now();
		let waiting = self.jobs().iter().filter(|job| job.waits);
		let waiting: Vec<_> = waiting
			.filter_map(|job| Some((job.id, job.repo.clone()?, job.at_work()?.at)))
			.collect();
		let any = !waiting.is_empty();
		for (id, repo, since) in waiting {
			if now.duration_since(since) > LONGEST {
				let _ = self.change_jobs(|jobs| {
					if let Some(job) = jobs.iter_mut().find(|job| job.id == id) {
						job.waits = false;
						job.ended(Came::Busy);
					}
				});
			} else if self.claim(id, &repo) {
				self.look_before(id);
			}
		}
		any
	}

	/// Ends the rounds that go on for too long: an agent hangs, or no plan
	/// starts over.
	fn end_late(&mut self, now: Timestamp) -> bool {
		let late = |team: &&mut Team| {
			let alone = team.alone.as_ref().filter(|_| team.live());
			alone.is_some_and(|a| a.began_before(LONGEST.as_secs(), now.as_second()))
		};
		let mut any = false;
		for team in self.teams.iter_mut().filter(late) {
			team.give_up();
			any = true;
		}
		if any {
			self.keep_team();
		}
		any
	}

	/// Starts the rounds whose folder was looked at.
	fn begin_rounds(&mut self) -> bool {
		let mut began = Vec::new();
		self.rounds.starting.retain(|(id, found)| {
			let found = found.get().map(|found| (*id, found.clone()));
			let waits = found.is_none();
			began.extend(found);
			waits
		});
		let any = !began.is_empty();
		for (id, before) in began {
			let Some(job) = self.jobs().iter().find(|job| job.id == id).cloned() else {
				continue;
			};
			if let Some(before) = &before
				&& !job.works_in(&before.repo)
			{
				// What another round there still changed is not this one's: it
				// looks again once it has the repository to itself.
				if self.claim(id, &before.repo) {
					self.look_before(id);
				}
				continue;
			}
			let team = match before {
				Some(before) => self.begin_round(&job, before).map_err(|error| {
					tracing::error!(error, "cannot start a round of a job");
					Came::Failed
				}),
				None => Err(Came::NoGit),
			};
			let _ = self.change_jobs(|jobs| {
				let mut jobs = jobs.iter_mut();
				let Some(job) = jobs.find(|job| job.id == id) else {
					return;
				};
				match team {
					Ok(team) => {
						if let Some(round) = job.round() {
							round.team = Some(team);
						}
					},
					Err(came) => job.ended(came),
				}
			});
		}
		any
	}

	/// Starts a round of `job` in its folder, which was so `before`; the number
	/// of its team. The keyboard and the tab shown stay where they are. The
	/// blocks its last round left go, unless the user is at them.
	fn begin_round(&mut self, job: &Job, before: Start) -> Result<u64, &'static str> {
		if !job.members.iter().all(|seat| alone::fits(&seat.command)) {
			return Err("an agent of the job cannot be held to what the user approved");
		}
		let shown = self.visible();
		let last = job.rounds.iter().find(|round| round.team.is_some());
		let last = last.and_then(|round| self.round_team(job, round));
		let ended = self.teams.iter().filter(|team| {
			let its = team.alone.as_ref().is_some_and(|alone| alone.job == job.id);
			its && !team.live()
		});
		let left: Vec<u64> = ended
			.chain(&last)
			.flat_map(|team| {
				let members = team.members.iter().filter_map(|member| {
					let pane = self.pane(member.pane)?;
					// Another chat may be in there by now.
					let its = member.session.is_none() || acp(pane) == member.session;
					its.then_some(pane.id)
				});
				members.chain(self.room(team.id))
			})
			.filter(|id| !shown.contains(id))
			.filter(|&id| self.pane(id).is_some_and(|pane| !pane.working()))
			.collect();
		for id in left {
			self.close_pane(id);
		}

		let mut alone = Alone::new(job.id, job.files.clone());
		alone.before = before.changed;
		alone.base = Some(before.base);
		(alone.repo, alone.branch, alone.head) = (before.repo, before.branch, before.head);
		alone.began = Some(stencil_time::clock::now().as_second());
		alone.units.most = job.units;
		let members = job.members.iter().map(|seat| {
			let flag = alone.flag(crate::view::agent_tiles::id_of(&seat.command));
			(seat.name.clone(), seat.role, format!("{}{flag}", seat.command))
		});
		let members = members.collect();
		self.start_alone(job.goal.clone(), job.dir.clone(), members, alone)
	}

	/// Puts on record what became of the rounds whose team ended, once their
	/// lead has nothing more to do or took too long, and leaves their chats to
	/// the user. A round whose job is gone leaves them as well.
	fn end_rounds(&mut self) -> bool {
		let now = stencil_time::clock::now().as_second();
		let ended = self.teams.iter().filter(|team| {
			let Some(alone) = team.alone.as_ref().filter(|alone| !alone.left) else {
				return false;
			};
			let rests = self.pane(team.members[0].pane).is_none_or(|pane| {
				let handed = pane.agent.prompt.is_some() || pane.agent.pending;
				exited(pane) || pane.agent_ended() || !(handed || state(pane) == "working")
			});
			!team.live() && (rests || alone.began_before(LONGEST.as_secs(), now))
		});
		let ended: Vec<u64> = ended.map(|team| team.id).collect();
		let wake = self.waker();
		let mut any = false;
		for id in ended {
			let Some(team) = self.teams.iter_mut().find(|team| team.id == id) else {
				continue;
			};
			let Some(merged) = self.rounds.merged(team, &wake) else {
				continue;
			};
			team.merged(merged);
			let Some(alone) = &mut team.alone else {
				continue;
			};
			alone.left = true;
			let (job, team) = (alone.job, team.clone());
			self.keep_team();
			if self.at_work(job, id) {
				self.end_round(job, &team);
			}
			let (done, left) = counts(&team);
			let goal = team.goal.lines().next().unwrap_or_default();
			let said = stencil_i18n::tr!("stage.team.round_over", done = done, left = left);
			self.record(team.members[0].pane, Alert::Finished, format!("{said} · {goal}"));
			self.leave_chats(&team);
			any = true;
		}
		any
	}

	fn end_round(&mut self, job: u32, team: &Team) {
		let (done, left) = counts(team);
		let came = match team.phase {
			Phase::Stopped => Came::Stopped,
			_ if team.alone.as_ref().is_some_and(|alone| alone.unmerged) => Came::Unmerged,
			_ if left > 0 => Came::Partly,
			_ if done == 0 => Came::Nothing,
			_ => Came::Done,
		};
		let _ = self.change_jobs(|jobs| {
			let job = jobs.iter_mut().find(|kept| kept.id == job);
			if let Some(round) = job.and_then(Job::round).filter(|r| r.team == Some(team.id)) {
				(round.came, round.done, round.left) = (came, done, left);
			}
		});
	}

	/// The chats of `team`, whose round is over, answer for the user no more:
	/// the lead's takes itself up again as one that asks. The others' blocks and
	/// the team's room close, unless the user is at them: the job's summary has
	/// all of it.
	fn leave_chats(&mut self, team: &Team) {
		let shown = self.visible();
		if let Some(room) = self.room(team.id).filter(|room| !shown.contains(room)) {
			self.close_pane(room);
		}
		for (at, member) in team.members.iter().enumerate() {
			let Some(pane) = self.pane(member.pane).filter(|pane| !exited(pane)) else {
				continue;
			};
			let id = pane.id;
			if at > 0 && !shown.contains(&id) {
				self.close_pane(id);
				continue;
			}
			let Some(SessionHandle::Acp(chat)) = pane.reported_chat() else {
				continue;
			};
			if let Some(pane) = self.pane_mut(id) {
				pane.agent.command = Some(format!("tern acp --resume {chat}"));
				self.restart(id);
			}
		}
	}

	/// The rounds on record as at work that no window has a team for are over.
	/// After Tern was opened, its other windows get a while to take up theirs.
	fn end_lost(&mut self) {
		let clock = stencil_time::clock::instant();
		let first = self.rounds.looked.map_or(clock, |(_, first)| first);
		if clock.duration_since(first) < OPENING {
			return;
		}
		let now = stencil_time::clock::now();
		let lost = self.jobs().iter().filter_map(|job| {
			let round = job.at_work()?;
			if job.waits || self.rounds.starting.iter().any(|(id, _)| *id == job.id) {
				return None;
			}
			let Some(id) = round.team else {
				// Another window may be about to start it.
				let old = now.duration_since(round.at) > SignedDuration::from_mins(1);
				return old.then_some((job.id, None));
			};
			if self.team(id).is_some() {
				return None;
			}
			let found = self
				.kept
				.root()
				.and_then(|root| ledger::find(root, &job.dir, id));
			match found {
				Some((_, true)) => None,
				found => Some((job.id, found.map(|_| (job.dir.clone(), id)))),
			}
		});
		let lost: Vec<(u32, Option<(PathBuf, u64)>)> = lost.collect();
		for (id, team) in lost {
			// Its summary is read from there.
			let root = self.kept.root().zip(team);
			let team = root.and_then(|(root, (dir, team))| {
				ledger::settle(root, &dir, team, |team| {
					if team.live() {
						team.give_up();
					}
				})
			});
			if let Some(team) = team {
				self.end_round(id, &team);
				continue;
			}
			let _ = self.change_jobs(|jobs| {
				if let Some(job) = jobs.iter_mut().find(|job| job.id == id) {
					job.ended(Came::Failed);
				}
			});
		}
	}

	/// The installed agents that can work with nobody there ([`alone::fits`]),
	/// each with its command.
	pub(super) fn stand_ins(&self) -> Vec<(String, String)> {
		let agents = self.agents.list().iter().filter(|agent| agent.available);
		agents
			.map(|agent| (agent.id.clone(), crate::agents::acp_command(&agent.id)))
			.filter(|(_, command)| alone::fits(command))
			.collect()
	}

	/// The installed agents, each with its command: who can go on for another
	/// in a team whose user is there.
	pub(super) fn others(&self) -> Vec<(String, String)> {
		let agents = self.agents.list().iter().filter(|agent| agent.available);
		agents
			.map(|agent| (agent.id.clone(), crate::agents::acp_command(&agent.id)))
			.collect()
	}

	/// Puts on record which agents turned work down for their plan, in any
	/// chat of the window.
	pub(super) fn note_spent(&mut self) {
		let now = stencil_time::clock::now();
		for (agent, until) in turned_down(&self.panes, now) {
			self.rounds.down.ran_out(&agent, Some(until), now);
		}
	}

	/// Until when agent `id` cannot work, as its plan is used up; `None`: it
	/// can, as far as the window knows.
	pub fn spent_until(&self, id: &str) -> Option<Timestamp> {
		let now = stencil_time::clock::now();
		let said = turned_down(&self.panes, now).filter(|(agent, _)| agent == id);
		said
			.map(|(_, until)| until)
			.chain(self.rounds.down.rests(id, now))
			.max()
	}

	/// Has the window look at `team` again at `until`, when its members `held`
	/// may work again. A round in which nobody else works ends if that is later
	/// than it may go on.
	pub(super) fn rest_until(&mut self, team: &mut Team, until: Timestamp, held: &[usize]) {
		let alone = team.alone.as_ref();
		let long = alone.is_some_and(|a| a.began_before(LONGEST.as_secs(), until.as_second()));
		// One that just took over is about to work.
		let works = |at: usize| team.at_work(at) || !team.members[at].settled;
		if long && !(0..team.members.len()).any(|at| !held.contains(&at) && works(at)) {
			team.give_up();
			return;
		}
		let wake = self.waker();
		self.rounds.wake_at(until, &wake);
	}
}

/// How many tasks of `team` are done, and how many are left for the user.
fn counts(team: &Team) -> (usize, usize) {
	team
		.done_of()
		.map_or_default(|(done, all)| (done, all - done))
}
