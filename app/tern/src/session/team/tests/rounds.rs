//! Rounds of jobs, over the same blocks.

use stencil_acp::catalog::{Agent, AgentIcon, Launch, Source};

use super::*;
use crate::{
	auto::job::Came,
	session::rounds::Rounds,
	team::{Need, TaskState, alone::Alone, crew::Seat},
};

/// An installed agent.
fn agent(id: &str) -> Agent {
	Agent {
		id:        id.into(),
		name:      id.into(),
		cli:       None,
		cli_path:  None,
		launch:    Launch::Native { args: Vec::new() },
		source:    Source::BuiltIn,
		version:   None,
		icon:      AgentIcon::None,
		installed: None,
		available: true,
		typed:     false,
	}
}

fn command_of(session: &Session, id: u64) -> &str {
	let command = &session.pane(id).unwrap().agent.command;
	command.as_deref().unwrap_or_default()
}

/// What the member in block `pane` was handed and has not taken up yet.
fn hears(session: &Session, pane: u64) -> &str {
	let team = &session.teams[0];
	let handed = &team.members[team.member_of(pane).unwrap()].handed;
	handed.as_ref().map_or("", |word| &word.text)
}

/// Runs git in `dir`, once for each of `lines`.
fn git(dir: &Path, lines: &[&str]) {
	for line in lines {
		let mut git = std::process::Command::new("git");
		git.args(["-c", "user.name=a", "-c", "user.email=a@b"]);
		let ran = git.current_dir(dir).args(line.split(' ')).status();
		assert!(ran.unwrap().success(), "{line}");
	}
}

/// A lead, a builder and a reviewer, each this agent.
fn seats(agents: [&str; 3]) -> Vec<Seat> {
	let parts = [("Lead", Role::Lead), ("Builder", Role::Builder), ("Reviewer", Role::Reviewer)];
	let seat = |((name, role), id): ((&str, Role), &str)| Seat {
		name: name.into(),
		role,
		command: format!("tern acp {id}"),
	};
	parts.into_iter().zip(agents).map(seat).collect()
}

/// A job whose round is at work in a repository under `root`, its lead, builder
/// and reviewer each in a chat of `agents`; their blocks.
fn round_of(root: &Path, agents: [&str; 3]) -> ((Session, Sent), Vec<u64>) {
	let dir = root.join("site");
	std::fs::create_dir_all(dir.join("src")).unwrap();
	std::fs::write(dir.join("src/a.rs"), "fn a() {}\n").unwrap();
	git(&dir, &["init -q -b main", "add .", "commit -qm one"]);
	let (mut session, sent) = joined();
	session.kept.root = Some(root.join("teams"));
	session.rounds = Rounds::at(Some(root));
	session
		.agents
		.pretend(["claude", "codex", "gemini"].map(agent).into());
	session
		.add_job("ship it".into(), dir, seats(agents), vec!["src".into()], None, 10.0)
		.unwrap();
	session.start_job(1).unwrap();
	until(&mut session, &sent, &[], |session| !session.teams.is_empty());
	let panes: Vec<u64> = session.teams[0].members.iter().map(|m| m.pane).collect();
	for ((&pane, agent), chat) in panes.iter().zip(agents).zip(["a", "b", "c"]) {
		chatting(&mut session, pane, &format!("{agent}:{chat}"), &[]);
	}
	session.poll();
	((session, sent), panes)
}

fn round(root: &Path) -> ((Session, Sent), Vec<u64>) {
	round_of(root, ["claude", "claude", "codex"])
}

/// Whether the newest round of the first job is over.
fn over(session: &Session) -> bool {
	session.jobs()[0].rounds[0].came != Came::Started
}

/// The one task of the round is done and passed, and its lead is told to merge
/// it.
fn passed(session: &mut Session, sent: &Sent, panes: &[u64], root: &Path) {
	planned(session, panes);
	says(session, panes[1], WORKS);
	std::fs::write(root.join("site/src/a.rs"), "fn a() { b() }\n").unwrap();
	let note = || String::from("painted");
	let done = Act::Done { task: 1, note: note() };
	session.team_act(panes[1], done).unwrap();
	says(session, panes[1], RESTS);
	says(session, panes[2], WORKS);
	let pass = Act::Pass { task: 1, note: note() };
	session.team_act(panes[2], pass).unwrap();
	says(session, panes[2], RESTS);
	let summing = |session: &Session| hears(session, panes[0]).contains("into `main`");
	until(session, sent, &[], summing);
	says(session, panes[0], WORKS);
}

/// The lead's plan of one task for the builder, who hears of it.
fn planned(session: &mut Session, panes: &[u64]) {
	assert!(hears(session, panes[0]).contains("ship it"));
	says(session, panes[0], WORKS);
	let files = vec!["src/a.rs".into()];
	let add = Act::Add { to: "Builder".into(), files, text: "paint it".into() };
	session.team_act(panes[0], add).unwrap();
	session.team_act(panes[0], Act::Ready).unwrap();
	says(session, panes[0], RESTS);
	session.poll();
	assert!(hears(session, panes[1]).contains("paint it"), "nobody has to approve it");
}

/// The chat in block `id` says how much of its plan is used, by the windows in
/// `said`.
fn uses(session: &mut Session, id: u64, said: &str) {
	let said = STANDARD.encode(said);
	says(session, id, format!("\x1b]1337;SetUserVar=tern_acp_plan={said}\x07").as_bytes());
}

/// Nobody touches the window after a job is set: it has to look by itself, or
/// no alarm is set for the job's time.
#[test]
fn a_new_job_wakes_a_quiet_window() {
	let root = tempfile::tempdir().unwrap();
	let (mut session, _sent) = joined();
	session.rounds = Rounds::at(Some(root.path()));
	let (tx, woken) = flume::bounded(1);
	session.wakes.wake = stencil_thread::Wake::Channel(tx);
	let dir = root.path().join("site");
	let members = seats(["claude", "claude", "codex"]);
	session
		.add_job("ship it".into(), dir, members, Vec::new(), None, 0.0)
		.unwrap();
	assert!(woken.try_recv().is_ok());
}

#[test]
fn a_round_works_out_of_sight_until_its_lead_summed_it_up() {
	let root = tempfile::tempdir().unwrap();
	let ((mut session, sent), panes) = round(root.path());
	let shown = session.visible();
	assert!(panes.iter().all(|pane| !shown.contains(pane)), "the user is elsewhere");
	let runs_as = |at: usize, mode: &str| {
		let flags = format!(" --alone=src --mode={mode} --member");
		assert!(command_of(&session, panes[at]).ends_with(&flags), "{flags}");
	};
	runs_as(0, "default");
	runs_as(2, "read-only");
	assert!(session.works_alone());

	passed(&mut session, &sent, &panes, root.path());
	assert_eq!(session.jobs()[0].rounds[0].came, Came::Started, "the lead merges");
	let team = session.teams[0].id;
	git(&root.path().join("site"), &[
		"switch -qc work",
		"commit -qm two src/a.rs",
		"switch -q main",
		"merge -q --no-ff -m three work",
	]);
	says(&mut session, panes[0], RESTS);
	until(&mut session, &sent, &[], over);
	let round = session.jobs()[0].rounds[0].clone();
	assert_eq!((round.came, round.done, round.left), (Came::Done, 1, 0));
	assert!(!session.works_alone());
	assert_eq!(command_of(&session, panes[0]), "tern acp --resume claude:a", "it asks again");
	assert!(session.pane(panes[1]).is_none());
	session.poll();
	assert_eq!(session.room(team), None, "its summary says it all");
	let team = session.round_team(&session.jobs()[0], &round);
	assert_eq!(team.unwrap().tasks[0].state, TaskState::Done);
}

#[test]
fn work_the_lead_did_not_merge_is_not_told_as_done() {
	let root = tempfile::tempdir().unwrap();
	let ((mut session, sent), panes) = round(root.path());
	passed(&mut session, &sent, &panes, root.path());
	// Its turn fails: it hit a limit.
	says(&mut session, panes[0], RESTS);
	until(&mut session, &sent, &[], over);
	assert_eq!(session.jobs()[0].rounds[0].came, Came::Unmerged);
}

#[test]
fn two_jobs_never_work_in_one_repository_at_once() {
	let root = tempfile::tempdir().unwrap();
	let ((mut session, sent), panes) = round(root.path());
	let dir = root.path().join("site/src");
	let members = seats(["claude", "claude", "codex"]);
	session
		.add_job("tidy up".into(), dir, members, Vec::new(), None, 0.0)
		.unwrap();
	session.start_job(2).unwrap();
	until(&mut session, &sent, &[], |session| session.jobs()[1].waits);
	assert_eq!(session.teams.len(), 1);
	assert_eq!(session.jobs()[1].rounds[0].came, Came::Started, "it is not skipped");

	says(&mut session, panes[0], WORKS);
	session.stop_team(session.teams[0].id);
	says(&mut session, panes[0], RESTS);
	let second = |session: &Session| {
		let mut teams = session.teams.iter();
		teams.any(|team| team.live() && team.goal == "tidy up")
	};
	until(&mut session, &sent, &[], second);
	assert_eq!(session.jobs()[0].rounds[0].came, Came::Stopped);
}

#[test]
fn a_round_that_never_ends_is_ended() {
	let root = tempfile::tempdir().unwrap();
	let ((mut session, sent), panes) = round(root.path());
	planned(&mut session, &panes);
	says(&mut session, panes[1], WORKS);
	session.teams[0].alone.as_mut().unwrap().began = Some(0);
	until(&mut session, &sent, &[], over);
	let round = &session.jobs()[0].rounds[0];
	assert_eq!((round.came, round.left), (Came::Partly, 1));
	assert!(session.pane(panes[1]).is_none(), "its builder works on no more");
	assert_eq!(command_of(&session, panes[0]), "tern acp --resume claude:a");
}

#[test]
fn a_round_whose_job_was_deleted_leaves_its_chats_to_the_user_too() {
	let root = tempfile::tempdir().unwrap();
	let ((mut session, sent), panes) = round(root.path());
	planned(&mut session, &panes);
	session.delete_job(1).unwrap();
	assert!(session.works_alone(), "it goes on");
	session.stop_team(session.teams[0].id);
	let asks = |session: &Session| command_of(session, panes[0]) == "tern acp --resume claude:a";
	until(&mut session, &sent, &[], asks);
	assert!(!session.works_alone());
}

#[test]
fn a_job_with_an_agent_that_does_not_ask_first_does_not_start() {
	let root = tempfile::tempdir().unwrap();
	let ((mut session, sent), panes) = round(root.path());
	says(&mut session, panes[0], WORKS);
	session.stop_team(session.teams[0].id);
	says(&mut session, panes[0], RESTS);
	until(&mut session, &sent, &[], over);
	let mut jobs = session.jobs().to_vec();
	jobs[0].members[1].command = "omp".into();
	session.pretend_jobs(jobs);
	session.start_job(1).unwrap();
	until(&mut session, &sent, &[], over);
	assert_eq!(session.jobs()[0].rounds[0].came, Came::Failed);
}

#[test]
fn what_a_task_changed_beyond_its_approval_goes_back_to_its_builder() {
	let root = tempfile::tempdir().unwrap();
	let ((mut session, sent), panes) = round(root.path());
	planned(&mut session, &panes);
	says(&mut session, panes[1], WORKS);
	let gone = "#[test]\nfn a_works() {\n\tassert!(a());\n}\n";
	let file = root.path().join("site/src/a.rs");
	std::fs::write(&file, format!("#[ignore]\n{gone}")).unwrap();
	let done = Act::Done { task: 1, note: "painted".into() };
	session.team_act(panes[1], done).unwrap();
	let back = |session: &Session| session.teams[0].tasks[0].state == TaskState::Working;
	until(&mut session, &sent, &[], back);
}

#[test]
fn a_file_no_task_names_is_noticed() {
	let root = tempfile::tempdir().unwrap();
	let ((mut session, sent), panes) = round(root.path());
	planned(&mut session, &panes);
	says(&mut session, panes[1], WORKS);
	std::fs::write(root.path().join("site/package.json"), "{}\n").unwrap();
	let done = Act::Done { task: 1, note: "painted".into() };
	session.team_act(panes[1], done).unwrap();
	let back = |session: &Session| session.teams[0].tasks[0].state == TaskState::Working;
	until(&mut session, &sent, &[], back);
	let mut told = session.teams[0].log.iter();
	assert!(told.any(|line| line.text.contains("package.json")));
}

#[test]
fn a_builder_whose_plan_is_nearly_used_up_is_relieved_but_not_by_the_reviewers_agent() {
	let root = tempfile::tempdir().unwrap();
	let ((mut session, sent), panes) = round_of(root.path(), ["claude", "codex", "codex"]);
	planned(&mut session, &panes);
	says(&mut session, panes[1], WORKS);
	uses(&mut session, panes[1], "69@99999999999 5@-");
	assert!(command_of(&session, panes[1]).contains("codex"));

	uses(&mut session, panes[1], "71@99999999999 5@-");
	let command = command_of(&session, panes[1]);
	assert_eq!(command, "tern acp claude --alone=src --mode=default --member");
	let plans = &session.teams[0].alone.as_ref().unwrap().plans;
	assert_eq!(*plans, vec![(String::from("codex"), 71)]);
	let pane = session.pane_mut(panes[1]).unwrap();
	(pane.exited, pane.restarting) = (None, false);
	chatting(&mut session, panes[1], "claude:d", &[]);
	let told = |session: &Session| hears(session, panes[1]).contains("paint it");
	until(&mut session, &sent, &[], told);
}

#[test]
fn a_round_with_every_plan_used_up_rests() {
	let root = tempfile::tempdir().unwrap();
	let ((mut session, _sent), panes) = round(root.path());
	let soon = stencil_time::clock::now().as_second() + 3600;
	planned(&mut session, &panes);
	uses(&mut session, panes[2], &format!("90@{soon}"));
	says(&mut session, panes[1], WORKS);
	uses(&mut session, panes[1], &format!("90@{soon}"));
	let command = command_of(&session, panes[1]);
	let rests = "tern acp --resume claude:b --alone=src --mode=default --member";
	assert_eq!(command, rests, "it stops where it is, and Gemini does not ask first");
	assert!(session.teams[0].live());
	assert!(session.works_alone());
}

#[test]
fn a_round_no_window_has_a_team_for_is_over() {
	let root = tempfile::tempdir().unwrap();
	let ((mut session, _sent), panes) = round(root.path());
	planned(&mut session, &panes);
	drop(session);
	let (mut session, sent) = joined();
	session.kept.root = Some(root.path().join("teams"));
	session.rounds = Rounds::at(Some(root.path())).opened_long_ago();
	session.start_job(1).unwrap();
	let again = |session: &Session| !session.teams.is_empty();
	until(&mut session, &sent, &[], again);
	let came: Vec<Came> = session.jobs()[0].rounds.iter().map(|r| r.came).collect();
	assert_eq!(came, [Came::Started, Came::Partly]);
	let alone: &Option<Alone> = &session.teams[0].alone;
	assert_eq!(alone.as_ref().unwrap().job, 1);
	let job = &session.jobs()[0];
	let lost = session.round_team(job, &job.rounds[1]).unwrap();
	assert_eq!(lost.left_for_user().count(), 1, "its summary says what is left");
}

#[test]
fn a_chat_that_will_not_work_unwatched_is_not_started_again() {
	let root = tempfile::tempdir().unwrap();
	let ((mut session, sent), panes) = round(root.path());
	planned(&mut session, &panes);
	ends(&mut session, panes[0], 1);
	let command = command_of(&session, panes[0]);
	assert_eq!(command, "tern acp codex --alone=src --mode=read-only --member");
	ends(&mut session, panes[0], 1);
	// Its builder runs the same agent: it stopped, and rests in its chat.
	let pane = session.pane_mut(panes[1]).unwrap();
	(pane.exited, pane.restarting) = (None, false);
	chatting(&mut session, panes[1], "claude:b", &[]);
	until(&mut session, &sent, &[], over);
	let round = &session.jobs()[0].rounds[0];
	assert_eq!((round.came, round.left), (Came::Partly, 1), "nor is the first one tried again");
}

/// A team whose user is there, with these agents as its lead, builder and
/// reviewer, and its builder at work on `task`; `others` are installed.
fn day(agents: [&str; 3], others: &[&str], task: &str) -> ((Session, Sent), Vec<u64>) {
	let (mut session, sent) = joined();
	session.rounds = Rounds::at(None);
	let installed = others.iter().map(|id| agent(id)).collect();
	session.agents.pretend(installed);
	let seats = seats(agents).into_iter();
	session
		.start_team("ship it".into(), seats.map(|s| (s.name, s.role, s.command)).collect())
		.unwrap();
	let panes: Vec<u64> = session.teams[0].members.iter().map(|m| m.pane).collect();
	session.poll();
	for ((&pane, agent), chat) in panes.iter().zip(agents).zip(["a", "b", "c"]) {
		chatting(&mut session, pane, &format!("{agent}:{chat}"), &[]);
	}
	session.poll();
	says(&mut session, panes[0], WORKS);
	let add = Act::Add { to: "Builder".into(), files: Vec::new(), text: task.into() };
	session.team_act(panes[0], add).unwrap();
	session.team_act(panes[0], Act::Ready).unwrap();
	says(&mut session, panes[0], RESTS);
	session.teams[0].approve_plan();
	session.poll_team();
	delivered(&mut session, panes[1]);
	((session, sent), panes)
}

/// The agent in block `id` takes up what waits for it there.
fn delivered(session: &mut Session, id: u64) -> String {
	let agent = &mut session.pane_mut(id).unwrap().agent;
	agent.pending = false;
	let prompt = agent.prompt.take().unwrap_or_default();
	session.poll();
	says(session, id, WORKS);
	prompt
}

/// Its turn is turned down for the plan, which starts over `until` then.
fn turned_down(session: &mut Session, id: u64, until: i64) {
	uses(session, id, &format!("spent 100@{until}"));
	says(session, id, RESTS);
	session.poll();
}

fn in_an_hour() -> i64 {
	stencil_time::clock::now().as_second() + 3600
}

#[test]
fn a_builder_out_of_its_plan_is_replaced_by_one_that_can_do_the_work() {
	for (task, reviews, goes_on) in [
		("fix the build", "codex", "claude"),
		("fix the build", "claude", "agy"),
		("paint hero.png", "codex", "agy"),
		("paint hero.png", "agy", "agy"),
	] {
		let ((mut session, sent), panes) =
			day(["claude", "codex", reviews], &["claude", "codex", "agy"], task);
		uses(&mut session, panes[1], &format!("100@{}", in_an_hour()));
		says(&mut session, panes[1], RESTS);
		assert!(command_of(&session, panes[1]).contains("codex"), "it may have paid units");

		delivered(&mut session, panes[1]);
		turned_down(&mut session, panes[1], in_an_hour());
		assert_eq!(command_of(&session, panes[1]), format!("tern acp {goes_on} --member"), "{task}");
		assert!(session.spent_until("codex").is_some());
		assert_eq!(session.teams[0].needs_user(), None, "nobody has to see to it");

		let pane = session.pane_mut(panes[1]).unwrap();
		(pane.exited, pane.restarting) = (None, false);
		chatting(&mut session, panes[1], &format!("{goes_on}:d"), &[]);
		let told = |session: &Session| hears(session, panes[1]).contains(task);
		until(&mut session, &sent, &[], told);
		assert!(!hears(&session, panes[1]).contains("You ended your turn"));
	}
}

#[test]
fn with_every_plan_used_up_the_work_waits_and_goes_on_by_itself() {
	let ((mut session, _sent), panes) = day(["claude", "codex", "codex"], &["codex"], "paint it");
	turned_down(&mut session, panes[1], in_an_hour());
	let team = &session.teams[0];
	assert_eq!(team.tasks[0].state, TaskState::Working);
	assert_eq!(team.needs_user(), Some(Need::Spent));
	assert_eq!(hears(&session, panes[1]), "", "it would only be turned down again");
	assert!(command_of(&session, panes[1]).contains("codex"));

	uses(&mut session, panes[1], "spent 100@1");
	assert_eq!(session.teams[0].needs_user(), None);
	assert!(hears(&session, panes[1]).contains("task 1 is still open"), "it goes on");
}

#[test]
fn a_lead_out_of_its_plan_stays_the_users_own_chat() {
	let ((mut session, _sent), panes) =
		day(["claude", "codex", "codex"], &["claude", "codex", "agy"], "paint it");
	says(&mut session, panes[0], WORKS);
	turned_down(&mut session, panes[0], in_an_hour());
	assert!(command_of(&session, panes[0]).contains("claude"));
	assert_eq!(session.teams[0].needs_user(), Some(Need::Spent));
}
