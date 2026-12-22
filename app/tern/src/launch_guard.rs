//! Detects crash loops so a desktop window can start in recovery mode.
//!
//! A desktop window process owns the launch record until it exits. The lock
//! is released by the OS even when the process crashes or the machine reboots.

use std::{
	fs::{self, File, OpenOptions, TryLockError},
	io::{self, Write as _},
	path::{Path, PathBuf},
	sync::{
		OnceLock,
		atomic::{AtomicBool, Ordering},
	},
	time::{Duration, SystemTime},
};

use serde::{Deserialize, Serialize};

const FILE: &str = "window-launch.json";
const SCHEMA: u8 = 1;
const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const RECOVER_AFTER: u8 = 2;

pub(crate) const HEALTHY_MS: f64 = 30_000.0;

static ACTIVE: OnceLock<Launch> = OnceLock::new();

/// Begins tracking a real window process, after ordinary launch handoff.
pub fn start() {
	let Some(dir) = crate::daemon::state_dir() else {
		return;
	};
	match Launch::start(&dir, crate::commit().unwrap_or(crate::VERSION), SystemTime::now()) {
		Ok(Some(launch)) => {
			if launch.recovering() {
				tracing::warn!(early_deaths = launch.early_deaths, "starting in recovery mode");
			}
			if ACTIVE.set(launch).is_ok() {
				stencil_platform::before_exit(healthy);
			}
		},
		Ok(None) => {},
		Err(error) => tracing::warn!(%error, "cannot record window launch"),
	}
}

/// This process should open without the previous windows and sessions.
pub(crate) fn recovering() -> bool {
	ACTIVE.get().is_some_and(Launch::recovering)
}

/// The hardware adapter the last early-failed launch opened, if known.
pub(crate) fn previous_gpu() -> Option<&'static str> {
	ACTIVE.get()?.previous_gpu.as_deref()
}

/// Whether this process owns an outstanding launch record awaiting health.
pub(crate) fn pending() -> bool {
	ACTIVE
		.get()
		.is_some_and(|launch| !launch.healthy.load(Ordering::Relaxed))
}

/// Remembers the adapter that drew during startup, without accusing it of a
/// hang: a later recovery can try a different one for that launch only.
pub(crate) fn opened(info: &stencil_ui::gfx::GpuInfo) {
	if let Some(launch) = ACTIVE.get()
		&& !launch.healthy.load(Ordering::Relaxed)
		&& !info.cpu
		&& launch.gpu.set(info.name.clone()).is_ok()
	{
		launch.save(false);
	}
}

/// The first window stayed interactive or the process is intentionally
/// quitting.
pub(crate) fn healthy() {
	if let Some(launch) = ACTIVE.get() {
		launch.finish();
	}
}

#[derive(Deserialize, Serialize)]
struct Record<S> {
	schema:       u8,
	build:        S,
	started:      SystemTime,
	early_deaths: u8,
	healthy:      bool,
	gpu:          Option<S>,
}

impl Record<String> {
	fn live(&self, build: &str, now: SystemTime) -> bool {
		self.schema == SCHEMA
			&& self.build == build
			&& self.early_deaths <= RECOVER_AFTER
			&& now
				.duration_since(self.started)
				.is_ok_and(|age| age <= MAX_AGE)
	}
}

struct Launch {
	_lock:        File,
	path:         PathBuf,
	build:        String,
	started:      SystemTime,
	early_deaths: u8,
	previous_gpu: Option<String>,
	gpu:          OnceLock<String>,
	healthy:      AtomicBool,
}

impl Launch {
	fn start(dir: &Path, build: &str, now: SystemTime) -> io::Result<Option<Self>> {
		fs::create_dir_all(dir)?;
		// Lock a separate, stable file: replacing the record must not drop the
		// lock.
		let lock = OpenOptions::new()
			.read(true)
			.write(true)
			.create(true)
			.truncate(false)
			.open(dir.join("window-launch.lock"))?;
		match lock.try_lock() {
			Ok(()) => {},
			Err(TryLockError::WouldBlock) => return Ok(None),
			Err(TryLockError::Error(error)) => return Err(error),
		}
		let path = dir.join(FILE);
		let failed = match fs::read(&path) {
			Ok(json) => serde_json::from_slice::<Record<String>>(&json)
				.ok()
				.filter(|record| !record.healthy && record.live(build, now)),
			Err(error) if error.kind() == io::ErrorKind::NotFound => None,
			Err(error) => return Err(error),
		};
		let early_deaths = failed
			.as_ref()
			.map_or(0, |record| (record.early_deaths + 1).min(RECOVER_AFTER));
		let launch = Self {
			_lock: lock,
			path,
			build: build.to_owned(),
			started: now,
			early_deaths,
			previous_gpu: failed.and_then(|record| record.gpu),
			gpu: OnceLock::new(),
			healthy: AtomicBool::new(false),
		};
		launch.write(false)?;
		Ok(Some(launch))
	}

	const fn recovering(&self) -> bool {
		self.early_deaths == RECOVER_AFTER
	}

	fn finish(&self) {
		if !self.healthy.load(Ordering::Relaxed) && self.save(true) {
			self.healthy.store(true, Ordering::Relaxed);
		}
	}

	fn save(&self, healthy: bool) -> bool {
		match self.write(healthy) {
			Ok(()) => true,
			Err(error) => {
				tracing::warn!(%error, healthy, "cannot update window launch record");
				false
			},
		}
	}

	fn write(&self, healthy: bool) -> io::Result<()> {
		let dir = self.path.parent().unwrap_or_else(|| Path::new("."));
		let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
		let record = Record {
			schema: SCHEMA,
			build: self.build.as_str(),
			started: self.started,
			early_deaths: if healthy { 0 } else { self.early_deaths },
			healthy,
			gpu: self.gpu.get().map(String::as_str),
		};
		serde_json::to_writer(&mut tmp, &record)?;
		tmp.flush()?;
		sync(tmp.as_file())?;
		tmp.persist(&self.path)?;
		#[cfg(unix)]
		sync(&File::open(dir)?)?;
		Ok(())
	}
}

/// Has `file` survive this process and the system going down.
///
/// macOS's `sync_all` (`F_FULLFSYNC`) also empties the drive's own cache,
/// which holds the launch up for tens of ms, hundreds on a busy disk. A
/// barrier hands the drive the data in order: only a power cut within
/// moments loses it, which is no crash loop.
fn sync(file: &File) -> io::Result<()> {
	#[cfg(target_os = "macos")]
	{
		use std::os::fd::AsRawFd as _;
		// SAFETY: `F_BARRIERFSYNC` takes no argument, and `file` keeps its
		// descriptor open for the call.
		if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_BARRIERFSYNC) } != -1 {
			return Ok(());
		}
		// A file system without barriers (a network home) syncs in full.
	}
	file.sync_all()
}

#[cfg(test)]
mod tests {
	use super::*;

	const BUILD: &str = "test-build";
	const NOW: SystemTime = SystemTime::UNIX_EPOCH;

	fn start(dir: &Path) -> Launch {
		Launch::start(dir, BUILD, NOW).unwrap().unwrap()
	}

	#[test]
	fn two_consecutive_early_deaths_trigger_recovery_until_it_is_healthy() {
		let dir = tempfile::tempdir().unwrap();
		assert!(!start(dir.path()).recovering());
		assert!(!start(dir.path()).recovering());
		assert!(start(dir.path()).recovering());
		let recovery = start(dir.path());
		assert!(recovery.recovering());
		recovery.finish();
		drop(recovery);
		assert!(!start(dir.path()).recovering());
	}

	#[test]
	fn a_death_after_interactive_health_does_not_count() {
		let dir = tempfile::tempdir().unwrap();
		drop(start(dir.path()));
		let interactive = start(dir.path());
		interactive.finish();
		drop(interactive);
		assert!(!start(dir.path()).recovering());
		assert!(!start(dir.path()).recovering());
	}

	#[test]
	fn clean_quit_and_update_restart_end_the_streak_even_before_interactive() {
		let dir = tempfile::tempdir().unwrap();
		drop(start(dir.path()));
		let quitting = start(dir.path());
		quitting.finish();
		drop(quitting);
		assert_eq!(start(dir.path()).early_deaths, 0);
		let restarting = start(dir.path());
		assert_eq!(restarting.early_deaths, 1);
		restarting.finish();
		drop(restarting);
		assert_eq!(start(dir.path()).early_deaths, 0);
	}

	#[test]
	fn concurrent_second_launches_cannot_count_or_clear_a_launch() {
		let dir = tempfile::tempdir().unwrap();
		let first = start(dir.path());
		assert!(Launch::start(dir.path(), BUILD, NOW).unwrap().is_none());
		assert!(Launch::start(dir.path(), BUILD, NOW).unwrap().is_none());
		drop(first);
		assert!(!start(dir.path()).recovering());
		assert!(start(dir.path()).recovering());
	}

	#[test]
	fn corrupt_stale_and_other_build_records_are_ignored() {
		let dir = tempfile::tempdir().unwrap();
		fs::write(dir.path().join(FILE), b"{\"early_deaths\":2,").unwrap();
		assert_eq!(start(dir.path()).early_deaths, 0);
		let old_schema = Record {
			schema:       0,
			build:        BUILD,
			started:      NOW,
			early_deaths: RECOVER_AFTER,
			healthy:      false,
			gpu:          None,
		};
		fs::write(dir.path().join(FILE), serde_json::to_vec(&old_schema).unwrap()).unwrap();
		assert_eq!(start(dir.path()).early_deaths, 0);
		let later = NOW + MAX_AGE + Duration::from_secs(1);
		let stale = Launch::start(dir.path(), BUILD, later).unwrap().unwrap();
		assert_eq!(stale.early_deaths, 0);
		drop(stale);
		let replacement = Launch::start(dir.path(), "new-build", later)
			.unwrap()
			.unwrap();
		assert_eq!(replacement.early_deaths, 0);
	}
}
