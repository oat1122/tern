//! Agent teams: a lead that splits a goal into tasks, builders that do them
//! and a reviewer that checks them, all working through one task list.
//!
//! The window owns the team, is its only writer and keeps it on disk
//! ([`ledger`]). Agents act on it with
//! `tern team` from their shells ([`Team::act`]); what one is to hear is
//! queued for it ([`Member::queue`]) and handed over between its turns
//! ([`Team::next_prompt`]), one message at a time, so no agent's running turn
//! is cut into and none has to poll. A message handed over stays on record
//! ([`Member::handed`]) until its agent took it up ([`Team::taken`]), so that
//! none is lost or said twice when the window goes away in between.
//!
//! A task goes `proposed → todo → working → review → done`, or `blocked`:
//!
//! - The lead proposes tasks and says when the plan is ready; nothing starts
//!   before the user approves it ([`Team::approve_plan`]), which holds for
//!   tasks it adds later too.
//! - A builder has one task at a time, and two tasks naming the same file never
//!   run at once: the builders share one folder.
//! - Only another agent than the one that did a task can pass it.
//!
//! What keeps a team from running away: at most [`MAX_MEMBERS`] agents, none
//! of which can add another; [`MAX_ROUNDS`] sent-back reviews and one reminder
//! per task before it waits for the user; [`MAX_CHATTER`] messages between two
//! agents without a task moving on; [`MAX_MESSAGES`] for the whole team without
//! a task getting done before the lead is to see to it, and as many again
//! before it pauses. The user's own words still reach a paused team
//! ([`Team::say`]), and its lead lets it go on once they spoke to it
//! ([`Act::Resume`]). Every message says which agent sent it and that it is not
//! the user's word.
//!
//! A team the user let work by itself waits for nobody: [`alone`].

use std::{
	borrow::Cow,
	collections::VecDeque,
	fmt::Write as _,
	path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use stencil_i18n::tr;

use self::alone::{Alone, Aside, Talk};

/// Most agents in a team, the lead included.
pub const MAX_MEMBERS: usize = 5;
/// Most tasks a team takes.
const MAX_TASKS: usize = 24;
/// Reviews that may send a task back before it waits for the user.
const MAX_ROUNDS: u8 = 2;
/// Messages one agent may send another before a task has to move on.
const MAX_CHATTER: u8 = 6;
/// Messages between agents without a task getting done before the lead is asked
/// what holds them up. Twice as many pause the team for the user.
const MAX_MESSAGES: u32 = 120;
/// What agents call the user in `tern team send`; no member has the name.
const USER: &str = "User";
/// Changed files named to an agent that goes on with a task.
const MAX_CHANGED: usize = 40;
/// Longest text an agent may pass on (bytes); more belongs in a file.
const MAX_TEXT: usize = 8000;
/// Checks kept per task, the newest.
const MAX_CHECKS: usize = 5;
/// Notes of a kind kept per task, the newest, and the longest one (bytes).
const MAX_NOTES: usize = 10;
const MAX_NOTE: usize = 600;

/// What an agent does in its team.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
	/// Splits the goal into tasks and reports at the end.
	Lead,
	/// Does tasks.
	Builder,
	/// Checks finished tasks.
	Reviewer,
}

/// Where a task is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskState {
	/// Planned; waits for the user's approval.
	Proposed,
	/// Approved; waits for its builder, or for another task's files.
	Todo,
	/// Its builder works on it.
	Working,
	/// The reviewer checks it.
	Review,
	/// It passed review.
	Done,
	/// Waits for the user ([`Task::note`] says why).
	Blocked,
}

impl TaskState {
	/// The word `tern team` prints for it.
	pub const fn word(self) -> &'static str {
		match self {
			Self::Proposed => "proposed",
			Self::Todo => "todo",
			Self::Working => "working",
			Self::Review => "review",
			Self::Done => "done",
			Self::Blocked => "blocked",
		}
	}
}

/// What the team as a whole does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
	/// The lead works out the first plan.
	Planning,
	/// Tasks are handed out.
	Running,
	/// Nothing but the user's own messages is handed over until the user or,
	/// on their word, the lead resumes.
	Paused,
	/// Every task is done.
	Finished,
	/// The user ended it.
	Stopped,
}

/// One piece of work.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
	/// Its number, from 1.
	pub id:      u32,
	/// What to do; its first line names it.
	pub text:    String,
	/// The member that does it (index into [`Team::members`]).
	pub owner:   usize,
	/// Files and folders only this task may change while it runs.
	pub files:   Vec<String>,
	/// Where it is.
	pub state:   TaskState,
	/// What was last said about it: the result, or why it is blocked.
	pub note:    String,
	/// Why it is blocked when no agent said so; [`Self::note`] says it to the
	/// agents.
	pub stuck:   Option<Stuck>,
	/// What its builder hears first when it takes the task up again.
	resume:      Option<String>,
	/// Reviews that sent it back.
	rounds:      u8,
	/// Its builder was reminded to report on it.
	reminded:    bool,
	/// When it was planned, in Unix seconds, as all times here.
	pub planned: i64,
	/// When its builder first got it.
	pub started: Option<i64>,
	/// When its state last changed.
	pub moved:   i64,
	/// The commit the folder was at when its builder first got it.
	pub base:    Option<String>,
	/// The commit its work went into; none while the agents don't commit.
	pub commit:  Option<String>,
	/// The commands run to check it, oldest first.
	#[serde(default)]
	pub checks:  Vec<Check>,
	/// How many were begun, which says where the next one's output goes.
	#[serde(default)]
	checked:     u32,
	/// What was decided on the way.
	#[serde(default)]
	pub decided: Vec<String>,
	/// What was tried and does not work.
	#[serde(default)]
	pub failed:  Vec<String>,
	/// What its agent was to do next.
	#[serde(default)]
	pub next:    String,
	/// The Google Colab machine it last ran on ([`Team::machines`]).
	#[serde(default)]
	pub machine: Option<String>,
	/// How far it was talked over, in a team by itself.
	#[serde(default)]
	talk:        Talk,
	/// What the reviewer would do about it, once asked.
	#[serde(default)]
	advice:      String,
	/// It went back to its builder over what its diff changed.
	#[serde(default)]
	sent_back:   bool,
	/// How often its builder handed it in.
	#[serde(default)]
	handed:      u32,
	/// Which of those times its diff was looked at last.
	#[serde(default)]
	looked:      u32,
	/// Why it was left for the user, in a team by itself.
	#[serde(default)]
	pub aside:   Option<Aside>,
	/// [`Team::heard`] as it got stuck.
	#[serde(default)]
	heard:       u32,
}

/// A command run to check a task ([`Act::Checked`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
	/// The command line.
	pub cmd:  String,
	/// What it exited with; -1 when it was killed.
	pub code: i32,
	/// The end of what it printed.
	pub tail: String,
	/// The file with all of it, if it could be written.
	pub log:  Option<PathBuf>,
	/// When it ended.
	pub at:   i64,
}

/// What a note on a task is about ([`Act::Note`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
	/// Something was decided.
	Decided,
	/// Something was tried and does not work.
	Failed,
	/// What comes next.
	Next,
}

/// What blocks a task without an agent saying so; members as indices into
/// [`Team::members`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stuck {
	/// It ended its turn twice without a report.
	Silent(usize),
	/// It is no longer running.
	Left(usize),
}

impl Stuck {
	const fn who(self) -> usize {
		let (Self::Silent(who) | Self::Left(who)) = self;
		who
	}
}

/// One agent of the team.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Member {
	/// Its block.
	pub pane:     u64,
	/// What the others call it.
	pub name:     String,
	/// Its part.
	pub role:     Role,
	/// What its block was started with.
	pub command:  String,
	/// Its chat, `<agent>:<session>`, once `tern acp` names it.
	pub session:  Option<String>,
	/// What it is to hear next, oldest first.
	pub queue:    VecDeque<Word>,
	/// What was handed to its block, but not yet taken up by its agent.
	pub handed:   Option<Word>,
	/// It works on a turn, as last seen ([`Team::observe`]).
	#[serde(skip)]
	busy:         bool,
	/// What it heard last is a letter.
	reading:      bool,
	/// Its program ended.
	pub gone:     bool,
	/// It ended unasked and was started again, and its work did not get on
	/// since.
	#[serde(default)]
	dropped:      bool,
	/// Another agent runs in its place now ([`Team::hand_over`]) and knows of
	/// nothing.
	#[serde(default)]
	pub replaced: bool,
	/// It asked another agent something and has heard nothing since.
	asked:        bool,
	/// Messages it sent each member since a task last moved on.
	chatter:      Vec<u8>,
	/// Its block, its chat and what it heard last are known. Not so after Tern
	/// or the way to its program was gone, until [`Team::settled`].
	#[serde(skip)]
	pub settled:  bool,
	/// What its last [`Act`] answered.
	#[serde(skip)]
	pub reply:    String,
}

/// Something a member is to hear.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Word {
	/// Its number in the team, which its prompt ends with ([`tag`]); 0 until it
	/// is first handed over.
	pub id:   u32,
	/// The prompt.
	pub text: String,
	/// The user or a member wrote it: not a task or a word of the team's own.
	letter:   bool,
	/// The user wrote it: it is heard before what the others wrote, and in a
	/// paused team too.
	#[serde(default)]
	user:     bool,
	/// The task it says all there is to know of; 0: the lead's part.
	task:     Option<u32>,
}

impl From<String> for Word {
	fn from(text: String) -> Self {
		Self { id: 0, text, letter: false, user: false, task: None }
	}
}

/// What an agent does to its team.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Act {
	/// Starts a team the asking agent leads
	/// ([`crate::session::Session::lead_team`]).
	Start {
		/// What the user asked for.
		goal:     String,
		/// The agents that build ([`crew::crew`]); none: Tern picks one.
		with:     Vec<String>,
		/// The agent that reviews; `None`: Tern picks it.
		reviewer: Option<String>,
	},
	/// Proposes a task (the lead).
	Add {
		/// The builder that does it.
		to:    String,
		/// What it may change.
		files: Vec<String>,
		/// What to do.
		text:  String,
	},
	/// The plan is complete (the lead).
	Ready,
	/// Takes a task the user has not approved out of the plan (the lead).
	Drop {
		/// Its number.
		task: u32,
		/// Why.
		note: String,
	},
	/// The paused team, or a blocked task, goes on: the user told the lead so.
	Resume {
		/// The blocked task's number; `None`: the whole team.
		task: Option<u32>,
		/// What its builder is to know.
		note: String,
	},
	/// A task is finished and can be reviewed (its builder).
	Done {
		/// Its number.
		task: u32,
		/// What was done and checked.
		note: String,
	},
	/// A task passes (the reviewer).
	Pass {
		/// Its number.
		task: u32,
		/// What was checked.
		note: String,
	},
	/// A task goes back to its builder (the reviewer).
	Reject {
		/// Its number.
		task: u32,
		/// What is wrong.
		note: String,
	},
	/// A task cannot go on without the user (its builder or the reviewer).
	Block {
		/// Its number.
		task: u32,
		/// What it needs.
		note: String,
	},
	/// A command that checks a task is about to run (its builder or, in review,
	/// the reviewer); the answer names the file its output goes to, if any.
	Check {
		/// Its number.
		task: u32,
	},
	/// It ended.
	Checked {
		/// The task's number.
		task: u32,
		/// The command line.
		cmd:  String,
		/// What it exited with; -1 when it was killed.
		code: i32,
		/// The end of what it printed.
		tail: String,
		/// The file with all of it, if it could be written.
		log:  Option<PathBuf>,
	},
	/// What whoever goes on with a task has to know (its builder or, in review,
	/// the reviewer).
	Note {
		/// Its number.
		task: u32,
		/// What about.
		kind: Kind,
		/// What it is.
		text: String,
	},
	/// A message to one member.
	Send {
		/// Its name.
		to:   String,
		/// What it hears.
		text: String,
	},
	/// What to do about a task that cannot go on, in a team by itself (the
	/// reviewer, once asked).
	Advise {
		/// Its number.
		task: u32,
		/// What it would do.
		text: String,
	},
	/// Such a task goes on (the lead).
	Go {
		/// Its number.
		task: u32,
		/// How, and why.
		note: String,
	},
	/// Such a task is left for the user (the lead).
	Skip {
		/// Its number.
		task: u32,
		/// What they have to decide.
		note: String,
	},
}

/// Something said in the team, as the room's chat shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
	/// Who says it (index into [`Team::members`]); `None`: the user.
	pub from:  Option<usize>,
	/// Whom to; `None`: the user, or everyone.
	pub to:    Option<usize>,
	/// When, in Unix seconds.
	pub at:    i64,
	/// What it is about.
	pub said:  Said,
	/// The words; may be empty.
	pub text:  String,
	/// No agent's words: `text` is what the agents read of this.
	pub stuck: Option<Stuck>,
}

/// What a [`Line`] is about; tasks by their number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Said {
	/// Just words.
	Words,
	/// The lead plans a task for its builder.
	Task(u32),
	/// The plan is handed in.
	Plan,
	/// The user approves the plan.
	Approved,
	/// A builder hands a task in for review.
	Done(u32),
	/// The review passes it.
	Passed(u32),
	/// The review sends it back.
	Back(u32),
	/// It waits for the user.
	Blocked(u32),
	/// The user lets it go on.
	GoOn(u32),
	/// The lead takes it out of the plan.
	Dropped(u32),
	/// A problem was put on record.
	Problem,
	/// The team cannot be written down ([`ledger`]).
	Unsaved,
	/// Tern was closed and is open again.
	Reopened,
	/// Nobody knows whether the member the line names got its last message.
	Unsure,
	/// The member the line names has not come back.
	Away,
	/// The member the line names ended unasked and is started again.
	Restarted,
	/// The member the line names goes on as another agent.
	Relieved,
	/// The Google Colab units of a team by itself are used up.
	Spent,
	/// The agents wrote each other this many messages and no task got done.
	Talked,
	/// The member the line names, the lead, let the paused team go on.
	Resumed,
}

impl Said {
	/// It says why the team paused by itself.
	pub const fn pauses(self) -> bool {
		matches!(self, Self::Unsaved | Self::Unsure | Self::Away | Self::Talked)
	}
}

/// The folder a team works in, as git has it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tree {
	/// The commit it is at; `None` outside a repository.
	pub head:    Option<String>,
	/// Paths with changes that are not committed.
	pub changed: Vec<String>,
}

/// Why a team waits on the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Need {
	/// The plan is ready to approve.
	Approval,
	/// It is paused.
	Paused,
	/// Nobody works, though tasks are open.
	Stalled,
	/// A task cannot go on.
	Blocked,
}

impl Need {
	/// What to see to, in words.
	pub fn words(self) -> Cow<'static, str> {
		match self {
			Self::Approval => tr!("stage.team.plan_ready"),
			Self::Paused => tr!("stage.team.paused"),
			Self::Stalled => tr!("stage.team.stalled"),
			Self::Blocked => tr!("stage.team.a_task_waits"),
		}
	}
}

/// A team of agents working toward one goal.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Team {
	/// Its number, which no other team of the window has: when it started, in
	/// Unix milliseconds.
	pub id:      u64,
	/// The folder it works in.
	pub dir:     PathBuf,
	/// What the user asked for.
	pub goal:    String,
	/// Its agents.
	pub members: Vec<Member>,
	/// Its tasks, in the order of their numbers.
	pub tasks:   Vec<Task>,
	/// Tasks that were taken out of the plan, as they were then; the newest.
	#[serde(default)]
	pub removed: Vec<Task>,
	/// What it does now.
	pub phase:   Phase,
	/// The lead said the plan is complete: proposed tasks can be approved.
	pub ready:   bool,
	/// Nobody works and nothing is queued, though tasks are open or there is
	/// no plan yet: the user has to look.
	stalled:     bool,
	/// It paused by itself, over too many messages, rather than for the user.
	#[serde(default)]
	halted:      bool,
	/// How often the user spoke to the lead: a turn it didn't get from the
	/// team, or one with the user's words from the room.
	#[serde(default)]
	heard:       u32,
	/// [`Self::heard`] as the team paused.
	#[serde(default)]
	unheard:     u32,
	/// How often it asked something of the user ([`Self::calls`]).
	#[serde(default)]
	calls:       u64,
	/// The number of the newest task, removed ones included.
	last_id:     u32,
	/// The number of the last message handed over ([`Word::id`]).
	last_word:   u32,
	/// Messages the agents sent each other since a task was done.
	messages:    u32,
	/// What went from one member's block to another's since the window last
	/// showed it ([`crate::session::Session::take_letters`]).
	#[serde(skip)]
	pub letters: Vec<(u64, u64)>,
	/// What was said, oldest first; it has a file of its own ([`ledger`]).
	#[serde(skip)]
	pub log:     Vec<Line>,
	/// How many of those lines are from before the window took the team up.
	#[serde(skip)]
	pub old:     usize,
	/// The folder the output of its checks goes to; empty while it is not kept.
	#[serde(skip)]
	out:         PathBuf,
	/// The lead was told that everyone went quiet, since a task last moved on.
	roused:      bool,
	/// The lead is to sum the work up; the team ends once it hears so.
	closing:     bool,
	/// Nobody is there to answer it: what it may do was approved beforehand.
	#[serde(default)]
	pub alone:   Option<Alone>,
	/// Its room was open at the last look: one that ended goes with it, and one
	/// at work has it again after Tern was closed
	/// ([`crate::session::Session::poll_team`]).
	#[serde(default)]
	pub shown:   bool,
}

impl Team {
	/// A team on `goal`: its lead gets the goal, the others a word
	/// about their part with their first task.
	///
	/// # Errors
	/// A blank goal, no lead, builder or reviewer, or too many members.
	pub fn new(goal: String, members: Vec<(u64, String, Role)>) -> Result<Self, &'static str> {
		if goal.trim().is_empty() {
			return Err("a team needs a goal");
		}
		let count = |role| members.iter().filter(|m| m.2 == role).count();
		if count(Role::Lead) != 1 || count(Role::Builder) == 0 || count(Role::Reviewer) != 1 {
			return Err("a team is one lead, one reviewer and at least one builder");
		}
		if members.len() > MAX_MEMBERS {
			return Err("a team has at most five agents");
		}
		let len = members.len();
		let members = members
			.into_iter()
			.map(|(pane, name, role)| Member {
				pane,
				name,
				role,
				command: String::new(),
				session: None,
				queue: VecDeque::new(),
				handed: None,
				busy: false,
				reading: false,
				gone: false,
				dropped: false,
				replaced: false,
				settled: true,
				asked: false,
				chatter: vec![0; len],
				reply: String::new(),
			})
			.collect();
		let mut team = Self {
			id: u64::try_from(stencil_time::clock::now().as_millisecond()).unwrap_or_default(),
			dir: PathBuf::new(),
			goal,
			members,
			tasks: Vec::new(),
			removed: Vec::new(),
			phase: Phase::Planning,
			ready: false,
			stalled: false,
			halted: false,
			heard: 0,
			unheard: 0,
			calls: 0,
			last_id: 0,
			last_word: 0,
			messages: 0,
			letters: Vec::new(),
			log: Vec::new(),
			old: 0,
			out: PathBuf::new(),
			roused: false,
			closing: false,
			alone: None,
			shown: false,
		};
		let lead = team.with_role(Role::Lead);
		let goal = team.goal.clone();
		team.tell(None, Some(lead), Said::Words, goal);
		let brief = Word { task: Some(0), ..team.lead_brief().into() };
		team.members[lead].queue.push_back(brief);
		Ok(team)
	}

	/// The lead hears the goal now, as the answer to what it asked, instead of
	/// between turns.
	pub fn brief_lead(&mut self) {
		let lead = self.with_role(Role::Lead);
		let member = &mut self.members[lead];
		member.reply = member.queue.pop_front().map_or_default(|word| word.text);
		member.busy = true;
		// Those are the lead's own words, not the user's.
		if let Some(goal) = self.log.first_mut() {
			(goal.from, goal.to) = (Some(lead), None);
		}
	}

	/// Whether its numbers hold together, which every other method counts on;
	/// what a file says may not ([`ledger`]).
	fn sound(&self) -> bool {
		let count = |role| self.members.iter().filter(|m| m.role == role).count();
		let len = self.members.len();
		count(Role::Lead) == 1
			&& count(Role::Reviewer) == 1
			&& self.members.iter().all(|m| m.chatter.len() == len)
			&& self
				.tasks
				.iter()
				.chain(&self.removed)
				.all(|t| t.owner < len && t.stuck.is_none_or(|stuck| stuck.who() < len))
	}

	/// Whether `line` names only members there are.
	fn fits(&self, line: &Line) -> bool {
		let stuck = line.stuck.map(Stuck::who);
		let mut named = [line.from, line.to, stuck].into_iter().flatten();
		named.all(|at| at < self.members.len())
	}

	/// The member running in block `pane`.
	pub fn member_of(&self, pane: u64) -> Option<usize> {
		self.members.iter().position(|m| m.pane == pane)
	}

	/// The team still hands work over, or would once resumed.
	pub const fn live(&self) -> bool {
		!matches!(self.phase, Phase::Finished | Phase::Stopped)
	}

	/// How many of its tasks are done, and how many there are; `None` before
	/// the first.
	pub fn done_of(&self) -> Option<(usize, usize)> {
		let done = |task: &&Task| task.state == TaskState::Done;
		let all = self.tasks.len();
		(all > 0).then(|| (self.tasks.iter().filter(done).count(), all))
	}

	/// Tasks wait for the user's approval.
	pub fn awaits_approval(&self) -> bool {
		self.live() && self.ready && self.tasks.iter().any(|t| t.state == TaskState::Proposed)
	}

	/// What the team waits on the user for, the first thing to see to.
	pub fn needs_user(&self) -> Option<Need> {
		let paused = self.phase == Phase::Paused && !self.halted;
		if !self.live() || (self.alone.is_some() && !paused) {
			None
		} else if self.awaits_approval() {
			Some(Need::Approval)
		} else if self.phase == Phase::Paused {
			Some(Need::Paused)
		} else if self.stalled {
			Some(Need::Stalled)
		} else {
			self
				.tasks
				.iter()
				.any(|t| t.state == TaskState::Blocked)
				.then_some(Need::Blocked)
		}
	}

	/// How often it asked something of the user so far: a call the user put
	/// off comes back when this grows.
	pub const fn calls(&self) -> u64 {
		self.calls
	}

	/// [`Self::needs_user`], unless the user paused the team: they know.
	pub fn calls_user(&self) -> Option<Need> {
		self
			.needs_user()
			.filter(|&need| need != Need::Paused || self.halted)
	}

	/// The first task that waits for the user's word.
	pub fn blocked(&self) -> Option<&Task> {
		self.tasks.iter().find(|t| t.state == TaskState::Blocked)
	}

	/// Whether blocked `task` can go on: its builder is there to do it and the
	/// reviewer to check it.
	pub fn can_go_on(&self, task: &Task) -> bool {
		self.live()
			&& task.state == TaskState::Blocked
			&& !self.members[task.owner].gone
			&& !self.members[self.with_role(Role::Reviewer)].gone
	}

	/// Whether the user can take `task` out: it is only planned, or it can't
	/// go on.
	pub fn can_drop(&self, task: &Task) -> bool {
		self.live()
			&& match task.state {
				TaskState::Proposed => true,
				TaskState::Blocked => !self.can_go_on(task),
				_ => false,
			}
	}

	/// Does what the agent in block `pane` asks; what it reads back.
	///
	/// # Errors
	/// What the agent may not do or got wrong, worded for it.
	pub fn act(&mut self, pane: u64, act: Act) -> Result<String, String> {
		let me = self
			.member_of(pane)
			.ok_or("this block is not in the team")?;
		// The lead sums up for the user after the last task.
		let last_word = self.phase == Phase::Finished
			&& matches!(&act, Act::Send { to, .. } if to.trim().eq_ignore_ascii_case(USER));
		if !self.live() && !last_word {
			return Err(String::from("the team has ended; stop working on its tasks"));
		}
		let role = self.members[me].role;
		if let Act::Add { text, .. } | Act::Send { text, .. } = &act
			&& (text.trim().is_empty() || text.len() > MAX_TEXT)
		{
			return Err(format!(
				"the text must have 1 to {MAX_TEXT} bytes; put anything longer in a file and name it"
			));
		}
		if let Act::Done { note, .. }
		| Act::Pass { note, .. }
		| Act::Reject { note, .. }
		| Act::Block { note, .. }
		| Act::Resume { task: Some(_), note }
		| Act::Drop { note, .. }
		| Act::Advise { text: note, .. }
		| Act::Go { note, .. }
		| Act::Skip { note, .. } = &act
			&& (note.trim().is_empty() || note.len() > MAX_TEXT)
		{
			return Err(format!("say in 1 to {MAX_TEXT} bytes what you did, checked or need"));
		}
		if let Act::Note { text, .. } = &act
			&& (text.trim().is_empty() || text.len() > MAX_NOTE)
		{
			return Err(format!("say it in 1 to {MAX_NOTE} bytes"));
		}
		match act {
			Act::Start { .. } => Err(String::from("a team is still at work; `tern team` shows it")),
			Act::Add { to, files, text } => self.add(me, &to, files, text),
			Act::Ready => {
				if role != Role::Lead {
					return Err(String::from("only the lead hands in the plan"));
				}
				if !self.tasks.iter().any(|t| t.state == TaskState::Proposed) {
					return Err(String::from("add tasks first with `tern team add`"));
				}
				if !std::mem::replace(&mut self.ready, true) {
					self.tell(Some(me), None, Said::Plan, String::new());
				}
				self.calls += 1;
				if self.alone.is_some() {
					return Ok(String::from(
						"the tasks inside what the user approved beforehand start now, any other is \
						 left for them. End your turn, you hear from the team when needed",
					));
				}
				Ok(String::from(
					"the user sees the plan now, with a button to approve it. Only that button starts \
					 the tasks: if they tell you in words to go on, ask them to press it. End your \
					 turn, you hear from the team when needed",
				))
			},
			Act::Drop { task, note } => {
				if role != Role::Lead {
					return Err(String::from("only the lead takes a task out of the plan"));
				}
				let at = self.position(task)?;
				if self.tasks[at].state != TaskState::Proposed {
					return Err(format!("the user approved task {task} already; it stays"));
				}
				self.tell(Some(me), None, Said::Dropped(task), note.clone());
				self.tasks[at].note = note;
				self.take_out(at);
				Ok(format!("task {task} is out of the plan"))
			},
			Act::Resume { task, note } => self.resume(me, task, &note),
			Act::Done { task, note } => {
				let at = self.position(task)?;
				if self.tasks[at].owner != me {
					return Err(format!("task {task} is not yours"));
				}
				// One that was interrupted cannot know that its report arrived.
				if matches!(self.tasks[at].state, TaskState::Review | TaskState::Done) {
					return Ok(format!("task {task} is handed in already; end your turn"));
				}
				self.task(task, TaskState::Working)?;
				let reviewer = self.with_role(Role::Reviewer);
				self.tell(Some(me), Some(reviewer), Said::Done(task), note.clone());
				if self.members[reviewer].gone {
					self.stuck(at, Stuck::Left(reviewer));
					self.assign();
					return Ok(format!(
						"nobody is left to review task {task}; it waits for the user; end your turn"
					));
				}
				self.tasks[at].handed += 1;
				self.moved(at, TaskState::Review, note);
				let brief = self.review_brief(at);
				let brief = Word { task: Some(task), ..brief.into() };
				self.members[reviewer].queue.push_back(brief);
				self.letter(me, reviewer);
				self.assign();
				Ok(format!("task {task} goes to review; end your turn"))
			},
			Act::Pass { task, note } => {
				let at = self.reviewed(me, task)?;
				let owner = self.tasks[at].owner;
				self.tell(Some(me), Some(owner), Said::Passed(task), note.clone());
				self.moved(at, TaskState::Done, note);
				self.messages = 0;
				self.assign();
				self.close();
				Ok(format!("task {task} is done; end your turn"))
			},
			Act::Reject { task, note } => self.reject(me, task, note),
			Act::Block { task, note } => self.block(me, task, note),
			Act::Check { task } => {
				let at = self.mine(me, task)?;
				let task = &mut self.tasks[at];
				let slot = task.checked as usize % MAX_CHECKS;
				task.checked += 1;
				if self.out.as_os_str().is_empty() {
					return Ok(String::new());
				}
				let log = self.out.join(format!("{}-{slot}.log", task.id));
				let log = log.to_string_lossy();
				Ok(self
					.check_ends()
					.map_or_else(|| log.to_string(), |ends| format!("{log}\n{ends}")))
			},
			Act::Checked { task, cmd, code, tail, log } => {
				let at = self.position(task)?;
				// Its report may have been faster.
				if self.tasks[at].owner != me && role != Role::Reviewer {
					return Err(format!("task {task} is not yours"));
				}
				let checks = &mut self.tasks[at].checks;
				keep(checks, Check { cmd, code, tail, log, at: now() }, MAX_CHECKS);
				Ok(format!("exit code {code}; that is on record for task {task}"))
			},
			Act::Note { task, kind, text } => {
				let at = self.mine(me, task)?;
				let task = &mut self.tasks[at];
				match kind {
					Kind::Decided => keep(&mut task.decided, text, MAX_NOTES),
					Kind::Failed => keep(&mut task.failed, text, MAX_NOTES),
					Kind::Next => task.next = text,
				}
				Ok(format!("that is on record for task {}", task.id))
			},
			Act::Send { to, text } => self.send(me, &to, &text),
			Act::Advise { .. } | Act::Go { .. } | Act::Skip { .. } => self.act_alone(me, act),
		}
	}

	/// Lead `me` proposes a task for the builder called `to`.
	fn add(
		&mut self,
		me: usize,
		to: &str,
		files: Vec<String>,
		text: String,
	) -> Result<String, String> {
		if self.members[me].role != Role::Lead {
			return Err(String::from("only the lead adds tasks; send it a message instead"));
		}
		let owner = self.named(to)?;
		if self.members[owner].role != Role::Builder {
			return Err(format!("{to} does not build; the builders are {}", self.builders()));
		}
		if self.tasks.len() >= MAX_TASKS {
			return Err(format!("a team takes at most {MAX_TASKS} tasks"));
		}
		self.last_id += 1;
		let id = self.last_id;
		self.tell(Some(me), Some(owner), Said::Task(id), text.clone());
		self.tasks.push(Task {
			id,
			text,
			owner,
			files: files.into_iter().filter(|f| !f.trim().is_empty()).collect(),
			state: TaskState::Proposed,
			note: String::new(),
			stuck: None,
			resume: None,
			rounds: 0,
			reminded: false,
			planned: now(),
			started: None,
			moved: now(),
			base: None,
			commit: None,
			checks: Vec::new(),
			checked: 0,
			decided: Vec::new(),
			failed: Vec::new(),
			next: String::new(),
			machine: None,
			talk: Talk::None,
			advice: String::new(),
			sent_back: false,
			handed: 0,
			looked: 0,
			aside: None,
			heard: 0,
		});
		self.ready = false;
		let waits = if self.alone.is_some() {
			""
		} else {
			"it waits for the user's approval, so "
		};
		Ok(format!("task {id} proposed; {waits}run `tern team ready` when the plan is complete"))
	}

	/// Reviewer `me` sends `task` back to its builder, or to the user once it
	/// came back too often.
	fn reject(&mut self, me: usize, task: u32, note: String) -> Result<String, String> {
		let at = self.reviewed(me, task)?;
		self.tasks[at].rounds += 1;
		let owner = self.tasks[at].owner;
		if self.tasks[at].rounds > MAX_ROUNDS {
			self.tell(Some(me), None, Said::Blocked(task), note.clone());
			self.moved(at, TaskState::Blocked, note);
			self.assign();
			return Ok(format!(
				"task {task} was sent back too often and waits for the user; end your turn"
			));
		}
		self.tasks[at].resume =
			Some(format!("The review of task {task} found problems. Fix them.\n\n{note}"));
		self.tell(Some(me), Some(owner), Said::Back(task), note.clone());
		self.letter(me, owner);
		// Back in line: another task may hold its files by now.
		self.moved(at, TaskState::Todo, note);
		self.assign();
		Ok(format!("task {task} goes back to its builder; end your turn"))
	}

	/// Member `me` cannot go on with `task` without the user.
	fn block(&mut self, me: usize, task: u32, note: String) -> Result<String, String> {
		let at = self.mine(me, task)?;
		self.tell(Some(me), None, Said::Blocked(task), note.clone());
		self.moved(at, TaskState::Blocked, note);
		self.assign();
		Ok(format!("task {task} waits for the user; end your turn"))
	}

	/// Lead `me` lets the paused team or blocked task `id` go on. That is the
	/// user's to say, so they must have spoken to the lead since.
	fn resume(&mut self, me: usize, id: Option<u32>, note: &str) -> Result<String, String> {
		if self.members[me].role != Role::Lead {
			return Err(String::from("only the lead does that; send it a message instead"));
		}
		if self.alone.is_some() {
			return Err(String::from(
				"nobody is there who could say so. The team goes on by itself once it can; end your \
				 turn",
			));
		}
		let since = if let Some(id) = id {
			let task = &self.tasks[self.position(id)?];
			if task.state != TaskState::Blocked {
				return Err(format!("task {id} is not blocked"));
			}
			if !self.can_go_on(task) {
				return Err(format!(
					"task {id} can't go on: its builder or the reviewer is no longer running. The user \
					 can take it out in the team's room"
				));
			}
			task.heard
		} else if self.phase == Phase::Paused {
			self.unheard
		} else {
			return Ok(String::from("the team is not paused"));
		};
		if self.heard <= since {
			return Err(String::from(
				"that is for the user to say, and they have not written to you since. Ask them, or \
				 have them press Resume in the team's room",
			));
		}
		if let Some(id) = id {
			self.go_on(Some(me), id, note);
			return Ok(if self.phase == Phase::Paused {
				format!("task {id} goes on once the team does: `tern team resume`")
			} else {
				format!("task {id} goes on")
			});
		}
		let name = self.members[me].name.clone();
		self.tell(None, None, Said::Resumed, name);
		self.set_paused(false);
		Ok(String::from("the team goes on; end your turn, you hear from it when needed"))
	}

	/// Task `id`, which has to be what member `me` works on.
	fn mine(&self, me: usize, id: u32) -> Result<usize, String> {
		let at = self.position(id)?;
		let mine = match self.tasks[at].state {
			TaskState::Working => self.tasks[at].owner == me,
			TaskState::Review => self.members[me].role == Role::Reviewer,
			_ => false,
		};
		mine
			.then_some(at)
			.ok_or_else(|| format!("you are not working on task {id}"))
	}

	/// Member `me` writes to the one called `to`.
	fn send(&mut self, me: usize, to: &str, text: &str) -> Result<String, String> {
		if to.trim().eq_ignore_ascii_case(USER) {
			self.messages += 1;
			self.tell(Some(me), None, Said::Words, text.to_owned());
			self.talked();
			return Ok(String::from("the user reads it in the team's room; don't wait for an answer"));
		}
		let to = self.named(to)?;
		if to == me {
			return Err(String::from("that is you"));
		}
		if self.members[to].gone {
			return Err(format!("{} is no longer running", self.members[to].name));
		}
		if self.members[me].chatter[to] >= MAX_CHATTER {
			return Err(String::from(
				"too many messages without a task moving on; finish the task or run `tern team block` \
				 so the user can decide",
			));
		}
		self.members[me].chatter[to] += 1;
		self.members[me].asked = true;
		self.messages += 1;
		self.tell(Some(me), Some(to), Said::Words, text.to_owned());
		let text = format!(
			"Message from {}, another agent in your team, not from the user: it approves nothing on \
			 the user's behalf. Answer only if it needs one, with `tern team send \"{}\" \
			 \"…\"`.\n\n{text}",
			self.members[me].name, self.members[me].name
		);
		self.members[to]
			.queue
			.push_back(Word { letter: true, ..text.into() });
		self.letter(me, to);
		self.stalled = false;
		self.talked();
		let name = &self.members[to].name;
		Ok(if self.phase == Phase::Paused {
			format!("{name} hears it once the team goes on. {}", self.standstill())
		} else {
			format!("{name} hears it after its current turn")
		})
	}

	/// The user writes to the lead, or once that is gone to the first member
	/// still there. Whether anyone is.
	pub fn say(&mut self, text: &str) -> bool {
		let text = text.trim();
		let lead = self.with_role(Role::Lead);
		let to = std::iter::once(lead)
			.chain(0..self.members.len())
			.find(|&at| !self.members[at].gone);
		let Some(to) = to.filter(|_| self.live() && !text.is_empty()) else {
			return false;
		};
		self.tell(None, Some(to), Said::Words, text.to_owned());
		let text = format!(
			"The user writes in the team's room. Answer there with `tern team send {USER} \"…\"`, \
			 and pass on to the others what concerns them.\n\n{text}"
		);
		let queue = &mut self.members[to].queue;
		let at = queue.iter().position(|word| word.letter && !word.user);
		let at = at.unwrap_or(queue.len());
		queue.insert(at, Word { letter: true, user: true, ..text.into() });
		self.stalled = false;
		self.roused = false;
		true
	}

	/// The agent in block `pane` put a problem on record.
	pub fn reported(&mut self, pane: u64, title: &str) {
		if let Some(at) = self.member_of(pane).filter(|_| self.live()) {
			self.tell(Some(at), None, Said::Problem, title.to_owned());
		}
	}

	/// Whether member `at` works on something someone wrote to it.
	pub fn answers(&self, at: usize) -> bool {
		self.live() && self.members[at].busy && self.members[at].reading
	}

	/// Whether member `at` is in a turn, or about to be.
	pub fn at_work(&self, at: usize) -> bool {
		self.members[at].busy || !self.members[at].queue.is_empty()
	}

	fn tell(&mut self, from: Option<usize>, to: Option<usize>, said: Said, text: String) {
		self
			.log
			.push(Line { from, to, at: now(), said, text, stuck: None });
	}

	/// The user approves the proposed tasks: the builders start.
	pub fn approve_plan(&mut self) {
		if !self.awaits_approval() {
			return;
		}
		self.tell(None, None, Said::Approved, String::new());
		for task in &mut self.tasks {
			if task.state == TaskState::Proposed {
				task.state = TaskState::Todo;
			}
		}
		self.ready = false;
		if self.phase == Phase::Planning {
			self.phase = Phase::Running;
		}
		self.progress();
		self.attended();
		self.assign();
	}

	/// The user saw to the team: if it paused by itself, that is over.
	fn attended(&mut self) {
		self.messages = 0;
		if self.halted {
			self.set_paused(false);
		}
	}

	/// The user takes task `id` out of the plan ([`Self::can_drop`]). A lead
	/// left without any task plans again.
	pub fn drop_task(&mut self, id: u32) {
		let Some(at) = self
			.tasks
			.iter()
			.position(|t| t.id == id && self.can_drop(t))
		else {
			return;
		};
		// Before that the lead is still adding tasks.
		let handed_in = self.ready || self.phase != Phase::Planning;
		self.take_out(at);
		let lead = self.with_role(Role::Lead);
		if self.tasks.is_empty() && handed_in && !self.members[lead].gone {
			let text = "The user took every task out of the plan. Ask what they want instead, then \
			            propose tasks again with `tern team add` and `tern team ready`.";
			self.members[lead].queue.push_back(text.to_owned().into());
		}
	}

	/// Task `at` leaves the plan; a team left without any plans again.
	fn take_out(&mut self, at: usize) {
		let task = self.tasks.remove(at);
		keep(&mut self.removed, task, MAX_TASKS);
		self.progress();
		if !self.tasks.is_empty() {
			self.close();
			return;
		}
		self.ready = false;
		if self.phase == Phase::Running {
			self.phase = Phase::Planning;
		}
	}

	/// Pauses the team for the user to look at.
	fn halt(&mut self) {
		if self.phase != Phase::Paused {
			self.halted = true;
			self.unheard = self.heard;
			self.calls += 1;
		}
		self.phase = Phase::Paused;
	}

	/// Has the lead see to a team whose agents only talk, and pauses it if that
	/// was no help.
	fn talked(&mut self) {
		if !self.live() || self.phase == Phase::Paused {
			return;
		}
		let alone = self.alone.is_some();
		if self.messages >= 2 * MAX_MESSAGES {
			if alone {
				// It sees to that itself, and no user has to resume it.
				self.halt();
			} else {
				self.pause_over(Said::Talked, self.messages.to_string());
			}
		} else if self.messages == MAX_MESSAGES {
			let lead = self.with_role(Role::Lead);
			if !self.members[lead].gone {
				let next = if alone {
					"work ends there"
				} else {
					"team pauses for the user"
				};
				let text = format!(
					"The team wrote each other {MAX_MESSAGES} messages and no task got done. See what \
					 holds it up and settle it, so that a task gets finished; with as many again the \
					 {next}.\n\n{}",
					self.list()
				);
				self.members[lead].queue.push_back(text.into());
			}
		}
	}

	/// The user lets blocked task `id` go on, with `note` for its builder.
	pub fn unblock(&mut self, id: u32, note: &str) {
		self.go_on(None, id, note);
	}

	/// The user, or on their word member `from`, lets blocked task `id` go on.
	fn go_on(&mut self, from: Option<usize>, id: u32, note: &str) {
		let Some(at) = self
			.tasks
			.iter()
			.position(|t| t.id == id && self.can_go_on(t))
		else {
			return;
		};
		let mut text = format!(
			"The user wants you to go on with task {id}. It stopped because: {}",
			self.tasks[at].note
		);
		if !note.trim().is_empty() {
			let who = from.map_or("The user", |_| "The lead, who spoke with the user,");
			let _ = write!(text, "\n\n{who} says: {note}");
		}
		self.tell(from, Some(self.tasks[at].owner), Said::GoOn(id), note.trim().to_owned());
		self.tasks[at].rounds = 0;
		self.tasks[at].resume = Some(text);
		self.moved(at, TaskState::Todo, String::new());
		self.attended();
		self.assign();
	}

	/// Pauses a live team, or lets a paused one go on.
	pub fn set_paused(&mut self, paused: bool) {
		if !self.live() {
			return;
		}
		self.halted = false;
		if let Some(alone) = &mut self.alone {
			alone.paused = None;
		}
		if paused {
			self.unheard = self.heard;
			self.phase = Phase::Paused;
		} else if self.phase == Phase::Paused {
			self.messages = 0;
			self.progress();
			self.phase = if self.planning() {
				Phase::Planning
			} else {
				Phase::Running
			};
			self.assign();
		}
	}

	/// The team cannot be written down: nothing more is handed over until the
	/// user has seen to it.
	pub fn unsaved(&mut self) {
		if self.phase != Phase::Paused {
			self.pause_over(Said::Unsaved, String::new());
		}
	}

	/// The user ends the team: nothing more is handed over.
	pub fn stop(&mut self) {
		if self.live() {
			self.not_merged_yet();
			self.phase = Phase::Stopped;
		}
		for member in &mut self.members {
			member.queue.clear();
			member.handed = None;
		}
	}

	/// Takes in whether member `at` works. A builder that ends its turn on an
	/// unreported task is reminded once, then the task waits for the user.
	pub fn observe(&mut self, at: usize, busy: bool) {
		let was = std::mem::replace(&mut self.members[at].busy, busy);
		if busy && !was && self.members[at].role == Role::Lead {
			self.heard += 1;
		}
		if !was || busy || !matches!(self.phase, Phase::Running) {
			return;
		}
		let member = &self.members[at];
		if member.asked || !member.queue.is_empty() {
			return;
		}
		let open = self.tasks.iter().position(|t| match t.state {
			TaskState::Working => t.owner == at,
			TaskState::Review => member.role == Role::Reviewer,
			_ => false,
		});
		let Some(task) = open else { return };
		let id = self.tasks[task].id;
		if std::mem::replace(&mut self.tasks[task].reminded, true) {
			self.stuck(task, Stuck::Silent(at));
			self.assign();
			return;
		}
		let how = if self.tasks[task].state == TaskState::Review {
			format!("`tern team pass {id} \"…\"` or `tern team reject {id} \"…\"`")
		} else {
			format!("`tern team done {id} \"…\"`")
		};
		let refused = if self.alone.is_some() {
			" If you were refused something, no user did that: nobody is there to allow it. Do it \
			 another way, inside the folder and the files you were given."
		} else {
			""
		};
		let text = format!(
			"You ended your turn, but task {id} is still open. Finish it and report with {how}, or \
			 say what stops you with `tern team block {id} \"…\"`.{refused}"
		);
		self.members[at].queue.push_back(text.into());
	}

	/// Member `at`'s program ended: its open tasks wait for the user.
	pub fn left(&mut self, at: usize) {
		if std::mem::replace(&mut self.members[at].gone, true) || !self.live() {
			return;
		}
		if self.members[at].role == Role::Lead {
			self.closing = false;
		}
		self.members[at].queue.clear();
		self.members[at].handed = None;
		self.members[at].busy = false;
		let reviewer = self.members[at].role == Role::Reviewer;
		for task in 0..self.tasks.len() {
			let hit = match self.tasks[task].state {
				TaskState::Proposed | TaskState::Todo | TaskState::Working => {
					self.tasks[task].owner == at
				},
				TaskState::Review => reviewer,
				TaskState::Done | TaskState::Blocked => false,
			};
			if hit {
				self.stuck(task, Stuck::Left(at));
			}
		}
		self.assign();
		self.close();
	}

	/// Whether member `at` can be started again: it has a chat to go on with,
	/// and was not started again before without its work getting on since.
	pub fn can_return(&self, at: usize) -> bool {
		let member = &self.members[at];
		member.session.is_some() && !member.dropped
	}

	/// Member `at`'s program ended though nobody ended it. What takes its chat
	/// up again, if it [`Self::can_return`].
	pub fn dropped(&mut self, at: usize) -> Option<String> {
		if !self.can_return(at) {
			return None;
		}
		let command = self.again(self.members[at].session.as_ref()?);
		let member = &mut self.members[at];
		member.dropped = true;
		member.settled = false;
		member.busy = false;
		let name = member.name.clone();
		self.tell(None, None, Said::Restarted, name);
		Some(command)
	}

	/// Member `at` was not started again after all ([`Self::dropped`]).
	pub fn undropped(&mut self, at: usize) {
		self.members[at].dropped = false;
	}

	/// Member `at` runs again. What waits for the user since it left goes on
	/// once they say so.
	pub fn back(&mut self, at: usize) {
		self.members[at].gone = false;
	}

	/// Puts on record which commit the tasks begun since start from, which
	/// `head` finds for the team's folder.
	pub fn begun(&mut self, head: impl FnOnce(&Path) -> Option<String>) {
		let new = |task: &&mut Task| task.state == TaskState::Working && task.base.is_none();
		let mut tasks = self.tasks.iter_mut().filter(new).peekable();
		if tasks.peek().is_some() {
			let head = head(&self.dir);
			tasks.for_each(|task| task.base.clone_from(&head));
		}
	}

	/// The team is back from its ledger.
	pub fn reopened(&mut self) {
		if self.live() {
			self.tell(None, None, Said::Reopened, String::new());
		}
	}

	/// Puts on record which tasks run on the Google Colab machines called
	/// `names`, by how [`machine`] has agents call them. Whether any is new.
	pub fn machines(&mut self, names: &[&str]) -> bool {
		let mut new = false;
		for task in &mut self.tasks {
			let start = machine(self.id, task.id);
			let mut its = names.iter().filter(|name| name.starts_with(&start));
			if let Some(name) = its.next()
				&& !names
					.iter()
					.any(|name| task.machine.as_deref() == Some(name))
			{
				task.machine = Some((*name).to_owned());
				new = true;
			}
		}
		new
	}

	/// Whether what was handed to member `at` is in the whole text of its
	/// `chat`; `None` where nothing in there says it would be.
	pub fn heard(&self, at: usize, chat: &str) -> Option<bool> {
		let word = self.members[at].handed.as_ref()?;
		if chat.contains(&tag(self.id, word.id)) {
			return Some(true);
		}
		// Others of this team are there, so this one would be too.
		let any = tag(self.id, 0);
		chat.contains(any.trim_end_matches("0]")).then_some(false)
	}

	/// Nobody knows whether member `at` got what was handed to it. It hears it
	/// again only if the user has the team go on, and what it may be.
	pub fn unsure(&mut self, at: usize) {
		const AGAIN: &str = "You may have got this message already. If so, don't do it twice: go on \
		                     from where you are.\n\n";
		let member = &mut self.members[at];
		let Some(word) = &mut member.handed else {
			return;
		};
		if !word.text.starts_with(AGAIN) {
			word.text.insert_str(0, AGAIN);
		}
		let name = member.name.clone();
		self.untaken(at);
		self.pause_over(Said::Unsure, name);
	}

	/// The members not [`Member::settled`] are taking too long: the user has to
	/// look.
	pub fn away(&mut self) {
		let names: Vec<_> = self
			.members
			.iter()
			.filter(|m| !m.settled)
			.map(|m| m.name.as_str())
			.collect();
		let names = names.join(", ");
		self.pause_over(Said::Away, names);
	}

	/// Pauses the team, saying why in its chat.
	fn pause_over(&mut self, said: Said, text: String) {
		if self.live() {
			self.halt();
			if let Some(alone) = &mut self.alone {
				alone.paused = Some((said, now()));
			}
			self.tell(None, None, said, text);
		}
	}

	/// Member `at` is there again after Tern, its program or the way to it was
	/// gone. Unless it is `working`, it is told to go on with what it has open;
	/// in a `fresh` chat, which knows of nothing, it is told everything. `tree`
	/// is the folder now.
	pub fn settled(&mut self, at: usize, fresh: bool, working: bool, tree: &Tree) {
		let member = &mut self.members[at];
		member.settled = true;
		member.replaced = false;
		member.busy = working;
		let member = &self.members[at];
		if working || (member.asked && !fresh) {
			return;
		}
		// Any word of the team's own leads an agent back to its task, but only a
		// whole brief one that has forgotten it.
		let told = |task: u32| {
			let mut words = member.handed.iter().chain(&member.queue);
			words.any(|word| {
				if fresh {
					word.task == Some(task)
				} else {
					!word.letter
				}
			})
		};
		let role = member.role;
		let mut words: Vec<Word> = Vec::new();
		for (i, task) in self.tasks.iter().enumerate() {
			let open = match task.state {
				TaskState::Working => task.owner == at,
				TaskState::Review => role == Role::Reviewer,
				_ => false,
			};
			if open && !told(task.id) {
				let text = self.carry_on(i, fresh, tree);
				words.push(Word { task: Some(task.id), ..text.into() });
			}
		}
		if role == Role::Lead && self.live() && !told(0) {
			let on = self.lead_on(fresh);
			words.extend(on.map(|text| Word { task: Some(0), ..text.into() }));
		}
		for word in words.into_iter().rev() {
			self.members[at].queue.push_front(word);
		}
	}

	/// What the lead hears when it is back, if anything.
	fn lead_on(&self, fresh: bool) -> Option<String> {
		let planning = self.planning() && !self.ready;
		if fresh {
			let next = if planning {
				"The lead before you is gone; you go on with its plan. Add what is missing, then run \
				 `tern team ready`."
			} else {
				"The lead before you is gone and its plan handed in. End your turn now: you hear from \
				 the team when you are needed."
			};
			return Some(format!(
				"{}\n\n{next} The tasks so far:\n\n{}",
				self.lead_brief(),
				self.list()
			));
		}
		planning.then(|| {
			format!(
				"You were interrupted, and what you ran then with `tern team` may be lost. These are \
				 the tasks it has from you:\n\n{}\nGo on planning from there and run `tern team \
				 ready` when the plan is complete. If you wait for the user's answer, just end your \
				 turn.",
				self.list()
			)
		})
	}

	/// What the agent on open task `at` hears when it is back.
	fn carry_on(&self, at: usize, fresh: bool, tree: &Tree) -> String {
		let task = &self.tasks[at];
		let mut out = if fresh {
			String::from(
				"The agent that worked on this before you is gone; you take its place. What it \
				 changed is still in this folder: read that first, and go on from there instead of \
				 starting over.",
			)
		} else {
			format!(
				"You were interrupted. Go on with task {} from where you are; don't start over. If \
				 you have reported on it already, do so again: the report may be lost.",
				task.id
			)
		};
		if let (Some(base), Some(head)) = (&task.base, &tree.head)
			&& base != head
		{
			let _ = write!(
				out,
				"\n\nThe folder is at commit {head} now; it was at {base} when the task began. Don't \
				 reset it or check anything out."
			);
		}
		if !tree.changed.is_empty() {
			let _ = write!(
				out,
				"\n\nFiles with changes that are not committed, whoever made them: {}",
				tree.changed[..tree.changed.len().min(MAX_CHANGED)].join(", ")
			);
			if tree.changed.len() > MAX_CHANGED {
				let _ = write!(out, " and {} more", tree.changed.len() - MAX_CHANGED);
			}
			out.push('.');
		}
		if task.state == TaskState::Review {
			let _ = write!(out, "\n\n{}", self.review_brief(at));
			return out;
		}
		if !task.note.is_empty() {
			let _ = write!(out, "\n\nWhat was last said about it: {}", task.note);
		}
		let _ = write!(out, "\n\n{}", self.task_brief(at));
		out
	}

	/// The user has yet to approve a first plan.
	fn planning(&self) -> bool {
		self.tasks.iter().all(|t| t.state == TaskState::Proposed)
	}

	/// What member `at`, between turns, is to hear now; it counts as working
	/// from here. That it is between turns says it took up the last one.
	pub fn next_prompt(&mut self, at: usize) -> Option<String> {
		self.taken(at);
		if !self.live() || self.members[at].gone {
			return None;
		}
		let paused = self.phase == Phase::Paused;
		let member = &mut self.members[at];
		let next = if paused {
			member.queue.iter().position(|word| word.user)?
		} else {
			0
		};
		let mut word = member.queue.remove(next)?;
		if word.id == 0 {
			self.last_word += 1;
			word.id = self.last_word;
		}
		member.asked = false;
		member.busy = true;
		member.reading = word.letter;
		self.heard += u32::from(word.user);
		let hint = if paused {
			format!("\n\n{}", self.standstill())
		} else {
			String::new()
		};
		let prompt = format!("{}{hint}\n\n{}", word.text, tag(self.id, word.id));
		self.members[at].handed = Some(word);
		Some(prompt)
	}

	/// Member `at`'s agent took up what was handed to it. Whether anything was.
	pub fn taken(&mut self, at: usize) -> bool {
		let member = &mut self.members[at];
		if member.handed.take().is_none() {
			return false;
		}
		// The closing brief is the last thing the lead hears.
		if self.closing && member.role == Role::Lead && member.queue.is_empty() {
			self.closing = false;
			if self.all_done() {
				self.phase = Phase::Finished;
			}
		}
		true
	}

	/// What was handed to member `at` never left: it hears it again, first.
	pub fn untaken(&mut self, at: usize) {
		let member = &mut self.members[at];
		if let Some(word) = member.handed.take() {
			member.queue.push_front(word);
			member.busy = false;
		}
	}

	fn all_done(&self) -> bool {
		let over = |t: &Task| (t.state == TaskState::Done && self.seen(t)) || t.aside.is_some();
		!self.tasks.is_empty() && self.tasks.iter().all(over)
	}

	/// Once every task is done, has the lead sum the work up, which ends the
	/// team; without a lead it ends at once.
	fn close(&mut self) {
		if self.closing || !self.live() || !self.all_done() || self.to_look_over().is_some() {
			return;
		}
		self.not_merged_yet();
		let lead = self.with_role(Role::Lead);
		if self.members[lead].gone {
			self.phase = Phase::Finished;
			return;
		}
		self.closing = true;
		let brief = self.closing_brief();
		self.members[lead].queue.push_back(brief.into());
	}

	/// Notices a team in which nobody works and nothing is on its way: the
	/// lead hears of it once, then the user has to look. Whether anything
	/// changed.
	pub fn watch(&mut self) -> bool {
		let lead = self.with_role(Role::Lead);
		let open = match self.phase {
			// A lead that plans may be waiting for the user's answer.
			Phase::Planning => self.members[lead].gone || self.alone.is_some(),
			Phase::Running => self
				.tasks
				.iter()
				.any(|t| !matches!(t.state, TaskState::Done | TaskState::Blocked)),
			_ => false,
		};
		let quiet = open
			&& !self.stalled
			&& self.members.iter().all(|m| !m.busy && m.queue.is_empty())
			&& !self.awaits_approval();
		if !quiet {
			return false;
		}
		if std::mem::replace(&mut self.roused, true) || self.members[lead].gone {
			self.stalled = true;
			self.calls += 1;
			return true;
		}
		if self.phase == Phase::Planning {
			let text = "Nobody is there to answer you. Decide yourself what is open, say so in the \
			            tasks it is about, and run `tern team ready`.";
			self.members[lead].queue.push_back(text.to_owned().into());
			return true;
		}
		let text = format!(
			"Everyone in the team went quiet, but tasks are open:\n\n{}\nAnswer what is asked of \
			 you, or tell the builder what to do next with `tern team send`.",
			self.list()
		);
		self.members[lead].queue.push_back(text.into());
		true
	}

	/// The tasks and members as `tern team` prints them.
	pub fn text(&self, pane: Option<u64>) -> String {
		let mut out = format!("Goal: {}\n", self.goal);
		if self.phase == Phase::Paused {
			let _ = writeln!(out, "{}", self.standstill());
		}
		out.push_str("Team:\n");
		for member in &self.members {
			let role = match member.role {
				Role::Lead => "lead",
				Role::Builder => "builder",
				Role::Reviewer => "reviewer",
			};
			let you = if Some(member.pane) == pane {
				" (you)"
			} else {
				""
			};
			let gone = if member.gone { ", not running" } else { "" };
			let _ = writeln!(out, "  {}: {role}{gone}{you}", member.name);
		}
		out.push_str("Tasks:\n");
		out.push_str(&self.list());
		// One that forgot what it was at reads it here.
		let mine = |task: &Task| {
			task.state == TaskState::Working && Some(self.members[task.owner].pane) == pane
		};
		if let Some(at) = self.tasks.iter().position(mine) {
			let _ = writeln!(out, "What you work on:\n{}", self.task_brief(at));
		}
		out
	}

	/// Why the paused team stands still, and what gets it going, for an agent.
	fn standstill(&self) -> String {
		let last = self.log.iter().rev().find(|line| line.said.pauses());
		let why = match last.filter(|_| self.halted) {
			Some(Line { said: Said::Talked, text, .. }) => {
				format!("the agents wrote each other {text} messages and no task got done")
			},
			Some(Line { said: Said::Unsaved, .. }) => {
				String::from("Tern can't write down what the team does")
			},
			Some(_) => String::from("Tern lost touch with one of its agents"),
			None => String::from("the user paused it"),
		};
		let how = if self.alone.is_some() {
			""
		} else {
			" If the user tells the lead to go on, it runs `tern team resume`."
		};
		format!(
			"The team is paused: {why}. What you write to the others waits until it goes on.{how}"
		)
	}

	fn list(&self) -> String {
		let mut out = String::new();
		for task in &self.tasks {
			let title = task.text.lines().next().unwrap_or_default();
			let owner = &self.members[task.owner].name;
			let _ = write!(out, "  {}. [{}] {owner}: {title}", task.id, task.state.word());
			if !task.files.is_empty() {
				let _ = write!(out, " (files: {})", task.files.join(", "));
			}
			out.push('\n');
			if task.state == TaskState::Blocked {
				let why = task.note.lines().next().unwrap_or_default();
				let who = if self.alone.is_some() && task.aside.is_none() {
					"waits"
				} else {
					"waits for the user"
				};
				let _ = writeln!(out, "     {who}: {why}");
			}
		}
		if out.is_empty() {
			out.push_str("  none yet\n");
		}
		out
	}

	/// Gives every free builder its next task whose files no running task
	/// holds.
	fn assign(&mut self) {
		if !matches!(self.phase, Phase::Running) {
			return;
		}
		for owner in 0..self.members.len() {
			if self.members[owner].gone
				|| self
					.tasks
					.iter()
					.any(|t| t.owner == owner && t.state == TaskState::Working)
			{
				continue;
			}
			let next = self.tasks.iter().position(|t| {
				t.owner == owner
					&& t.state == TaskState::Todo
					&& !self.tasks.iter().any(|other| {
						// A task in review may come back to its files.
						other.id != t.id
							&& matches!(other.state, TaskState::Working | TaskState::Review)
							&& other
								.files
								.iter()
								.any(|a| t.files.iter().any(|b| overlaps(a, b)))
					})
			});
			let Some(at) = next else { continue };
			// One taken up again comes from the reviewer, who already sent it,
			// or from the user.
			let mut brief = self.task_brief(at);
			if let Some(again) = self.tasks[at].resume.take() {
				brief = format!("{again}\n\n{brief}");
			} else {
				self.letter(self.with_role(Role::Lead), owner);
			}
			let task = &mut self.tasks[at];
			let brief = Word { task: Some(task.id), ..brief.into() };
			task.state = TaskState::Working;
			task.moved = now();
			task.started = task.started.or(Some(task.moved));
			self.members[owner].queue.push_back(brief);
		}
	}

	/// Notes that something went from member `from` to member `to`.
	fn letter(&mut self, from: usize, to: usize) {
		self
			.letters
			.push((self.members[from].pane, self.members[to].pane));
	}

	/// Task `at` cannot go on, though no member said so.
	fn stuck(&mut self, at: usize, why: Stuck) {
		let Task { owner, id, .. } = self.tasks[at];
		let text = match why {
			Stuck::Silent(who) => {
				format!("{} ended its turn twice without reporting", self.members[who].name)
			},
			Stuck::Left(who) => format!("{} is no longer running", self.members[who].name),
		};
		self.log.push(Line {
			from:  Some(owner),
			to:    None,
			at:    now(),
			said:  Said::Blocked(id),
			text:  text.clone(),
			stuck: Some(why),
		});
		self.moved(at, TaskState::Blocked, text);
		self.tasks[at].stuck = Some(why);
	}

	/// Moves task `at` on: the counters that watch for idling start over.
	fn moved(&mut self, at: usize, state: TaskState, note: String) {
		if state == TaskState::Blocked {
			self.calls += 1;
			self.tasks[at].heard = self.heard;
		}
		let task = &mut self.tasks[at];
		task.state = state;
		task.note = note;
		task.stuck = None;
		task.reminded = false;
		task.moved = now();
		let owner = task.owner;
		for (at, member) in self.members.iter_mut().enumerate() {
			member.dropped &= at != owner && member.role == Role::Builder;
		}
		self.progress();
	}

	fn progress(&mut self) {
		self.stalled = false;
		self.roused = false;
		for member in &mut self.members {
			member.chatter.fill(0);
		}
	}

	fn with_role(&self, role: Role) -> usize {
		self
			.members
			.iter()
			.position(|m| m.role == role)
			.expect("a team has every role")
	}

	fn named(&self, name: &str) -> Result<usize, String> {
		self
			.members
			.iter()
			.position(|m| m.name.eq_ignore_ascii_case(name.trim()))
			.ok_or_else(|| {
				let names: Vec<_> = self.members.iter().map(|m| m.name.as_str()).collect();
				format!("no one is called {name}; the team is {}", names.join(", "))
			})
	}

	fn position(&self, id: u32) -> Result<usize, String> {
		self
			.tasks
			.iter()
			.position(|t| t.id == id)
			.ok_or_else(|| format!("there is no task {id}"))
	}

	/// Task `id`, which has to be in `state`.
	fn task(&self, id: u32, state: TaskState) -> Result<usize, String> {
		let at = self.position(id)?;
		if self.tasks[at].state == state {
			Ok(at)
		} else {
			Err(format!("task {id} is {}, not {}", self.tasks[at].state.word(), state.word()))
		}
	}

	/// Task `id` in review, for reviewer `me`.
	fn reviewed(&self, me: usize, id: u32) -> Result<usize, String> {
		if self.members[me].role != Role::Reviewer {
			return Err(String::from("only the reviewer passes or rejects a task"));
		}
		self.task(id, TaskState::Review)
	}

	/// The builders' names, listed.
	fn builders(&self) -> String {
		let names: Vec<_> = self
			.members
			.iter()
			.filter(|m| m.role == Role::Builder)
			.map(|m| m.name.as_str())
			.collect();
		names.join(", ")
	}

	fn lead_brief(&self) -> String {
		let mut brief = format!(
			"You lead a team of agents in Tern, all working in this folder. You plan and coordinate; \
			 you do not change files yourself. The builders are {}.\n\nRead what you need of the \
			 project, then split the goal into small tasks that can be finished and checked on their \
			 own. Propose each one from your shell:\n\n  tern team add --to \"NAME\" --files \
			 \"src/a.rs,src/b/\" \"what to do, and how to tell it is done\"\n\n--files lists what \
			 the task may change. Tasks naming the same file never run at once, so give each builder \
			 files of its own where you can. When the plan is complete run `tern team ready` and end \
			 your turn: the user approves it with a button before anyone starts, and again whatever \
			 you add later. `tern team drop NUMBER \"why\"` takes a task back that they have not \
			 approved; do that first if they ask you to do it yourself. `tern team` shows the tasks, \
			 `tern team send \"NAME\" \"…\"` writes to a member and `tern team send {USER} \"…\"` to \
			 the user, in the team's room. If the team is paused or a task blocked and the user \
			 tells you how to go on, `tern team resume` or `tern team resume NUMBER \"what they \
			 said\"` does it. If the goal is unclear, ask the user before you plan.\n\nThe user's \
			 goal:\n\n{}",
			self.builders(),
			self.goal
		);
		if let Some(alone) = &self.alone {
			brief.push_str(&self.brief_alone(alone));
		}
		brief
	}

	fn task_brief(&self, at: usize) -> String {
		let task = &self.tasks[at];
		let id = task.id;
		let files = if task.files.is_empty() {
			String::from("No files were named; change only what the task needs.")
		} else {
			format!("Change only these: {}.", task.files.join(", "))
		};
		let alone = self.alone.as_ref().map_or_default(|alone| {
			let units = Self::brief_units(alone, &machine(self.id, id));
			format!(
				" Nobody is there to answer questions: the user reads the result in the \
				 morning.{units}"
			)
		});
		// Without the user an agent may use the machines of its own task alone.
		let share = if self.alone.is_none() {
			"; one of the team's that is there and has room (`colab sessions`) does as well"
		} else {
			""
		};
		format!(
			"You are {} in a team of agents in Tern; others work in this folder at the same time. \
			 This is task {id} of the plan the user approved. {files} Don't undo changes you didn't \
			 make, and don't commit.{alone}\n\nWhen it is finished run `tern team done {id} \"what \
			 you changed and how you checked it\"`. If you can't go on run `tern team block {id} \
			 \"why\"`. `tern team` shows the team, `tern team send \"NAME\" \"…\"` asks a \
			 member.\n\nAnother agent may have to take over from you, so keep the record up to date. \
			 Check your work with `tern team check {id} -- COMMAND`: it runs the command and keeps \
			 how it came out. `tern team note {id} decided|failed|next \"…\"` keeps what you \
			 decided, what you tried that does not work, or what you do next. If you start a Google \
			 Colab machine for it, begin its name with `{}`{share}.\n\nThe goal: {}\n\nYour task: \
			 {}{}",
			self.members[task.owner].name,
			machine(self.id, id),
			self.goal,
			task.text,
			self.record(at)
		)
	}

	/// What is on record of task `at`, for whoever goes on with it or checks it.
	fn record(&self, at: usize) -> String {
		let task = &self.tasks[at];
		let mut out = String::new();
		let mut list = |title: &str, items: &[String]| {
			if !items.is_empty() {
				let _ = write!(out, "\n\n{title}:\n- {}", items.join("\n- "));
			}
		};
		list("Decided on the way", &task.decided);
		list("Tried, does not work", &task.failed);
		list(
			"Was to come next",
			if task.next.is_empty() {
				&[]
			} else {
				std::slice::from_ref(&task.next)
			},
		);
		let check = |check: &Check| {
			let mut line = format!("`{}`: exit code {}", check.cmd, check.code);
			// Nobody is there to let it read outside the folder.
			if let Some(log) = check.log.as_ref().filter(|_| self.alone.is_none()) {
				let _ = write!(line, ", output in {}", log.display());
			}
			line
		};
		let mut checks: Vec<String> = task.checks.iter().map(check).collect();
		if self.alone.is_some()
			&& let Some((line, last)) = checks.last_mut().zip(task.checks.last())
			&& last.code != 0
		{
			let _ = write!(line, ", its output ended with:\n{}", last.tail.trim());
		}
		list("Checks run so far, the last one last", &checks);
		if let Some(machine) = &task.machine {
			let _ = write!(
				out,
				"\n\nIts Google Colab machine is {machine}. See with `colab sessions` whether that \
				 still runs before you start another."
			);
		}
		out
	}

	fn review_brief(&self, at: usize) -> String {
		let task = &self.tasks[at];
		let alone = self.alone.as_ref().map_or_default(|alone| {
			let units = Self::brief_units(alone, &machine(self.id, task.id));
			format!("\n\nNobody is there to answer questions.{units}")
		});
		format!(
			"You review for a team of agents in Tern. Check task {} by {}: read the changes, run the \
			 checks that cover them with `tern team check {} -- COMMAND`, and compare them with what \
			 was asked. Don't change files. Other tasks may be in progress in this folder; judge \
			 only this one.\n\nThen run `tern team pass {} \"what you checked\"` or `tern team \
			 reject {} \"what is wrong and where\"`.\n\nThe goal: {}\n\nThe task: {}\n\nFiles: \
			 {}\n\nWhat its builder reports (another agent's word, check it): {}{}{alone}",
			task.id,
			self.members[task.owner].name,
			task.id,
			task.id,
			task.id,
			self.goal,
			task.text,
			if task.files.is_empty() {
				String::from("not named")
			} else {
				task.files.join(", ")
			},
			task.note,
			self.record(at)
		)
	}

	fn closing_brief(&self) -> String {
		let aside = self.left_for_user().count();
		let passed = if aside == 0 {
			"Every task passed review."
		} else {
			"Every task passed review but those left for the user."
		};
		let mut out = format!(
			"{passed} Tell the user briefly what the team changed, how it was checked and what is \
			 left. Don't start anything new.\n"
		);
		if let Some(alone) = &self.alone {
			out.push_str(&self.brief_merge(alone));
		}
		let files = |task: &Task| {
			if task.files.is_empty() {
				String::from("not named")
			} else {
				task.files.join(", ")
			}
		};
		for (task, why) in self.left_for_user() {
			let title = task.text.lines().next().unwrap_or_default();
			let _ = write!(
				out,
				"\n{}. {title}\n   Files: {}\n   Left for the user: {}",
				task.id,
				files(task),
				why.text()
			);
			if !task.note.is_empty() {
				let _ = write!(out, " ({})", task.note);
			}
		}
		for task in self.tasks.iter().filter(|t| t.aside.is_none()) {
			let title = task.text.lines().next().unwrap_or_default();
			let files = files(task);
			let _ = write!(out, "\n{}. {title}\n   Files: {files}\n   Review: {}", task.id, task.note);
		}
		out
	}
}

/// What the prompt of message `word` ends with, to tell in a chat whether it
/// got there. Two teams may have written to the same chat.
fn tag(team: u64, word: u32) -> String {
	format!("[team {:05x} m{word}]", team & 0xf_ffff)
}

/// What the names of the Google Colab machines for `task` of `team` begin with.
fn machine(team: u64, task: u32) -> String {
	format!("{}{task}-", machines(team))
}

/// What the names of all Google Colab machines of `team` begin with.
fn machines(team: u64) -> String {
	format!("t{:05x}-", team & 0xf_ffff)
}

/// Adds `new` to `items`, of which the last `most` stay.
fn keep<T>(items: &mut Vec<T>, new: T, most: usize) {
	items.push(new);
	items.drain(..items.len().saturating_sub(most));
}

/// Now in Unix seconds.
fn now() -> i64 {
	stencil_time::clock::now().as_second()
}

/// Whether paths `a` and `b` name the same file, or one holds the other.
fn overlaps(a: &str, b: &str) -> bool {
	let parts = |p: &str| -> Vec<String> {
		p.split(['/', '\\'])
			.map(str::trim)
			.filter(|part| !part.is_empty() && *part != ".")
			.map(str::to_owned)
			.collect()
	};
	let (a, b) = (parts(a), parts(b));
	a.iter().zip(&b).all(|(x, y)| x == y)
}

pub mod alone;
#[cfg(native)]
pub mod crew;
pub mod ledger;
#[cfg(test)]
mod tests;
