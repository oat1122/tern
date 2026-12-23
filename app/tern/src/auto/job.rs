//! Work a team does on its own: at set times or when the user starts it.
//!
//! A job says beforehand what the user would approve otherwise: its folder,
//! which files in it may change and what it may spend. The approval holds for
//! that alone.
//!
//! A round whose time went by while the computer slept or Tern was closed is
//! not made up for: the job notes that it was missed and goes on at its next
//! time. Neither does a round start while the last one is still at work.

use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp, Zoned};
use serde::{Deserialize, Serialize};
use tern_carly::schedule::When;

/// How late a round may still start: a busy window is not a missed time.
const LATE: SignedDuration = SignedDuration::from_mins(5);
/// How many rounds a job remembers.
const KEPT: usize = 30;
/// The Colab compute units a round may spend unless the job says otherwise.
pub const UNITS: f32 = 10.0;

/// A job.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Job {
	/// Its number.
	pub id:     u32,
	/// What the user asked for.
	pub goal:   String,
	/// The project it works in.
	pub dir:    PathBuf,
	/// What it may change there, as paths in [`Self::dir`]; empty: all of it.
	pub files:  Vec<String>,
	/// When it starts; `None`: only when the user says so.
	pub when:   Option<When>,
	/// The Colab compute units a round may spend.
	pub units:  f32,
	/// It starts no rounds for now.
	#[serde(default)]
	pub paused: bool,
	/// Up to when its times were seen to: its making, or its last round.
	seen:       Timestamp,
	/// Its rounds, the newest first.
	#[serde(default)]
	pub rounds: Vec<Round>,
}

/// One time a job started, or should have.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Round {
	/// When.
	pub at:   Timestamp,
	/// What became of it.
	pub came: Came,
}

/// What became of a round.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Came {
	/// It is at work.
	Started,
	/// Every task was done.
	Done,
	/// Some tasks were put aside.
	Partly,
	/// Tern was closed or the computer slept.
	Missed,
	/// The round before was still at work.
	Busy,
}

impl Job {
	/// A job made at `now`.
	pub const fn new(
		id: u32,
		goal: String,
		dir: PathBuf,
		when: Option<When>,
		now: Timestamp,
	) -> Self {
		Self {
			id,
			goal,
			dir,
			files: Vec::new(),
			when,
			units: UNITS,
			paused: false,
			seen: now,
			rounds: Vec::new(),
		}
	}

	/// Its next time after what was seen to.
	pub fn next(&self, now: &Zoned) -> Option<Timestamp> {
		if self.paused {
			return None;
		}
		match self.when.as_ref()? {
			// Those two go by whether they ever ran.
			When::Once(at) => (*at > self.seen).then_some(*at),
			When::Every { from, .. } if *from > self.seen => Some(*from),
			when => when.next(Some(self.seen), now),
		}
	}

	/// Whether a round starts at `now`: it does so once for each of its times.
	/// Times gone by are noted as missed, one note for all of them.
	pub fn due(&mut self, now: &Zoned) -> bool {
		let Some(at) = self.next(now).filter(|&at| at <= now.timestamp()) else {
			return false;
		};
		self.seen = now.timestamp();
		if now.timestamp().duration_since(at) > LATE {
			self.note(at, Came::Missed);
			return false;
		}
		if self.at_work() {
			self.note(at, Came::Busy);
			return false;
		}
		self.note(now.timestamp(), Came::Started);
		true
	}

	/// The user starts a round now. False while one is at work.
	pub fn start(&mut self, now: Timestamp) -> bool {
		if self.at_work() {
			return false;
		}
		self.note(now, Came::Started);
		true
	}

	/// Whether a round is at work.
	pub fn at_work(&self) -> bool {
		self.rounds.iter().any(|r| r.came == Came::Started)
	}

	/// The round at work ended.
	pub fn ended(&mut self, came: Came) {
		if let Some(round) = self.rounds.iter_mut().find(|r| r.came == Came::Started) {
			round.came = came;
		}
	}

	/// Whether it may change `path`, given in its folder or whole.
	pub fn may_change(&self, path: &Path) -> bool {
		let Ok(path) = path.strip_prefix(&self.dir).or_else(|_| {
			if path.is_relative() {
				Ok(path)
			} else {
				Err(())
			}
		}) else {
			return false;
		};
		let inside = path
			.components()
			.all(|part| matches!(part, std::path::Component::Normal(_)));
		inside
			&& (self.files.is_empty() || self.files.iter().any(|allowed| path.starts_with(allowed)))
	}

	fn note(&mut self, at: Timestamp, came: Came) {
		self.rounds.insert(0, Round { at, came });
		self.rounds.truncate(KEPT);
	}
}

#[cfg(test)]
mod tests {
	use tern_carly::schedule::Days;

	use super::*;

	/// Day `day` of a month at `hour`:`minute`, where the clocks never change.
	fn at(day: i8, hour: i8, minute: i8) -> Zoned {
		jiff::civil::date(2027, 1, day)
			.at(hour, minute, 0, 0)
			.in_tz("Asia/Bangkok")
			.expect("a time")
	}

	/// A job every night at two, made on the first at noon.
	fn nightly() -> Job {
		let two = jiff::civil::time(2, 0, 0, 0);
		let when = When::Daily { at: two, days: Days::ALL };
		Job::new(1, "tidy up".into(), "/work/site".into(), Some(when), at(1, 12, 0).timestamp())
	}

	fn came(job: &Job) -> Vec<Came> {
		job.rounds.iter().map(|r| r.came).collect()
	}

	#[test]
	fn a_round_starts_once_at_its_time() {
		let mut job = nightly();
		assert!(!job.due(&at(1, 23, 0)));
		assert!(job.due(&at(2, 2, 0)));
		assert!(!job.due(&at(2, 2, 1)));
		job.ended(Came::Done);
		assert!(job.due(&at(3, 2, 1)));
		assert_eq!(came(&job), [Came::Started, Came::Done]);
	}

	#[test]
	fn a_time_that_went_by_is_noted_and_the_next_one_waited_for() {
		let mut job = nightly();
		// The computer slept for three nights.
		assert!(!job.due(&at(4, 9, 0)));
		assert_eq!(came(&job), [Came::Missed]);
		assert_eq!(job.next(&at(4, 9, 0)), Some(at(5, 2, 0).timestamp()));
		assert!(job.due(&at(5, 2, 0)));
	}

	#[test]
	fn a_round_does_not_start_over_one_at_work() {
		let mut job = nightly();
		assert!(job.start(at(1, 23, 0).timestamp()), "by hand");
		assert!(!job.start(at(1, 23, 5).timestamp()));
		assert!(!job.due(&at(2, 2, 0)));
		assert_eq!(came(&job), [Came::Busy, Came::Started]);
		job.ended(Came::Partly);
		assert_eq!(came(&job), [Came::Busy, Came::Partly]);
	}

	#[test]
	fn a_job_for_one_time_runs_once_and_a_paused_one_never() {
		let mut job = nightly();
		job.when = Some(When::Once(at(2, 3, 0).timestamp()));
		assert!(job.due(&at(2, 3, 0)));
		assert_eq!(job.next(&at(2, 3, 1)), None);
		let mut job = nightly();
		job.paused = true;
		assert!(!job.due(&at(2, 2, 0)));
	}

	#[test]
	fn it_changes_only_what_was_approved() {
		let mut job = nightly();
		assert!(job.may_change(Path::new("/work/site/src/a.ts")));
		assert!(!job.may_change(Path::new("/work/other/a.ts")));
		assert!(!job.may_change(Path::new("../other/a.ts")));
		job.files = vec!["src/ui".into()];
		assert!(job.may_change(Path::new("src/ui/a.ts")));
		assert!(!job.may_change(Path::new("src/uikit/a.ts")));
	}
}
