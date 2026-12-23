//! A team that works while nobody is there to answer it.
//!
//! The user approved beforehand what it may change ([`Alone`]), and that alone:
//! the plan starts by itself as far as it stays inside. Whatever else would
//! wait for the user is settled among the agents or left for the morning:
//!
//! - A task that cannot go on is talked over once. The reviewer says what it
//!   would do before it hears anyone, and the lead decides ([`Talk`]).
//! - One that still cannot, that is outside, or that changed what a user would
//!   want to be asked about ([`crate::auto::guard`]), is put aside ([`Aside`])
//!   and the others go on.
//! - A team that only talks goes on once; if still no task gets done, or it
//!   falls silent, it leaves what is open to the user and sums up the rest.
//! - One whose members don't come back waits for them, but not for long; one
//!   that cannot be written down ends.
//!
//! What is finished goes into the project's main branch only if the folder was
//! on it and nothing changed that is not a finished task's alone
//! ([`Team::looked_over`]). Git says afterwards whether it did
//! ([`Alone::unmerged`]), not the lead.

use std::{borrow::Cow, fmt::Write as _, path::PathBuf};

use serde::{Deserialize, Serialize};
use stencil_i18n::tr;

use super::{Act, Phase, Role, Said, Task, TaskState, Team, Word, keep, machines};
use crate::auto::guard::Stop;

/// How often a team may go on past the most messages it may send.
const EXTRA: u8 = 1;

/// How long the agents have to fetch what is on a Google Colab machine before
/// Tern shuts it down, in seconds.
const FETCH: i64 = 600;
/// A machine first seen started at most so many seconds ago.
const UNSEEN: i64 = 60;

/// How long it waits for members that are away, in seconds.
const AWAY: i64 = 600;
/// How long a command that checks a task may run, in seconds.
const CHECK: u64 = 3600;
/// How many files the lead is told by their names.
const LISTED: usize = 200;
/// What a project's main branch is called.
const MAIN: [&str; 2] = ["main", "master"];

/// What a team may do while nobody is there.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Alone {
	/// The number of the job it is a round of ([`crate::auto::job::Job::id`]).
	pub job:           u32,
	/// What it may change, as paths in its folder; empty: all of it.
	pub files:         Vec<String>,
	/// Paths that had changes nobody committed before it began.
	pub before:        Vec<String>,
	/// The folder as it was then, as a git tree; what tasks change is read
	/// against it ([`Team::unseen`]). `None`: nobody reads it.
	#[serde(default)]
	pub base:          Option<String>,
	/// The repository it works in, which it has to itself.
	#[serde(default)]
	pub repo:          PathBuf,
	/// The branch the folder was on, if any.
	#[serde(default)]
	pub branch:        Option<String>,
	/// The commit it was at.
	#[serde(default)]
	pub head:          Option<String>,
	/// When it began, in Unix seconds.
	#[serde(default)]
	pub began:         Option<i64>,
	/// Files that changed meanwhile and are not a finished task's alone.
	#[serde(default)]
	pub strays:        Vec<String>,
	/// What the finished tasks changed, as it was once all were through.
	#[serde(default)]
	pub work:          Option<Work>,
	/// What is done is not in the main branch, as far as git showed yet.
	#[serde(default)]
	pub unmerged:      bool,
	/// The round is on record and its chats ask the user again.
	#[serde(default)]
	pub left:          bool,
	/// How much of its plan each agent said it had used last, in percent.
	#[serde(default)]
	pub plans:         Vec<(String, u8)>,
	/// Its Google Colab units.
	#[serde(default)]
	pub units:         Units,
	/// Google Colab machines that ran before; `None`: nobody looked yet.
	#[serde(default)]
	known:             Option<Vec<String>>,
	/// Those that run since without a name that says whose they are.
	#[serde(default)]
	pub others:        Vec<String>,
	/// Over which plan ([`Team::to_look_over`]) the whole folder was looked at.
	#[serde(default)]
	looked:            Option<u32>,
	/// Why it paused by itself, but for too many messages, and when.
	#[serde(default)]
	pub(super) paused: Option<(Said, i64)>,
	/// How often it went on past the most messages since a task was done.
	extra:             u8,
}

/// The Google Colab compute units of a round.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Units {
	/// How many it may spend.
	pub most:  f32,
	/// How many it spent, at most: Colab tells one rate for all machines of an
	/// account.
	pub spent: f32,
	/// Other machines ran at the same time, so it may be less.
	pub mixed: bool,
	/// Up to when they are counted, in Unix seconds, while a machine runs.
	#[serde(default)]
	counted:   Option<i64>,
	/// Since when the agents know that they are used up.
	#[serde(default)]
	over:      Option<i64>,
}

/// Files as they were at one time.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Work {
	/// The files.
	pub paths: Vec<String>,
	/// A git tree that has them.
	pub tree:  String,
}

/// How far a task that cannot go on was talked over.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Talk {
	/// It never was.
	#[default]
	None,
	/// The reviewer is asked what it would do.
	Reviewer,
	/// The lead is asked to decide.
	Lead,
	/// It was: a second time, the task is put aside.
	Over,
}

/// Why a task was left for the user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Aside {
	/// It is about files nobody approved.
	Outside,
	/// The team could not settle it; [`Task::note`] says what it needs.
	Stuck,
	/// It changed what the user has to see first.
	Changed(Vec<Stop>),
	/// The team ended before it was done.
	Unfinished,
}

impl Aside {
	/// Why, for the user.
	pub fn words(&self) -> Cow<'static, str> {
		match self {
			Self::Outside => tr!("stage.team.aside_outside"),
			Self::Stuck => tr!("stage.team.aside_stuck"),
			Self::Changed(_) => tr!("stage.team.aside_changed"),
			Self::Unfinished => tr!("stage.team.aside_unfinished"),
		}
	}
}

impl Aside {
	/// Why, for the team's lead.
	pub(super) fn text(&self) -> String {
		match self {
			Self::Outside => String::from("it needs files the user did not approve"),
			Self::Stuck => String::from("the team could not settle it"),
			Self::Changed(stops) => stops.iter().map(Stop::text).collect::<Vec<_>>().join("; "),
			Self::Unfinished => String::from("the team did not get to its end"),
		}
	}
}

impl Alone {
	/// A round of job `job`, which may change `files` ([`Self::files`]).
	pub fn new(job: u32, files: Vec<String>) -> Self {
		Self { job, files, ..Self::default() }
	}

	/// What has `tern acp` answer for the user ([`tern_acpchat::Alone`]) and
	/// `agent` ask before it does anything, to put behind its command. Those
	/// without such a mode do not work in a team by itself.
	pub fn flag(&self, agent: &str) -> String {
		let files = if self.files.is_empty() {
			String::from(".")
		} else {
			self.files.join(",")
		};
		let mode = asking_mode(agent).map_or_default(|mode| format!(" --mode={mode}"));
		format!(" --alone={}{mode}", crate::browse::quote(&files))
	}

	/// Whether a task may change `path`.
	fn holds(&self, path: &str) -> bool {
		!up(path)
			&& !std::path::Path::new(path).has_root()
			&& (self.files.is_empty() || self.files.iter().any(|file| inside(path, file)))
	}

	/// The project's main branch and the commit it was at, if the folder was on
	/// it: what is finished may go in there.
	pub fn main(&self) -> Option<(&str, &str)> {
		let branch = self.branch.as_deref().filter(|name| MAIN.contains(name))?;
		Some((branch, self.head.as_deref()?))
	}

	/// Whether it began more than `most` seconds before `now`.
	pub fn began_before(&self, most: i64, now: i64) -> bool {
		self.began.is_some_and(|began| now - began > most)
	}
}

impl Team {
	/// This new team works by itself, within `alone`.
	pub fn by_itself(mut self, alone: Alone) -> Self {
		self.alone = Some(alone);
		let lead = self.with_role(Role::Lead);
		let brief = Word { task: Some(0), ..self.lead_brief().into() };
		self.members[lead].queue = [brief].into();
		self
	}

	/// Sees to what would wait for the user, if nobody is there. Whether
	/// anything changed.
	pub fn see_to_itself(&mut self) -> bool {
		if self.alone.is_none() || !self.live() {
			return false;
		}
		if self.phase == Phase::Paused {
			// The user is back and paused it.
			if !self.halted {
				return false;
			}
			let alone = self.alone.as_mut().expect("a team by itself");
			match alone.paused {
				// Work that is not on record is not to go on.
				Some((Said::Unsaved, _)) => {
					self.give_up();
					return true;
				},
				Some((Said::Away, since)) => {
					let back = |m: &super::Member| m.settled || m.gone;
					if self.members.iter().all(back) {
						self.set_paused(false);
						return true;
					}
					if super::now() - since <= AWAY {
						return false;
					}
					if self.members[self.with_role(Role::Lead)].settled {
						self.wind_up();
					} else {
						self.give_up();
					}
					return true;
				},
				_ => {},
			}
			if alone.extra < EXTRA {
				alone.extra += 1;
				self.set_paused(false);
			} else {
				self.wind_up();
			}
			return true;
		}
		if self.stalled {
			self.wind_up();
			return true;
		}
		let approved = self.start_plan();
		self.talk_over() || approved
	}

	/// A task is done: a team by itself may talk past the most messages again.
	pub(super) fn got_on(&mut self) {
		if let Some(alone) = &mut self.alone {
			alone.extra = 0;
		}
	}

	/// The part of a complete plan inside what was approved starts; the rest is
	/// put aside.
	fn start_plan(&mut self) -> bool {
		if !self.awaits_approval() {
			return false;
		}
		let alone = self.alone.clone().unwrap_or_default();
		for at in 0..self.tasks.len() {
			let task = &mut self.tasks[at];
			if task.state != TaskState::Proposed {
				continue;
			}
			if task.files.is_empty() {
				task.files.clone_from(&alone.files);
			}
			if !task.files.iter().all(|file| alone.holds(file)) {
				self.put_aside(at, Aside::Outside);
			}
		}
		if self.awaits_approval() {
			self.approve_plan();
		} else {
			self.ready = false;
			self.close();
		}
		true
	}

	/// Takes every task that cannot go on a step further.
	fn talk_over(&mut self) -> bool {
		let mut changed = false;
		for at in 0..self.tasks.len() {
			let task = &self.tasks[at];
			if task.state != TaskState::Blocked || task.aside.is_some() {
				continue;
			}
			let reviewer = self.with_role(Role::Reviewer);
			let lead = self.with_role(Role::Lead);
			let quiet = |at: usize| {
				let member = &self.members[at];
				member.gone || !member.busy && member.queue.is_empty()
			};
			match task.talk {
				_ if !self.can_go_on(task) => self.put_aside(at, Aside::Stuck),
				Talk::None if self.blocked_by(task.id) == Some(reviewer) => self.ask_lead(at),
				Talk::None => self.ask_reviewer(at),
				// It ended its turn without a word.
				Talk::Reviewer if quiet(reviewer) => self.ask_lead(at),
				Talk::Lead if quiet(lead) => self.put_aside(at, Aside::Stuck),
				Talk::Over => self.put_aside(at, Aside::Stuck),
				Talk::Reviewer | Talk::Lead => continue,
			}
			changed = true;
		}
		changed
	}

	/// Who said last that task `id` cannot go on.
	fn blocked_by(&self, id: u32) -> Option<usize> {
		let mut said = self.log.iter().rev();
		said.find(|line| line.said == Said::Blocked(id))?.from
	}

	fn ask_reviewer(&mut self, at: usize) {
		let task = &mut self.tasks[at];
		task.talk = Talk::Reviewer;
		let id = task.id;
		let text = format!(
			"Task {id} cannot go on, and nobody is there to ask. Say what you would do about it with \
			 `tern team advise {id} \"…\"`; look at the project rather than guess, change nothing, \
			 and end your turn. The lead decides.\n\nThe task: {}\n\nWhat stops it: {}",
			task.text, task.note
		);
		let reviewer = self.with_role(Role::Reviewer);
		self.members[reviewer].queue.push_back(text.into());
	}

	fn ask_lead(&mut self, at: usize) {
		let lead = self.with_role(Role::Lead);
		if self.members[lead].gone {
			self.put_aside(at, Aside::Stuck);
			return;
		}
		let task = &mut self.tasks[at];
		task.talk = Talk::Lead;
		let id = task.id;
		let advice = if task.advice.is_empty() {
			String::new()
		} else {
			format!("\n\nWhat the reviewer would do: {}", task.advice)
		};
		let text = format!(
			"Task {id} cannot go on, and nobody is there to ask. Settle it from the goal, the \
			 project and what its checks say. Of two ways take the one that is easier to take back. \
			 Then run `tern team go {id} \"how to go on, and why\"`. If it needs a word only the \
			 user can give, run `tern team skip {id} \"what they have to decide\"`: the others go on \
			 without it.\n\nThe task: {}\n\nWhat stops it: {}{advice}",
			task.text, task.note
		);
		self.members[lead].queue.push_back(text.into());
	}

	/// What an agent does while nobody is there to answer.
	pub(super) fn act_alone(&mut self, me: usize, act: Act) -> Result<String, String> {
		if self.alone.is_none() {
			return Err(String::from("the user is there and decides that themselves"));
		}
		let role = self.members[me].role;
		let (Act::Advise { task: id, text }
		| Act::Go { task: id, note: text }
		| Act::Skip { task: id, note: text }) = &act
		else {
			return Err(String::from("that is not for a team by itself"));
		};
		let (id, text) = (*id, text.clone());
		let at = self.position(id)?;
		let talk = self.tasks[at].talk;
		if self.tasks[at].state != TaskState::Blocked || self.tasks[at].aside.is_some() {
			return Err(format!("task {id} does not wait for that"));
		}
		if matches!(act, Act::Advise { .. }) {
			if role != Role::Reviewer || talk != Talk::Reviewer {
				return Err(format!("nobody asked you about task {id}"));
			}
			self.tell(Some(me), Some(self.with_role(Role::Lead)), Said::Words, text.clone());
			self.tasks[at].advice = text;
			self.ask_lead(at);
			return Ok(String::from("the lead decides; end your turn"));
		}
		if role != Role::Lead || talk != Talk::Lead {
			return Err(format!("only the lead decides about task {id}, once it is asked"));
		}
		if matches!(act, Act::Skip { .. }) {
			self.tasks[at].note = text;
			self.put_aside(at, Aside::Stuck);
			return Ok(format!("task {id} is left for the user; end your turn"));
		}
		let task = &mut self.tasks[at];
		task.talk = Talk::Over;
		task.rounds = 0;
		task.resume = Some(format!(
			"Go on with task {id}. It stopped because: {}\n\nThe lead decided: {text}",
			task.note
		));
		keep(&mut task.decided, text.clone(), super::MAX_NOTES);
		let owner = task.owner;
		self.tell(Some(me), Some(owner), Said::GoOn(id), text);
		self.letter(me, owner);
		self.moved(at, TaskState::Todo, String::new());
		self.assign();
		Ok(format!("task {id} goes on; end your turn"))
	}

	/// Whether what `task` changed was looked at since its builder last handed
	/// it in, if anybody does that.
	pub(super) fn seen(&self, task: &Task) -> bool {
		let read = self
			.alone
			.as_ref()
			.is_some_and(|alone| alone.base.is_some());
		!read || task.aside.is_some() || task.looked >= task.handed
	}

	/// The tasks handed in whose changes are to be looked at
	/// ([`Self::looked_at`]): the number of each, and how often its builder
	/// handed it in.
	pub fn unseen(&self) -> Vec<(u32, u32)> {
		let handed_in = |task: &&Task| matches!(task.state, TaskState::Review | TaskState::Done);
		let tasks = self.tasks.iter().filter(handed_in);
		tasks
			.filter(|task| !self.seen(task))
			.map(|task| (task.id, task.handed))
			.collect()
	}

	/// What a team by itself knows of the paths `changed` in its folder: those
	/// that no task names, and that were not changed before.
	fn strays(&self, changed: &[String]) -> Vec<String> {
		let before = self.alone.as_ref().map_or(&[][..], |alone| &alone.before);
		let stray = |path: &&String| {
			!before.contains(path) && !self.tasks.iter().any(|task| names(task, path))
		};
		changed.iter().filter(stray).cloned().collect()
	}

	/// The diff of task `id`, as its builder handed it in for the `nth` time,
	/// has `stops` that nobody approved: the builder takes them back, and one
	/// that comes with some again is put aside. It hears once as well of what
	/// `changed` in the folder that no task names; if that stays, nothing is
	/// merged. False while the user has the team paused.
	pub fn looked_at(&mut self, id: u32, nth: u32, stops: Vec<Stop>, changed: &[String]) -> bool {
		if self.phase == Phase::Paused {
			return false;
		}
		let Ok(at) = self.position(id) else {
			return true;
		};
		let strays = self.strays(changed);
		let task = &mut self.tasks[at];
		let handed_in = matches!(task.state, TaskState::Review | TaskState::Done);
		if self.phase != Phase::Running || !handed_in || task.handed != nth {
			return true;
		}
		task.looked = nth;
		let gone = self.members[task.owner].gone;
		if stops.is_empty() && (strays.is_empty() || task.sent_back || gone) {
			self.close();
			return true;
		}
		let again = std::mem::replace(&mut task.sent_back, true);
		if !stops.is_empty() && (again || stops.contains(&Stop::Unread) || gone) {
			self.put_aside(at, Aside::Changed(stops));
			return true;
		}
		let mut list: Vec<String> = stops.iter().map(Stop::text).collect();
		if !strays.is_empty() {
			list.push(format!("no task names {}, but it changed", listed(&strays)));
		}
		let text = format!(
			"Task {id} changed what the user did not approve, and nobody is there to ask:\n- \
			 {}\n\nTake back what of it is yours and keep the rest; leave what somebody else \
			 changed. If the task makes no sense without it, take all of it back and run `tern team \
			 block {id} \"what it needs\"`.",
			list.join("\n- ")
		);
		task.resume = Some(text.clone());
		let owner = task.owner;
		self.tell(None, Some(owner), Said::Back(id), text);
		self.moved(at, TaskState::Todo, list.join("; "));
		self.assign();
		true
	}

	/// Every task of a team by itself is through, and the whole folder is to be
	/// looked at before its lead hears what to do with the work
	/// ([`Self::looked_over`]): what stands for the plan as it is now.
	pub fn to_look_over(&self) -> Option<u32> {
		let alone = self.alone.as_ref()?;
		let plan: u32 = self.tasks.iter().map(|task| task.handed + 1).sum();
		let open = self.phase == Phase::Running && !self.closing && self.all_done();
		(open && alone.base.is_some() && alone.looked != Some(plan)).then_some(plan)
	}

	/// Which of the paths `changed` in the folder finished tasks name.
	pub fn finished<'a>(tasks: &[Task], changed: &'a [String]) -> Vec<&'a String> {
		let done = |path: &&String| {
			let mut done = tasks.iter().filter(|task| task.state == TaskState::Done);
			done.any(|task| names(task, path))
		};
		changed.iter().filter(done).collect()
	}

	/// The whole folder was looked at over `plan`: these paths `changed`, and
	/// the finished tasks' are on record as `work`. `None`: git could not tell.
	/// The lead hears what to do with it.
	pub fn looked_over(&mut self, plan: u32, found: Option<(Vec<String>, Work)>) {
		if self.to_look_over() != Some(plan) {
			return;
		}
		let (changed, work) = found.unzip();
		let mut strays = self.strays(&changed.unwrap_or_default());
		let Some(alone) = &mut self.alone else {
			return;
		};
		// Somebody else changed it as well: nobody can tell what is whose.
		let shared = |path: &&String| {
			let mut left = self.tasks.iter();
			alone.before.contains(path)
				|| left.any(|t| t.aside.is_some() && t.started.is_some() && names(t, path))
		};
		let paths = work.iter().flat_map(|work| &work.paths);
		strays.extend(paths.filter(shared).cloned());
		(alone.looked, alone.strays, alone.work) = (Some(plan), strays, work);
		self.close();
	}

	/// Git shows whether the finished work `is` in the main branch.
	pub fn merged(&mut self, is: bool) {
		if let Some(alone) = &mut self.alone {
			alone.unmerged &= !is;
		}
	}

	/// The lead hears what to do with the work, or never does: until git shows
	/// it in the main branch, it is not there.
	pub(super) fn not_merged_yet(&mut self) {
		let done = self.tasks.iter().any(|t| t.state == TaskState::Done);
		if let Some(alone) = &mut self.alone {
			alone.unmerged = done && alone.work.as_ref().is_none_or(|w| !w.paths.is_empty());
		}
	}

	/// Agent `agent` says that it used so many `percent` of its plan.
	pub fn uses(&mut self, agent: &str, percent: f32) {
		let Some(alone) = &mut self.alone else {
			return;
		};
		let percent = percent.round().clamp(0.0, 100.0) as u8;
		match alone.plans.iter_mut().find(|(of, _)| of == agent) {
			Some((_, used)) => *used = percent,
			None => alone.plans.push((agent.to_owned(), percent)),
		}
	}

	/// How long a command that checks a task may run, in seconds; `None`: as
	/// long as it takes, as the user is there to stop it.
	pub(super) fn check_ends(&self) -> Option<u64> {
		self.alone.as_ref().map(|_| CHECK)
	}

	/// Whether its Google Colab units are to be counted: a machine of it may
	/// run.
	pub fn counts_units(&self) -> bool {
		let alone = self.alone.as_ref();
		alone.is_some_and(|alone| self.live() || alone.units.counted.is_some())
	}

	/// Counts the units of a team by itself at `now`, in Unix seconds, while the
	/// Google Colab machines called `names` run: an account with `all` machines
	/// uses `rate` units an hour. Every machine that did not run before counts,
	/// but for those another team named. Its agents hear once theirs are used
	/// up. The names of the machines to be shut down, which is some time after
	/// that: only those named as the team's, as the user may have started
	/// others.
	pub fn spends(&mut self, names: &[&str], all: usize, rate: f32, now: i64) -> Vec<String> {
		let start = machines(self.id);
		let named = |its: bool| {
			let names = names.iter().filter(move |name| of_a_team(name) == its);
			names.map(|&name| name.to_owned())
		};
		let its: Vec<String> = named(true)
			.filter(|name| name.starts_with(&start))
			.collect();
		let Some(alone) = &mut self.alone else {
			return Vec::new();
		};
		let known = alone.known.get_or_insert_with(|| named(false).collect());
		alone.others = named(false).filter(|name| !known.contains(name)).collect();
		let (units, others) = (&mut alone.units, alone.others.clone());
		if its.is_empty() && others.is_empty() {
			units.counted = None;
			return its;
		}
		let since = units.counted.replace(now).unwrap_or(now - UNSEEN);
		units.spent += rate * (now - since).max(0) as f32 / 3600.0;
		units.mixed |= all > its.len() + others.len();
		if units.spent < units.most {
			return Vec::new();
		}
		if let Some(over) = units.over {
			return if now - over < FETCH { Vec::new() } else { its };
		}
		units.over = Some(now);
		for name in &its {
			let id = name[start.len()..].split('-').next();
			let task = self
				.tasks
				.iter()
				.find(|t| id == Some(t.id.to_string().as_str()));
			let lead = self.with_role(Role::Lead);
			let whose = task.map_or(lead, |task| task.owner);
			let text = format!(
				"The Google Colab units the user approved are used up. Fetch what is on machine \
				 {name} now, then shut it down with `colab stop --session={name}`: Tern does so in {} \
				 minutes. Start no other, and go on without Google Colab. What cannot be done without \
				 it is left for the user.",
				FETCH / 60
			);
			self.members[whose].queue.push_back(text.into());
		}
		if !others.is_empty() {
			let text = format!(
				"The Google Colab units the user approved are used up, and these machines still run: \
				 {}. If one of the team started them, fetch what is on them and shut them down with \
				 `colab stop --session=NAME`; Tern does not. Leave any other alone, it is the user's. \
				 Start no more.",
				others.join(", ")
			);
			let lead = self.with_role(Role::Lead);
			self.members[lead].queue.push_back(text.into());
		}
		self.tell(None, None, Said::Spent, String::new());
		Vec::new()
	}

	/// What a member of a team by itself hears about Google Colab, whose
	/// machines' names are to begin with `start`.
	pub(super) fn brief_units(alone: &Alone, start: &str) -> String {
		let units = &alone.units;
		if units.most <= 0.0 || units.over.is_some() {
			return String::from(" Start no Google Colab machine.");
		}
		format!(
			" The team may spend {} compute units on Google Colab altogether. Begin the name of \
			 every machine you start with `{start}`. Fetch results as they come and shut a machine \
			 down as soon as you are through with it; once the units are used up Tern does.",
			units.most
		)
	}

	/// Another agent goes on for member `at`, whose own used up what it may of
	/// its plan: `command` runs it, `to` is what it is called.
	pub fn hand_over(&mut self, at: usize, command: String, to: &str) {
		let member = &mut self.members[at];
		member.command = command;
		member.session = None;
		member.replaced = true;
		member.settled = false;
		member.busy = false;
		member.dropped = false;
		member.asked = false;
		let text = format!("{} → {to}", member.name);
		self.tell(None, None, Said::Relieved, text);
	}

	/// Member `at` stops in the middle of its turn, as no agent has any of its
	/// plan left; what takes its chat up again, where it waits. `None`: it has
	/// no chat to go on with.
	pub fn rests(&mut self, at: usize) -> Option<String> {
		let member = &self.members[at];
		let command = self.again(member.session.as_ref()?);
		let member = &mut self.members[at];
		member.settled = false;
		member.busy = false;
		Some(command)
	}

	/// What takes `chat` up again in this team.
	pub(super) fn again(&self, chat: &str) -> String {
		let agent = chat.split_once(':').map_or(chat, |(agent, _)| agent);
		let alone = self.alone.as_ref();
		let flag = alone.map_or_default(|alone| alone.flag(agent));
		format!("tern acp --resume {chat}{flag}")
	}

	/// The round ends here, without a word from the lead: no agent has any of
	/// its plan left for too long, or it took too long altogether.
	pub fn give_up(&mut self) {
		self.leave_open();
		self.end_unmerged();
	}

	/// Ends the team as it is, without its lead.
	fn end_unmerged(&mut self) {
		self.not_merged_yet();
		self.phase = Phase::Finished;
	}

	/// Task `at` is left for the user, and the others go on.
	fn put_aside(&mut self, at: usize, why: Aside) {
		let task = &mut self.tasks[at];
		task.aside = Some(why);
		let note = std::mem::take(&mut task.note);
		self.moved(at, TaskState::Blocked, note);
		self.assign();
		self.close();
	}

	/// What is not done is left for the user, and the lead sums up the rest.
	fn wind_up(&mut self) {
		let lead = self.with_role(Role::Lead);
		// It was summing up already, or cannot.
		let over = self.closing || self.members[lead].gone || self.tasks.is_empty();
		self.leave_open();
		self.halted = false;
		self.messages = 0;
		if over {
			self.end_unmerged();
			return;
		}
		self.phase = Phase::Running;
		self.progress();
		self.close();
	}

	/// The tasks left for the user.
	pub fn left_for_user(&self) -> impl Iterator<Item = (&Task, &Aside)> {
		self
			.tasks
			.iter()
			.filter_map(|task| Some((task, task.aside.as_ref()?)))
	}

	/// What is not done is left for the user.
	fn leave_open(&mut self) {
		for task in &mut self.tasks {
			if task.state != TaskState::Done && task.aside.is_none() {
				task.state = TaskState::Blocked;
				task.aside = Some(Aside::Unfinished);
			}
			// Nobody waits for that any more.
			task.looked = task.handed;
		}
	}

	/// What the lead of a team by itself does with the finished work before it
	/// sums it up.
	pub(super) fn brief_merge(&self, alone: &Alone) -> String {
		let mut out = String::from("\nThe user is not there. ");
		let paths = alone.work.as_ref().map(|work| {
			let own = work
				.paths
				.iter()
				.filter(|path| !alone.strays.contains(path));
			own.cloned().collect::<Vec<_>>()
		});
		let main = alone.main().filter(|_| alone.strays.is_empty());
		match paths {
			None => out.push_str(
				"Git could not tell what changed, so commit and merge nothing: the work stays where \
				 it is. Say so.",
			),
			Some(paths) if paths.is_empty() => {
				out.push_str("There is nothing to commit or merge. Say so.");
			},
			Some(paths) => {
				let files = if paths.len() > LISTED {
					let done = self.tasks.iter().filter(|t| t.state == TaskState::Done);
					let files: Vec<_> = done.flat_map(|task| task.files.clone()).collect();
					format!("every changed file in {}", files.join(", "))
				} else {
					paths.join(", ")
				};
				let _ = write!(
					out,
					"First commit the finished work on a new branch of its own, exactly these files as \
					 they are now and no other: {files}. Then "
				);
				let back = match &alone.branch {
					Some(branch) => format!("go back to `{branch}`"),
					None => String::from("go back to the commit the folder was at"),
				};
				out.push_str(&back);
				if let Some((main, _)) = main {
					let _ = write!(
						out,
						" and merge that branch into `{main}` with `--no-ff`: the user wants it there. \
						 If git refuses or it conflicts, undo the merge and leave the work on its \
						 branch."
					);
				} else {
					out.push_str(". Do NOT merge it into any branch: ");
					let _ = match alone.main() {
						None => write!(out, "the folder was not on the project's main branch."),
						Some(_) => write!(
							out,
							"{} changed as well, which is not a finished task's alone. Leave that where \
							 it is.",
							listed(&alone.strays)
						),
					};
					out.push_str(" Say which branch the work is on and why.");
				}
				out.push_str(" Stash, reset and delete nothing.");
			},
		}
		out.push_str(
			" Never push. At the very end tell the user with `tern team send \"User\" \"…\"` what \
			 came of it all: they read that first.\n",
		);
		out
	}

	/// What the lead of a team by itself hears on top of its brief.
	pub(super) fn brief_alone(&self, alone: &Alone) -> String {
		let files = if alone.files.is_empty() {
			String::from("anything in this folder")
		} else {
			alone.files.join(", ")
		};
		let units = Self::brief_units(alone, &format!("{}lead-", machines(self.id)));
		format!(
			"\n\nNobody is there while you work: the user reads in the morning what became of it. \
			 They approved beforehand that you change {files}, so the tasks inside that start as \
			 soon as you run `tern team ready`, and any other is left for them. Don't ask them \
			 anything. Decide what is open yourself, take what is easier to take back, and say in \
			 the task what you decided and why. Change no libraries, database schema or project \
			 settings, delete no files in bulk, weaken no tests, and push or publish nothing. A file \
			 no task names must not change: name them all. Once every task is through you are told \
			 what to do with the work; commit and merge nothing before.{units}"
		)
	}
}

/// Whether the agent `command` runs can work with nobody there: in a chat of
/// Tern's own, which answers for the user, and in a mode in which it asks.
#[cfg(desktop)]
pub fn fits(command: &str) -> bool {
	let agent = crate::view::agent_tiles::id_of(command);
	command.starts_with(&crate::agents::acp_command("")) && asking_mode(agent).is_some()
}

/// The mode in which `agent` asks before it does anything, if Tern knows one.
#[cfg_attr(not(desktop), expect(clippy::missing_const_for_fn, reason = "as where chats run"))]
fn asking_mode(agent: &str) -> Option<&'static str> {
	#[cfg(desktop)]
	let mode = tern_acpchat::asking_mode(agent);
	#[cfg(not(desktop))]
	let mode = {
		let _ = agent;
		None
	};
	mode
}

/// Whether `path` leaves the folder it is in.
fn up(path: &str) -> bool {
	path.split(['/', '\\']).any(|part| part == "..")
}

/// Whether `task` may change `path`; one without files got leave to change
/// anything in the folder.
fn names(task: &Task, path: &str) -> bool {
	!up(path) && (task.files.is_empty() || task.files.iter().any(|file| inside(path, file)))
}

/// Whether a team of agents gave a Google Colab machine its `name`
/// ([`machines`]).
fn of_a_team(name: &str) -> bool {
	let id = name.strip_prefix('t').and_then(|name| name.split_once('-'));
	id.is_some_and(|(id, _)| id.len() == 5 && id.chars().all(|c| c.is_ascii_hexdigit()))
}

/// `paths` in a sentence, the first of many.
pub fn listed(paths: &[String]) -> String {
	const FIRST: usize = 8;
	let mut out = paths[..paths.len().min(FIRST)].join(", ");
	if paths.len() > FIRST {
		let _ = write!(out, " (+{})", paths.len() - FIRST);
	}
	out
}

/// Whether `path` is `file` or in it.
fn inside(path: &str, file: &str) -> bool {
	let parts = |p: &str| -> Vec<String> {
		p.split(['/', '\\'])
			.map(str::trim)
			.filter(|part| !part.is_empty() && *part != ".")
			.map(str::to_owned)
			.collect()
	};
	parts(path).starts_with(&parts(file))
}
