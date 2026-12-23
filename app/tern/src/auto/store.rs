//! Where the jobs are kept: `jobs.json` in Tern's state directory.
//!
//! Every window shows and changes the same ones. A change is made to what the
//! file holds at that moment, under a lock ([`Jobs::change`]): of the windows
//! that see a job's time come, one alone starts the round.
//!
//! What a later version adds to a [`Job`] has to be optional or have a
//! `#[serde(default)]`: the files of this one lack it.

use std::{
	fs::{self, File, TryLockError},
	io,
	path::{Path, PathBuf},
	time::{Duration, SystemTime},
};

use serde::{Deserialize, Serialize};

use super::job::Job;

/// The format written here. A file of a later one is left alone.
const VERSION: u32 = 1;
/// How often a lock another window holds is tried, and how long in between: a
/// change takes no longer than writing the file.
const TRIES: u32 = 20;
const PAUSE: Duration = Duration::from_millis(5);

/// `jobs.json`.
#[derive(Serialize, Deserialize)]
struct Book<J> {
	v:    u32,
	jobs: J,
}

/// What can be read of a `jobs.json` of any version.
#[derive(Deserialize)]
struct Head {
	v: u32,
}

/// Why the jobs stay as they were.
#[derive(Debug, thiserror::Error)]
pub enum Unkept {
	/// Another window is at it.
	#[error("another window is changing the jobs")]
	Busy,
	/// The file is of a later version.
	#[error("a later Tern wrote the jobs")]
	Later,
	/// The file cannot be read or written.
	#[error(transparent)]
	Io(#[from] io::Error),
	/// It cannot be put in words.
	#[error(transparent)]
	Json(#[from] serde_json::Error),
}

/// The jobs, as this window last read or wrote them.
#[derive(Default)]
pub struct Jobs {
	/// `None`: they go with the window.
	file: Option<PathBuf>,
	jobs: Vec<Job>,
	/// What the file was like then: when it was written, and how long.
	seen: Option<(SystemTime, u64)>,
}

impl Jobs {
	/// The jobs kept in the folder `state`.
	pub fn new(state: Option<&Path>) -> Self {
		Self { file: state.map(|dir| dir.join("jobs.json")), ..Self::default() }
	}

	/// The jobs, in the order they were made.
	pub fn list(&self) -> &[Job] {
		&self.jobs
	}

	/// Reads them again if another window changed them. Whether it did.
	pub fn look(&mut self) -> bool {
		let Some(file) = &self.file else {
			return false;
		};
		let now = stamp(file);
		if now == self.seen {
			return false;
		}
		self.seen = now;
		match read(file) {
			Ok(jobs) => {
				let changed = jobs != self.jobs;
				self.jobs = jobs;
				changed
			},
			Err(error) => {
				tracing::warn!(%error, "cannot read the jobs");
				false
			},
		}
	}

	/// Has `change` change the jobs, with every other window kept out; what it
	/// answers.
	///
	/// # Errors
	/// When what it changed cannot be written: the jobs stay as they were.
	pub fn change<T>(&mut self, change: impl FnOnce(&mut Vec<Job>) -> T) -> Result<T, Unkept> {
		let Some(file) = &self.file else {
			return Ok(change(&mut self.jobs));
		};
		let _lock = hold(file)?;
		let mut jobs = read(file)?;
		let before = jobs.clone();
		let answer = change(&mut jobs);
		if jobs != before {
			let text = serde_json::to_vec_pretty(&Book { v: VERSION, jobs: &jobs })?;
			crate::daemon::replace_file(file, &text)?;
		}
		self.seen = stamp(file);
		self.jobs = jobs;
		Ok(answer)
	}
}

/// What `file` is like, without reading it.
fn stamp(file: &Path) -> Option<(SystemTime, u64)> {
	let meta = fs::metadata(file).ok()?;
	Some((meta.modified().ok()?, meta.len()))
}

/// The jobs in `file`; none where there is no such file, or one that does not
/// read, which is set aside.
fn read(file: &Path) -> Result<Vec<Job>, Unkept> {
	let text = match fs::read(file) {
		Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
		text => text?,
	};
	if serde_json::from_slice::<Head>(&text).is_ok_and(|head| head.v > VERSION) {
		return Err(Unkept::Later);
	}
	match serde_json::from_slice::<Book<Vec<Job>>>(&text) {
		Ok(book) => Ok(book.jobs),
		Err(error) => {
			tracing::error!(%error, "the jobs do not read; set aside");
			fs::rename(file, file.with_extension("json.bad"))?;
			Ok(Vec::new())
		},
	}
}

/// Keeps every other window from changing `jobs` while it is held.
fn hold(jobs: &Path) -> Result<File, Unkept> {
	if let Some(dir) = jobs.parent() {
		stencil_os::fs::private_dirs().recursive(true).create(dir)?;
	}
	let lock = stencil_os::fs::private_files()
		.write(true)
		.create(true)
		.truncate(false)
		.open(jobs.with_extension("lock"))?;
	for _ in 0..TRIES {
		match lock.try_lock() {
			Ok(()) => return Ok(lock),
			Err(TryLockError::WouldBlock) => std::thread::sleep(PAUSE),
			Err(TryLockError::Error(error)) => return Err(error.into()),
		}
	}
	Err(Unkept::Busy)
}

#[cfg(test)]
mod tests {
	use jiff::{Timestamp, Zoned, tz::TimeZone};
	use tern_carly::schedule::{Days, When};

	use super::*;
	use crate::{
		auto::job::Came,
		team::{Role, crew::Seat},
	};

	fn job(id: u32) -> Job {
		let two = jiff::civil::time(2, 0, 0, 0);
		let when = When::Daily { at: two, days: Days::ALL };
		let lead =
			Seat { name: "Lead".into(), role: Role::Lead, command: "tern acp claude".into() };
		Job::new(id, "tidy up".into(), "/work".into(), vec![lead], Some(when), Timestamp::UNIX_EPOCH)
	}

	/// The first night after the job was made.
	fn night() -> Zoned {
		jiff::civil::date(1970, 1, 1)
			.at(2, 0, 0, 0)
			.to_zoned(TimeZone::UTC)
			.expect("a time")
	}

	#[test]
	fn of_two_windows_that_see_the_time_come_one_starts_the_round() {
		let dir = tempfile::tempdir().expect("a directory");
		let (mut one, mut two) = (Jobs::new(Some(dir.path())), Jobs::new(Some(dir.path())));
		one.change(|jobs| jobs.push(job(1))).expect("kept");
		assert!(two.look());
		assert_eq!(two.list(), one.list());
		assert!(!two.look(), "nothing is new");

		let due = |jobs: &mut Vec<Job>| jobs[0].due(&night());
		assert!(one.change(due).expect("kept"));
		assert!(!two.change(due).expect("kept"));
		assert_eq!(two.list()[0].at_work().map(|round| round.came), Some(Came::Started));
	}

	#[test]
	fn a_file_that_does_not_read_is_set_aside_and_a_later_ones_left_alone() {
		let dir = tempfile::tempdir().expect("a directory");
		let file = dir.path().join("jobs.json");
		let later = r#"{"v":99,"jobs":{"other":true}}"#;
		fs::write(&file, later).expect("written");
		let mut jobs = Jobs::new(Some(dir.path()));
		assert!(matches!(jobs.change(|jobs| jobs.push(job(1))), Err(Unkept::Later)));
		assert_eq!(fs::read_to_string(&file).expect("still there"), later);

		fs::write(&file, "{").expect("written");
		jobs.change(|jobs| jobs.push(job(1))).expect("kept");
		assert_eq!(jobs.list().len(), 1);
		assert!(dir.path().join("jobs.json.bad").exists());
	}
}
