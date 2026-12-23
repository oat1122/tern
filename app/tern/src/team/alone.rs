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

use std::{borrow::Cow, fmt::Write as _};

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

/// What the lead does with the work before it sums it up.
const MERGE: &str = "\nThe user wants the finished work in the project's main branch when they \
                     are back. In a git repository, first commit what the passed tasks changed, \
                     and only that, on a branch of its own, then merge that into the main branch \
                     with `--no-ff`. Never push. Leave out every file of a task that is left for \
                     the user, files no task names, and files that were changed before the team \
                     began. If that cannot be told apart, or the merge conflicts, stop there: \
                     leave the work where it is and say so. At the very end tell the user with \
                     `tern team send \"User\" \"…\"` what came of it all: they read that first.\n";

/// What a team may do while nobody is there.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Alone {
	/// The number of the job it is a round of ([`crate::auto::job::Job::id`]).
	pub job:      u32,
	/// What it may change, as paths in its folder; empty: all of it.
	pub files:    Vec<String>,
	/// Paths that had changes nobody committed before it began.
	pub before:   Vec<String>,
	/// The folder as it was then, as a git tree; what tasks change is read
	/// against it ([`Team::unseen`]). `None`: nobody reads it.
	#[serde(default)]
	pub base:     Option<String>,
	/// It ended before its lead could merge what was done.
	#[serde(default)]
	pub unmerged: bool,
	/// Its Google Colab units.
	#[serde(default)]
	pub units:    Units,
	/// How often it went on past the most messages since a task was done.
	extra:        u8,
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

	/// What has `tern acp` answer for the user ([`tern_acpchat::Alone`]), to
	/// put behind its command.
	pub fn flag(&self) -> String {
		let files = if self.files.is_empty() {
			String::from(".")
		} else {
			self.files.join(",")
		};
		format!(" --alone={}", crate::browse::quote(&files))
	}

	/// Whether a task may change `path`.
	fn holds(&self, path: &str) -> bool {
		let up = path.split(['/', '\\']).any(|part| part == "..");
		!up && !std::path::Path::new(path).has_root()
			&& (self.files.is_empty() || self.files.iter().any(|file| inside(path, file)))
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

	/// The diff of task `id`, as its builder handed it in for the `nth` time,
	/// has `stops` that nobody approved: the builder takes them back, and one
	/// that comes with some again is put aside. False while the user has the
	/// team paused.
	pub fn looked_at(&mut self, id: u32, nth: u32, stops: Vec<Stop>) -> bool {
		if self.phase == Phase::Paused {
			return false;
		}
		let Ok(at) = self.position(id) else {
			return true;
		};
		let task = &mut self.tasks[at];
		let handed_in = matches!(task.state, TaskState::Review | TaskState::Done);
		if self.phase != Phase::Running || !handed_in || task.handed != nth {
			return true;
		}
		task.looked = nth;
		if stops.is_empty() {
			self.close();
			return true;
		}
		let again = std::mem::replace(&mut task.sent_back, true);
		if again || stops.contains(&Stop::Unread) || self.members[task.owner].gone {
			self.put_aside(at, Aside::Changed(stops));
			return true;
		}
		let list: Vec<String> = stops.iter().map(Stop::text).collect();
		let text = format!(
			"Task {id} changed what the user did not approve, and nobody is there to ask:\n- \
			 {}\n\nTake that back and keep the rest. If the task makes no sense without it, take all \
			 of it back and run `tern team block {id} \"what it needs\"`.",
			list.join("\n- ")
		);
		task.resume = Some(text.clone());
		let owner = task.owner;
		self.tell(None, Some(owner), Said::Back(id), text);
		self.moved(at, TaskState::Todo, list.join("; "));
		self.assign();
		true
	}

	/// Whether its Google Colab units are to be counted: a machine of it may
	/// run.
	pub fn counts_units(&self) -> bool {
		let alone = self.alone.as_ref();
		alone.is_some_and(|alone| self.live() || alone.units.counted.is_some())
	}

	/// Counts the units of a team by itself at `now`, in Unix seconds, while the
	/// Google Colab machines called `names` run: an account with `all` machines
	/// uses `rate` units an hour. Its agents hear once theirs are used up. The
	/// names of the machines to be shut down, which is some time after that.
	pub fn spends(&mut self, names: &[&str], all: usize, rate: f32, now: i64) -> Vec<String> {
		let start = machines(self.id);
		let its = names.iter().filter(|name| name.starts_with(&start));
		let its: Vec<String> = its.map(|&name| name.to_owned()).collect();
		let Some(Alone { units, .. }) = &mut self.alone else {
			return Vec::new();
		};
		if its.is_empty() {
			units.counted = None;
			return its;
		}
		let since = units.counted.replace(now).unwrap_or(now - UNSEEN);
		units.spent += rate * (now - since).max(0) as f32 / 3600.0;
		units.mixed |= all > its.len();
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
		self.tell(None, None, Said::Spent, String::new());
		Vec::new()
	}

	/// What a builder of a team by itself hears about Google Colab.
	pub(super) fn brief_units(alone: &Alone) -> String {
		let units = &alone.units;
		if units.most <= 0.0 || units.over.is_some() {
			return String::from(" Start no Google Colab machine.");
		}
		format!(
			" The team may spend {} compute units on Google Colab altogether. Fetch results as they \
			 come and shut a machine down as soon as you are through with it; once the units are \
			 used up Tern does.",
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
		let flag = self.alone.as_ref().map_or_default(Alone::flag);
		format!("tern acp --resume {chat}{flag}")
	}

	/// No agent has any of its plan left for so long that the round ends here,
	/// without a word from the lead.
	pub fn give_up(&mut self) {
		self.leave_open();
		self.end_unmerged();
	}

	/// Ends the team as it is, without its lead.
	fn end_unmerged(&mut self) {
		let done = self.tasks.iter().any(|t| t.state == TaskState::Done);
		if let Some(alone) = &mut self.alone {
			alone.unmerged = done;
		}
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

	/// What the lead of a team by itself does with the finished work.
	pub(super) fn brief_merge(alone: &Alone) -> String {
		let mut out = String::from(MERGE);
		if !alone.before.is_empty() {
			let _ = writeln!(out, "These were changed before: {}.", alone.before.join(", "));
		}
		out
	}

	/// What the lead of a team by itself hears on top of its brief.
	pub(super) fn brief_alone(&self, alone: &Alone) -> String {
		let files = if alone.files.is_empty() {
			String::from("anything in this folder")
		} else {
			alone.files.join(", ")
		};
		format!(
			"\n\nNobody is there while you work: the user reads in the morning what became of it. \
			 They approved beforehand that you change {files}, so the tasks inside that start as \
			 soon as you run `tern team ready`, and any other is left for them. Don't ask them \
			 anything. Decide what is open yourself, take what is easier to take back, and say in \
			 the task what you decided and why. Change no libraries, database schema or project \
			 settings, delete no files in bulk, weaken no tests, and push or publish nothing. Once \
			 every task is through you are told to merge the work."
		)
	}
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
