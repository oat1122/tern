//! The jobs a team does by itself ([`crate::auto`]) over the window's blocks:
//! starting a round at its time or when the user says so, reading what its
//! tasks changed, passing the work of an agent whose plan is used up to
//! another, and putting on record what became of the round.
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
	team::tree_of,
};
use crate::{
	auto::{
		changes,
		guard::{self, Stop},
		handoff::{self, Next, Plans},
		job::{Came, Job, Round},
		store::Jobs,
	},
	plugins::{cx::agents::state, ops::agents::exited},
	team::{
		Phase, Role, Team,
		alone::Alone,
		crew::{MAKERS, Seat, THINKERS},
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
/// The longest a round rests for the agents' plans to start over.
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
	starting: Vec<(u32, Answer<Option<Before>>)>,
	/// Tasks whose changes are being read.
	reading:  Vec<Reading>,
	/// Which agents used up their plans.
	plans:    Plans,
	/// Members that ask for something, by their block, and since when.
	asking:   Vec<(u64, Timestamp)>,
	/// When the window wakes next to see to all this.
	alarm:    Option<(Timestamp, tokio::task::AbortHandle)>,
}

/// What a thread finds out, once it did.
type Answer<T> = Arc<OnceLock<T>>;

/// A job's folder before its round.
#[derive(Clone)]
struct Before {
	/// Paths with changes nobody committed.
	changed: Vec<String>,
	/// All of it, as a git tree.
	base:    String,
}

/// A task whose changes are being read.
struct Reading {
	team:  u64,
	task:  u32,
	/// How often it was handed in by then.
	nth:   u32,
	found: Answer<Vec<Stop>>,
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

	/// What is to happen with member `at` of `team`, which runs in `pane`;
	/// `None`: its program ended and does not come back. `agents` are those
	/// installed that can answer for the user, with their commands.
	pub(super) fn relief(
		&mut self,
		agents: &[(String, String)],
		team: &Team,
		at: usize,
		pane: Option<&Pane>,
		wake: &stencil_thread::Wake,
	) -> Relief {
		let Some(alone) = &team.alone else {
			return Relief::None;
		};
		let now = stencil_time::clock::now();
		let own = agent_of(team, at);
		let said = pane.and_then(|pane| var(pane, PLAN_VAR));
		let (used, resets) = handoff::read(&said.unwrap_or_default(), now);
		self.plans.used(own, used, resets, now);
		let asks = |pane: &Pane| state(pane) == "waiting_input";
		let ended = match pane {
			Some(pane) => self.stuck(pane.id, asks(pane), wake),
			None => true,
		};
		if ended {
			self.plans.ran_out(own, None, now);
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
		match self.plans.next(&ids, &apart, now) {
			Next::Agent(id) => {
				let command = agents.iter().find(|(agent, _)| *agent == id);
				let command = command.map_or_default(|(_, command)| command.clone());
				Relief::Agent(id, command + &alone.flag())
			},
			_ if ended => Relief::Gone,
			Next::Rest(until) => Relief::Rest(until.min(rests)),
			Next::Nobody => Relief::Rest(rests),
		}
	}

	/// Has what the tasks of `team` changed read away from the window's thread,
	/// and tells the team what was found. Whether it changed.
	pub(super) fn read_changes(&mut self, team: &mut Team, wake: &stencil_thread::Wake) -> bool {
		let mut changed = false;
		self.reading.retain(|reading| {
			let Some(stops) = reading.found.get().filter(|_| reading.team == team.id) else {
				return true;
			};
			let heard = team.looked_at(reading.task, reading.nth, stops.clone());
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
				let diff = base.and_then(|base| changes::since(&dir, &base, &files));
				diff.map_or_else(|| vec![Stop::Unread], |diff| guard::read(&diff))
			});
			self
				.reading
				.push(Reading { team: team.id, task: id, nth, found });
		}
		changed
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

/// Whether `command` runs a chat that can answer for the user.
fn answers(command: &str) -> bool {
	command.starts_with(&crate::agents::acp_command(""))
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
		})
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
		}
		let now = now();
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
		changed |= self.end_rounds();
		let next = self.jobs().iter().filter_map(|job| job.next(&now)).min();
		if let Some(next) = next.into_iter().chain(self.rounds.failed).max() {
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
		let found = away(&self.waker(), move || {
			let base = changes::snapshot(&dir)?;
			Some(Before { changed: tree_of(&dir)?.changed, base })
		});
		self.rounds.starting.push((id, found));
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
	fn begin_round(&mut self, job: &Job, before: Before) -> Result<u64, &'static str> {
		let shown = self.visible();
		let ended = self.teams.iter().filter(|team| {
			let its = team.alone.as_ref().is_some_and(|alone| alone.job == job.id);
			its && !team.live()
		});
		let left: Vec<u64> = ended
			.flat_map(|team| {
				let members = team.members.iter().map(|member| member.pane);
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
		alone.units.most = job.units;
		let members = job.members.iter().map(|seat| {
			let mut command = seat.command.clone();
			if answers(&command) {
				command.push_str(&alone.flag());
			}
			(seat.name.clone(), seat.role, command)
		});
		let members = members.collect();
		self.start_alone(job.goal.clone(), job.dir.clone(), members, alone)
	}

	/// Puts on record what became of the rounds whose team ended, once their
	/// lead has nothing more to do, and leaves their chats to the user.
	fn end_rounds(&mut self) -> bool {
		let ended = self.teams.iter().filter_map(|team| {
			let job = team.alone.as_ref()?.job;
			let rests = self.pane(team.members[0].pane).is_none_or(|pane| {
				let handed = pane.agent.prompt.is_some() || pane.agent.pending;
				exited(pane) || pane.agent_ended() || !(handed || state(pane) == "working")
			});
			(!team.live() && rests && self.at_work(job, team.id)).then(|| (job, team.clone()))
		});
		let ended: Vec<(u32, Team)> = ended.collect();
		for (job, team) in &ended {
			self.end_round(*job, team);
			let lead = team.members[0].pane;
			let (done, left) = counts(team);
			let goal = team.goal.lines().next().unwrap_or_default();
			let said = stencil_i18n::tr!("stage.team.round_over", done = done, left = left);
			self.record(lead, Alert::Finished, format!("{said} · {goal}"));
			self.leave_chats(team);
		}
		!ended.is_empty()
	}

	fn end_round(&mut self, job: u32, team: &Team) {
		let (done, left) = counts(team);
		let came = match team.phase {
			Phase::Stopped => Came::Stopped,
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
	/// the lead's takes itself up again as one that asks. The others' blocks
	/// close, unless the user is at them.
	fn leave_chats(&mut self, team: &Team) {
		let shown = self.visible();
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
			if self.rounds.starting.iter().any(|(id, _)| *id == job.id) {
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
				found => Some((job.id, found.map(|(team, _)| team))),
			}
		});
		let lost: Vec<(u32, Option<Team>)> = lost.collect();
		for (id, team) in lost {
			if let Some(mut team) = team {
				if team.live() {
					team.give_up();
				}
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

	/// The installed agents whose chats can answer for the user, each with its
	/// command.
	pub(super) fn stand_ins(&self) -> Vec<(String, String)> {
		let agents = self.agents.list().iter().filter(|agent| agent.available);
		agents
			.map(|agent| (agent.id.clone(), crate::agents::acp_command(&agent.id)))
			.collect()
	}

	/// Has the window look at `team` again at `until`, when its members `held`
	/// may work again. A round in which nobody else works ends if that is too
	/// long to rest.
	pub(super) fn rest_until(&mut self, team: &mut Team, until: Timestamp, held: &[usize]) {
		let long = until.duration_since(stencil_time::clock::now()) > LONGEST;
		if long && !(0..team.members.len()).any(|at| !held.contains(&at) && team.at_work(at)) {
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
