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
//! - A team that talks without end or falls silent sums up what it has.

use std::{borrow::Cow, fmt::Write as _};

use serde::{Deserialize, Serialize};
use stencil_i18n::tr;

use super::{Act, Phase, Role, Said, Task, TaskState, Team, Word, keep};
use crate::auto::guard::Stop;

/// How often a team may go on past the most messages it may send.
const EXTRA: u8 = 1;

/// What the lead does with the work before it sums it up.
const MERGE: &str = "\nThe user wants the finished work in the project's main branch when they \
                     are back. In a git repository, first commit what the passed tasks changed, \
                     and only that, on a branch of its own, then merge that into the main branch \
                     with `--no-ff`. Never push. Leave out every file of a task that is left for \
                     the user, and files that were changed before the team began. If that cannot \
                     be told apart, or the merge conflicts, stop there: leave the work where it \
                     is and say so.\n";

/// What a team may do while nobody is there.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alone {
	/// The number of the job it is a round of ([`crate::auto::job::Job::id`]).
	pub job:    u32,
	/// What it may change, as paths in its folder; empty: all of it.
	pub files:  Vec<String>,
	/// Paths that had changes nobody committed before it began.
	pub before: Vec<String>,
	/// How often it went on past the most messages.
	extra:      u8,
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
	pub const fn new(job: u32, files: Vec<String>) -> Self {
		Self { job, files, before: Vec::new(), extra: 0 }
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

	/// The diff of task `id`, which its builder handed in, has `stops` that
	/// nobody approved: the builder takes them back, and one that comes with
	/// some again is put aside.
	pub fn looked_at(&mut self, id: u32, stops: Vec<Stop>) {
		let Ok(at) = self.position(id) else {
			return;
		};
		let task = &mut self.tasks[at];
		let handed_in = matches!(task.state, TaskState::Review | TaskState::Done);
		if !self.phase.eq(&Phase::Running) || !handed_in || stops.is_empty() {
			return;
		}
		if std::mem::replace(&mut task.sent_back, true) || self.members[task.owner].gone {
			self.put_aside(at, Aside::Changed(stops));
			return;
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
		for task in &mut self.tasks {
			if task.state != TaskState::Done && task.aside.is_none() {
				task.state = TaskState::Blocked;
				task.aside = Some(Aside::Unfinished);
			}
		}
		self.halted = false;
		self.messages = 0;
		self.phase = if over {
			Phase::Finished
		} else {
			Phase::Running
		};
		self.progress();
		self.close();
	}

	/// The tasks left for the user.
	pub fn left_for_user(&self) -> impl Iterator<Item = (&Task, &Aside)> {
		let aside = |task| {
			let Task { aside, .. } = task;
			aside.as_ref().map(|why| (task, why))
		};
		self.tasks.iter().filter_map(aside)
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
