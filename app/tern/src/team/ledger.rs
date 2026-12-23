//! A team's ledger: what is needed to go on with a [`Team`] after its window,
//! its agents or the computer went away.
//!
//! Each team has a folder in Tern's state directory,
//! `teams/<project>/<team id>/`:
//!
//! - `state.json`: the team as it is, always replaced as a whole. It counts.
//! - `log.jsonl`: what was said ([`Team::log`]), a line each; it only grows.
//! - `out/`: what the last checks of each task printed, which `tern team check`
//!   writes where the window says ([`super::Act::Check`]).
//! - `lock`: held by the window the team is in. That one alone writes the rest:
//!   two windows may show the same blocks.
//!
//! Agents go through `tern team`.
//!
//! What a later version adds to a [`Team`] has to be optional or have a
//! `#[serde(default)]`: the ledgers of this one lack it.

use std::{
	fs::{self, File, TryLockError},
	io,
	path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use super::{Line, Team};
use crate::problems::{append, project_key};

/// The format written here. A file of a later one is left alone.
const VERSION: u32 = 1;
/// Ended teams kept per project.
const KEPT: usize = 20;
const STATE: &str = "state.json";
const LOG: &str = "log.jsonl";
const OUT: &str = "out";

/// `state.json`.
#[derive(Serialize, Deserialize)]
struct State<W, T> {
	v:      u32,
	/// The key of the window the team is in.
	window: W,
	team:   T,
}

/// What can be read of a `state.json` of any version.
#[derive(Deserialize)]
struct Head {
	v:      u32,
	window: String,
}

/// The files of one team, which this window alone writes while it holds this.
#[derive(Debug)]
pub struct Ledger {
	dir:    PathBuf,
	window: String,
	/// `state.json` as last written.
	state:  Vec<u8>,
	/// How many lines of [`Team::log`] are in `log.jsonl`.
	logged: usize,
	_lock:  Lock,
}

impl Ledger {
	/// Makes a place for new `team` of the window `window` under `root`,
	/// clearing old teams of its project away. Nothing is written yet.
	///
	/// # Errors
	/// When the folder cannot be made or locked.
	pub fn create(root: &Path, window: &str, team: &mut Team) -> io::Result<Self> {
		let project = root.join(project_key(&team.dir));
		stencil_os::fs::private_dirs()
			.recursive(true)
			.create(&project)?;
		prune(&project);
		let dir = loop {
			let dir = project.join(team.id.to_string());
			match stencil_os::fs::private_dirs().create(&dir) {
				Err(error) if error.kind() == io::ErrorKind::AlreadyExists => team.id += 1,
				made => {
					made?;
					break dir;
				},
			}
		};
		let lock = hold(&dir)?.ok_or(io::ErrorKind::ResourceBusy)?;
		team.out = dir.join(OUT);
		Ok(Self { dir, window: window.to_owned(), state: Vec::new(), logged: 0, _lock: lock })
	}

	/// The teams of the window `window` under `root` to take up, oldest first:
	/// all that are at work, those that ended whose number is `shown`, and those
	/// whose chats still answer for the user. Those another window holds or a
	/// later Tern wrote stay as they are.
	pub fn load(root: &Path, window: &str, shown: impl Fn(u64) -> bool) -> Vec<(Self, Team)> {
		let mut dirs: Vec<(u64, PathBuf)> = folders(root).flat_map(|dir| teams_in(&dir)).collect();
		dirs.sort_unstable_by_key(|(id, _)| *id);
		dirs
			.into_iter()
			.filter_map(|(_, dir)| Self::take_up(dir, window))
			.filter(|(_, team)| {
				let answers = team.alone.as_ref().is_some_and(|alone| !alone.left);
				team.live() || answers || shown(team.id)
			})
			.collect()
	}

	/// The team in `dir`, if it is one of the window `window` and free.
	fn take_up(dir: PathBuf, window: &str) -> Option<(Self, Team)> {
		let state = fs::read(dir.join(STATE)).ok()?;
		let head = serde_json::from_slice::<Head>(&state).ok();
		if head.as_ref().is_some_and(|head| head.window != window) {
			return None;
		}
		if let Some(Head { v, .. }) = head
			&& v > VERSION
		{
			tracing::warn!(dir = %dir.display(), v, "a later Tern wrote this ledger");
			return None;
		}
		let lock = hold(&dir)
			.inspect_err(
				|error| tracing::warn!(dir = %dir.display(), %error, "cannot lock a team's ledger"),
			)
			.ok()??;
		let Some(mut team) = parse(&state) else {
			tracing::error!(dir = %dir.display(), "a team's ledger does not read; set aside");
			let _ = fs::rename(dir.join(STATE), dir.join("state.json.bad"));
			return None;
		};
		team.log = said(&dir)
			.into_iter()
			.filter(|line| team.fits(line))
			.collect();
		team.old = team.log.len();
		team.out = dir.join(OUT);
		let ledger = Self { dir, window: window.to_owned(), state, logged: team.old, _lock: lock };
		Some((ledger, team))
	}

	/// Writes down what is new of `team`.
	///
	/// # Errors
	/// When it cannot be written; what was written before still stands.
	pub fn save(&mut self, team: &Team) -> io::Result<()> {
		for line in team.log.iter().skip(self.logged) {
			append(&self.dir.join(LOG), line)?;
			self.logged += 1;
		}
		let state = serde_json::to_vec(&State { v: VERSION, window: &self.window, team })?;
		if state != self.state {
			crate::daemon::replace_file(&self.dir.join(STATE), &state)?;
			self.state = state;
		}
		Ok(())
	}

	/// Has no window take the team up again, where saying so in it failed.
	pub fn forget(&mut self) {
		if let Err(error) = fs::remove_file(self.dir.join(STATE)) {
			tracing::error!(dir = %self.dir.display(), %error, "cannot remove a stopped team's ledger");
		}
		self.state.clear();
	}
}

/// Team `id` of the project in `dir`, as the ledgers under `root` have it, and
/// whether a window holds it.
pub fn find(root: &Path, dir: &Path, id: u64) -> Option<(Team, bool)> {
	let dir = root.join(project_key(dir)).join(id.to_string());
	let mut team = parse(&fs::read(dir.join(STATE)).ok()?)?;
	team.log = said(&dir)
		.into_iter()
		.filter(|line| team.fits(line))
		.collect();
	Some((team, matches!(hold(&dir), Ok(None))))
}

/// Makes `change` to team `id` of the project in `dir` and writes it down, as
/// no window holds it; the team then. `None`: it is not there, or one does.
pub fn settle(root: &Path, dir: &Path, id: u64, change: impl FnOnce(&mut Team)) -> Option<Team> {
	let dir = root.join(project_key(dir)).join(id.to_string());
	let head = serde_json::from_slice::<Head>(&fs::read(dir.join(STATE)).ok()?).ok()?;
	let (mut ledger, mut team) = Ledger::take_up(dir, &head.window)?;
	change(&mut team);
	if let Err(error) = ledger.save(&team) {
		tracing::error!(%error, "cannot write down how a team ended");
	}
	Some(team)
}

/// The team in a `state.json`, but its log.
fn parse(state: &[u8]) -> Option<Team> {
	let state = serde_json::from_slice::<State<String, Team>>(state)
		.inspect_err(|error| tracing::warn!(%error, "a team's ledger"))
		.ok()?;
	Some(state.team).filter(Team::sound)
}

/// The lines of the `log.jsonl` in `dir` that read.
fn said(dir: &Path) -> Vec<Line> {
	let text = fs::read(dir.join(LOG)).unwrap_or_default();
	String::from_utf8_lossy(&text)
		.lines()
		.filter_map(|line| serde_json::from_str(line).ok())
		.collect()
}

fn folders(dir: &Path) -> impl Iterator<Item = PathBuf> + use<> {
	let entries = fs::read_dir(dir).into_iter().flatten().flatten();
	entries.map(|entry| entry.path())
}

/// The teams of a project's folder, by their ids.
fn teams_in(project: &Path) -> Vec<(u64, PathBuf)> {
	folders(project)
		.filter_map(|dir| Some((dir.file_name()?.to_str()?.parse().ok()?, dir)))
		.collect()
}

/// A locked file. Closing it alone would not do: a program that is just being
/// started has it open too for a moment.
#[derive(Debug)]
struct Lock(File);

impl Drop for Lock {
	fn drop(&mut self) {
		let _ = self.0.unlock();
	}
}

/// Takes the lock of the team in `dir`; `None` while another window has it.
fn hold(dir: &Path) -> io::Result<Option<Lock>> {
	let lock = stencil_os::fs::private_files()
		.write(true)
		.create(true)
		.truncate(false)
		.open(dir.join("lock"))?;
	match lock.try_lock() {
		Ok(()) => Ok(Some(Lock(lock))),
		Err(TryLockError::WouldBlock) => Ok(None),
		Err(TryLockError::Error(error)) => Err(error),
	}
}

/// Deletes all but the newest ended teams in `project`'s folder, to make room
/// for one more. Those that do not read stay.
fn prune(project: &Path) {
	let mut ended = teams_in(project);
	ended.retain(|(_, dir)| {
		let state = fs::read(dir.join(STATE)).ok();
		state.is_some_and(|state| parse(&state).is_some_and(|team| !team.live()))
	});
	ended.sort_by_key(|(id, _)| std::cmp::Reverse(*id));
	for (_, dir) in ended.into_iter().skip(KEPT) {
		if matches!(hold(&dir), Ok(Some(_)))
			&& let Err(error) = fs::remove_dir_all(&dir)
		{
			tracing::warn!(dir = %dir.display(), %error, "cannot delete an old team's ledger");
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::team::{Act, Phase, Role, Said, TaskState};

	fn team() -> Team {
		let mut team = Team::new("ship it".into(), vec![
			(1, "Lead".into(), Role::Lead),
			(2, "Ann".into(), Role::Builder),
			(3, "Reviewer".into(), Role::Reviewer),
		])
		.expect("a whole team");
		team.dir = std::env::temp_dir();
		let files = vec![String::from("a.rs")];
		let act = Act::Add { to: "Ann".into(), files, text: "do it".into() };
		team.act(1, act).expect("the lead adds");
		team.act(1, Act::Ready).expect("a plan");
		team
	}

	fn state(ledger: &Ledger) -> PathBuf {
		ledger.dir.join(STATE)
	}

	#[test]
	fn a_team_reads_back_as_it_was_written_for_its_own_window() {
		let root = tempfile::tempdir().expect("a directory");
		let mut team = team();
		let mut ledger = Ledger::create(root.path(), "2", &mut team).expect("a ledger");
		ledger.save(&team).expect("written");
		team.approve_plan();
		team
			.act(2, Act::Done { task: 1, note: "done".into() })
			.expect("Ann's");
		ledger.save(&team).expect("written");
		assert!(Ledger::load(root.path(), "2", |_| false).is_empty(), "its window still holds it");
		drop(ledger);

		assert!(Ledger::load(root.path(), "", |_| false).is_empty(), "another window's");
		let (mut ledger, back) = Ledger::load(root.path(), "2", |_| false)
			.pop()
			.expect("the team");
		assert_eq!(
			(back.id, &back.goal, &back.dir, back.phase),
			(team.id, &team.goal, &team.dir, Phase::Running)
		);
		assert_eq!(back.tasks[0].state, TaskState::Review);
		assert_eq!(
			(back.tasks[0].started, back.tasks[0].moved),
			(team.tasks[0].started, team.tasks[0].moved)
		);
		assert_eq!(back.members[2].queue, team.members[2].queue, "what waits to be heard");
		assert_eq!(back.log, team.log);

		// It goes on where it was, the log as well.
		team
			.act(3, Act::Pass { task: 1, note: "fine".into() })
			.expect("in review");
		ledger.save(&team).expect("written");
		drop(ledger);
		let (_, back) = Ledger::load(root.path(), "2", |_| false)
			.pop()
			.expect("the team");
		assert_eq!(
			back
				.log
				.iter()
				.filter(|line| line.said == Said::Passed(1))
				.count(),
			1
		);
		assert_eq!(back.log.len(), team.log.len());
	}

	#[test]
	fn a_team_from_before_members_were_proposed_reads_back() {
		let root = tempfile::tempdir().expect("a directory");
		let mut team = team();
		let mut ledger = Ledger::create(root.path(), "", &mut team).expect("a ledger");
		ledger.save(&team).expect("written");
		let path = state(&ledger);
		drop(ledger);
		let mut state: serde_json::Value =
			serde_json::from_slice(&fs::read(&path).expect("the state")).expect("json");
		let members = state.pointer_mut("/team/members").expect("its members");
		for member in members.as_array_mut().expect("a list") {
			let member = member.as_object_mut().expect("a member");
			for new in ["part", "why", "runs", "standing"] {
				member.remove(new).expect("written now");
			}
		}
		fs::write(&path, serde_json::to_vec(&state).expect("json")).expect("written");
		let (_, back) = Ledger::load(root.path(), "", |_| false)
			.pop()
			.expect("the team");
		assert_eq!(back.there().count(), 3, "they all belong to it");
	}

	#[test]
	fn a_lead_alone_with_who_it_proposed_reads_back() {
		let root = tempfile::tempdir().expect("a directory");
		let mut team = Team::led(1, "ship it".into()).expect("a lead");
		let mut ledger = Ledger::create(root.path(), "", &mut team).expect("a ledger");
		let scout = crate::team::Proposal {
			name:    "Scout".into(),
			part:    "researcher".into(),
			pick:    "agy".into(),
			command: "tern acp agy".into(),
			runs:    "Antigravity".into(),
			why:     "fast".into(),
		};
		team.propose(1, scout).expect("a member");
		ledger.save(&team).expect("written");
		drop(ledger);
		let (_, back) = Ledger::load(root.path(), "", |_| false)
			.pop()
			.expect("the team");
		let proposed: Vec<&str> = back.proposed().map(|(_, m)| m.why.as_str()).collect();
		assert_eq!(proposed, ["fast"]);
	}

	#[test]
	fn a_broken_ledger_is_set_aside_and_a_later_versions_left_alone() {
		let root = tempfile::tempdir().expect("a directory");
		let mut team = team();
		let mut ledger = Ledger::create(root.path(), "", &mut team).expect("a ledger");
		ledger.save(&team).expect("written");
		let path = state(&ledger);
		drop(ledger);

		let later = r#"{"v":99,"window":"","team":{"other":true}}"#;
		fs::write(&path, later).expect("written");
		assert!(Ledger::load(root.path(), "", |_| false).is_empty());
		assert_eq!(fs::read_to_string(&path).expect("still there"), later);

		// A task of a member that is not there would panic later.
		team.tasks[0].owner = 7;
		let state = State { v: VERSION, window: "", team: &team };
		fs::write(&path, serde_json::to_vec(&state).expect("json")).expect("written");
		assert!(Ledger::load(root.path(), "", |_| false).is_empty());
		assert!(!path.exists() && path.with_extension("json.bad").exists());
	}

	/// Members, tasks and lines gain fields: a ledger without them, or with some
	/// this version does not know, still reads.
	#[test]
	fn a_ledger_of_another_version_reads_as_far_as_it_goes() {
		let member = |role: &str| {
			format!(
				r#"{{"pane":1,"name":"{role}","role":"{role}","command":"tern acp claude",
				"model":"later","queue":[],"reading":false,"gone":false,"asked":false,
				"chatter":[0,0,0]}}"#
			)
		};
		let state = format!(
			r#"{{"v":1,"window":"","team":{{"id":5,"dir":"/tmp","goal":"ship it",
			"members":[{},{},{}],"phase":"Running","ready":false,"stalled":false,"last_id":1,
			"last_word":4,"messages":0,"roused":false,"closing":false,"later":true,
			"tasks":[{{"id":1,"text":"do it","owner":1,"files":[],"state":"Working","note":"",
			"rounds":0,"reminded":false,"planned":7,"moved":8}}]}}}}"#,
			member("Lead"),
			member("Builder"),
			member("Reviewer")
		);
		let team = parse(state.as_bytes()).expect("a team");
		assert_eq!((team.id, team.tasks[0].started, team.tasks[0].moved), (5, None, 8));
	}

	#[test]
	fn a_window_gets_back_every_team_at_work_and_the_ended_ones_it_shows() {
		let root = tempfile::tempdir().expect("a directory");
		let mut ids = Vec::new();
		for stopped in [true, false, true, false] {
			let mut team = team();
			let mut ledger = Ledger::create(root.path(), "", &mut team).expect("a ledger");
			if stopped {
				team.stop();
			}
			ledger.save(&team).expect("written");
			ids.push(team.id);
		}
		let found = |shown: Option<u64>| -> Vec<u64> {
			let teams = Ledger::load(root.path(), "", |id| Some(id) == shown);
			teams.iter().map(|(_, team)| team.id).collect()
		};
		assert_eq!(found(None), [ids[1], ids[3]], "both in the same folder");
		assert_eq!(found(Some(ids[2])), [ids[1], ids[2], ids[3]]);
	}

	#[test]
	fn only_the_newest_ended_teams_of_a_project_stay() {
		let root = tempfile::tempdir().expect("a directory");
		let mut live = team();
		Ledger::create(root.path(), "", &mut live)
			.and_then(|mut ledger| ledger.save(&live))
			.expect("written");
		let mut ids = Vec::new();
		for _ in 0..KEPT + 2 {
			let mut team = team();
			let mut ledger = Ledger::create(root.path(), "", &mut team).expect("a ledger");
			team.stop();
			ledger.save(&team).expect("written");
			ids.push(team.id);
		}
		let project = root.path().join(project_key(&live.dir));
		let mut kept: Vec<u64> = teams_in(&project).into_iter().map(|(id, _)| id).collect();
		kept.sort_unstable();
		assert_eq!(kept[0], live.id, "one still at work stays however old it is");
		assert_eq!(kept[1..], ids[1..]);
	}
}
