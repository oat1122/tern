//! When a Colab machine that nobody uses is shut down.
//!
//! A machine is used while a job on it has not ended, its kernel runs code or
//! its processors do something, whoever started that: agents forget to note
//! their jobs, so the notes alone don't say. After the time the user allows
//! ([`Idle::minutes`]) without any of it, Tern warns, waits [`WARNS`] and
//! shuts it down. One it cannot read is left alone.

use std::{collections::BTreeMap, path::PathBuf};

use serde::{Deserialize, Serialize};

/// How long before a shutdown the user hears of it, in seconds.
pub const WARNS: i64 = 300;
/// Processors in use, in hundredths, from which a machine works: an idle one's
/// notebook server and Tern's looks take a few.
const BUSY: u64 = 20;
/// After so many seconds without a look (the computer slept) nobody knows what
/// went on: the time begins anew.
const BLIND: i64 = 240;
/// Looks closer together than this say nothing about use.
const SHORT: i64 = 4;

/// What a machine's processors did since it started, from `/proc/stat`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cpu {
	pub cores: u64,
	/// In ticks, over all processors.
	busy:      u64,
	all:       u64,
}

impl Cpu {
	pub fn read(stat: &str) -> Option<Self> {
		let mut lines = stat.lines();
		let ticks: Vec<u64> = lines
			.next()?
			.strip_prefix("cpu ")?
			.split_whitespace()
			.map_while(|n| n.parse().ok())
			.take(8)
			.collect();
		let [user, nice, system, idle, wait, irq, soft, stolen] = ticks[..] else {
			return None;
		};
		let busy = user + nice + system + irq + soft;
		let cores = lines.take_while(|line| line.starts_with("cpu")).count() as u64;
		(cores > 0).then_some(Self { cores, busy, all: busy + idle + wait + stolen })
	}

	/// The processors in use on average since `before`, in hundredths of one.
	fn used_since(self, before: Self) -> Option<u64> {
		let all = self.all.checked_sub(before.all).filter(|&all| all > 0)?;
		Some(self.busy.checked_sub(before.busy)? * self.cores * 100 / all)
	}
}

/// The gigabytes of memory a machine has in use, and has, from
/// `/proc/meminfo`.
pub fn memory(meminfo: &str) -> Option<(u64, u64)> {
	let field = |key: &str| -> Option<u64> {
		let rest = meminfo.lines().find_map(|line| line.strip_prefix(key))?;
		rest.split_whitespace().next()?.parse().ok()
	};
	let (all, free) = (field("MemTotal:")?, field("MemAvailable:")?);
	let gb = |kb: u64| (kb + (1 << 19)) >> 20;
	Some((gb(all.saturating_sub(free)), gb(all)))
}

/// How long a machine has not been used.
#[derive(Clone, Copy, Debug)]
pub struct Rest {
	/// The last look, and what the processors had done by then.
	at:         i64,
	cpu:        Cpu,
	/// Processors in use, in hundredths, between the last two looks.
	pub used:   u64,
	/// Nobody has used it since then.
	pub since:  i64,
	/// When the user was warned.
	pub warned: Option<i64>,
	/// How often its logs could not be fetched.
	pub failed: u8,
}

impl Rest {
	pub const fn new(cpu: Cpu, now: i64) -> Self {
		Self { at: now, cpu, used: 0, since: now, warned: None, failed: 0 }
	}

	/// Takes a look at `now`; `works` when something on it says so itself.
	pub fn look(&mut self, cpu: Cpu, works: bool, now: i64) {
		let gap = now - self.at;
		if gap >= SHORT {
			let used = cpu.used_since(self.cpu);
			// It started again, or this computer slept.
			if used.is_none() || gap > BLIND {
				self.again(now);
			}
			self.used = used.unwrap_or(0);
			(self.at, self.cpu) = (now, cpu);
		}
		if works || self.busy() {
			self.again(now);
		}
	}

	/// It was looked at lately: one that doesn't answer is left alone.
	pub const fn fresh(&self, now: i64) -> bool {
		now - self.at < BLIND
	}

	/// Its processors work.
	pub const fn busy(&self) -> bool {
		self.used >= BUSY
	}

	/// Somebody uses it: the time begins anew.
	pub const fn again(&mut self, now: i64) {
		self.since = now;
		self.warned = None;
		self.failed = 0;
	}

	/// When it is shut down if nobody uses it for `minutes`, seen from `now`:
	/// never before the user had [`WARNS`] to object.
	pub fn ends(&self, minutes: u32, now: i64) -> i64 {
		let due = self.since + i64::from(minutes) * 60;
		due.max(self.warned.unwrap_or(now) + WARNS)
	}

	/// What is due at `now` if it may rest for `minutes`.
	pub fn due(&self, minutes: u32, now: i64) -> Due {
		match self.warned {
			None if now >= self.since + i64::from(minutes) * 60 - WARNS => Due::Warning,
			Some(_) if now >= self.ends(minutes, now) => Due::End,
			_ => Due::Nothing,
		}
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
	Nothing,
	Warning,
	End,
}

/// How long the machines may rest that the user set apart from the others, by
/// name, in minutes; 0: as long as they like. Kept in a file, or a machine that
/// is to stay would be shut down once Tern was started again.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Own {
	machines: BTreeMap<String, u32>,
}

impl Own {
	fn file() -> Option<PathBuf> {
		crate::daemon::state_dir().map(|dir| dir.join("colab.json"))
	}

	pub fn load() -> Self {
		Self::file()
			.and_then(|file| std::fs::read(file).ok())
			.and_then(|text| serde_json::from_slice(&text).ok())
			.unwrap_or_default()
	}

	fn save(&self) {
		let Some(file) = Self::file() else {
			return;
		};
		let write = || -> std::io::Result<()> {
			if let Some(dir) = file.parent() {
				std::fs::create_dir_all(dir)?;
			}
			let new = file.with_extension("json.new");
			std::fs::write(&new, serde_json::to_vec(self)?)?;
			std::fs::rename(new, &file)
		};
		if let Err(error) = write() {
			tracing::warn!(%error, "cannot keep how long Colab machines may rest");
		}
	}

	/// What the user set for machine `name`, if anything.
	pub fn of(&self, name: &str) -> Option<u32> {
		self.machines.get(name).copied()
	}

	pub fn set(&mut self, name: &str, minutes: Option<u32>) {
		let was = match minutes {
			Some(minutes) => self.machines.insert(name.to_owned(), minutes),
			None => self.machines.remove(name),
		};
		if was != minutes {
			self.save();
		}
	}

	/// Forgets the machines that `run` says are gone: their names may be given
	/// again.
	pub fn prune(&mut self, run: impl Fn(&str) -> bool) {
		let before = self.machines.len();
		self.machines.retain(|name, _| run(name));
		if self.machines.len() != before {
			self.save();
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn cpu(busy: u64, idle: u64) -> Cpu {
		let stat = format!("cpu  {busy} 0 0 {idle} 0 0 0 0 0 0\ncpu0 1 2\ncpu1 1 2\nintr 5\n");
		Cpu::read(&stat).expect("a stat")
	}

	#[test]
	fn use_is_told_in_processors() {
		let before = cpu(100, 900);
		assert_eq!(before.cores, 2);
		// Half of what two processors can do is one.
		assert_eq!(cpu(150, 950).used_since(before), Some(100));
		assert_eq!(cpu(10, 20).used_since(before), None, "it started again");
		assert_eq!(Cpu::read("nothing of the kind"), None);
		let meminfo = "MemTotal:       53467180 kB\nMemFree: 1 kB\nMemAvailable:   49172652 kB\n";
		assert_eq!(memory(meminfo), Some((4, 51)));
	}

	#[test]
	fn a_machine_rests_only_while_nothing_on_it_works() {
		let mut rest = Rest::new(cpu(0, 0), 0);
		rest.look(cpu(10, 11_990), false, 60);
		assert_eq!((rest.since, rest.busy()), (0, false));
		// Nothing noted a job, but a processor is busy.
		rest.look(cpu(6010, 17_990), false, 120);
		assert_eq!((rest.since, rest.busy()), (120, true));
		rest.look(cpu(6010, 29_990), true, 180);
		assert_eq!(rest.since, 180, "a job that waits for something is one");
		rest.look(cpu(6010, 41_990), false, 240);
		assert_eq!(rest.since, 180);
		// Hours later: what ran meanwhile does not show in the average.
		rest.look(cpu(6010, 4_000_000), false, 20_000);
		assert_eq!(rest.since, 20_000);
	}

	#[test]
	fn the_user_is_warned_five_minutes_before_and_can_object() {
		let mut rest = Rest::new(cpu(0, 0), 0);
		assert_eq!(rest.due(30, 1499), Due::Nothing);
		assert_eq!(rest.due(30, 1500), Due::Warning);
		rest.warned = Some(1500);
		assert_eq!(rest.due(30, 1799), Due::Nothing);
		assert_eq!(rest.due(30, 1800), Due::End);
		rest.again(1700);
		assert_eq!(rest.due(30, 1800), Due::Nothing);
		// Allowed less than it rested already: still five minutes.
		assert_eq!(rest.due(10, 5000), Due::Warning);
		assert_eq!(rest.ends(10, 5000), 5300);
		rest.warned = Some(5000);
		assert_eq!(rest.due(10, 5299), Due::Nothing);
		assert_eq!(rest.due(10, 5300), Due::End);
	}
}
