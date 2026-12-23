//! Rounds of jobs, over the same blocks.

use stencil_acp::catalog::{Agent, AgentIcon, Launch, Source};

use super::*;
use crate::{
	auto::job::Came,
	session::rounds::Rounds,
	team::{alone::Alone, crew::Seat},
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

/// A job whose round is at work in a repository under `root`, its lead, builder
/// and reviewer each in a chat; their blocks.
fn round(root: &Path) -> ((Session, Sent), Vec<u64>) {
	let dir = root.join("site");
	std::fs::create_dir_all(dir.join("src")).unwrap();
	std::fs::write(dir.join("src/a.rs"), "fn a() {}\n").unwrap();
	for args in [&["init", "-q"][..], &["add", "."], &[
		"-c",
		"user.name=a",
		"-c",
		"user.email=a@b",
		"commit",
		"-qm",
		"one",
	]] {
		let mut git = std::process::Command::new("git");
		assert!(git.current_dir(&dir).args(args).status().unwrap().success());
	}
	let (mut session, sent) = joined();
	session.kept.root = Some(root.join("teams"));
	session.rounds = Rounds::at(Some(root));
	session
		.agents
		.pretend(["claude", "codex", "gemini"].map(agent).into());
	let seat = |name: &str, role, id: &str| Seat {
		name: name.into(),
		role,
		command: format!("tern acp {id}"),
	};
	let members = vec![
		seat("Lead", Role::Lead, "claude"),
		seat("Builder", Role::Builder, "claude"),
		seat("Reviewer", Role::Reviewer, "codex"),
	];
	session
		.add_job("ship it".into(), dir, members, vec!["src".into()], None, 10.0)
		.unwrap();
	session.start_job(1).unwrap();
	until(&mut session, &sent, &[], |session| !session.teams.is_empty());
	let panes: Vec<u64> = session.teams[0].members.iter().map(|m| m.pane).collect();
	for (&pane, chat) in panes.iter().zip(["claude:a", "claude:b", "codex:c"]) {
		chatting(&mut session, pane, chat, &[]);
	}
	session.poll();
	((session, sent), panes)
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

#[test]
fn a_round_works_out_of_sight_until_its_lead_summed_it_up() {
	let root = tempfile::tempdir().unwrap();
	let ((mut session, sent), panes) = round(root.path());
	let shown = session.visible();
	assert!(panes.iter().all(|pane| !shown.contains(pane)), "the user is elsewhere");
	assert!(command_of(&session, panes[0]).ends_with(" --alone=src --member"));
	assert!(session.works_alone());

	planned(&mut session, &panes);
	says(&mut session, panes[1], WORKS);
	let dir = root.path().join("site");
	std::fs::write(dir.join("src/a.rs"), "fn a() { b() }\n").unwrap();
	let act = |session: &mut Session, pane, act| session.team_act(pane, act).unwrap();
	act(&mut session, panes[1], Act::Done { task: 1, note: "painted".into() });
	says(&mut session, panes[1], RESTS);
	says(&mut session, panes[2], WORKS);
	act(&mut session, panes[2], Act::Pass { task: 1, note: "good".into() });
	says(&mut session, panes[2], RESTS);
	let summing = |session: &Session| hears(session, panes[0]).contains("main branch");
	until(&mut session, &sent, &[], summing);
	says(&mut session, panes[0], WORKS);
	assert_eq!(session.jobs()[0].rounds[0].came, Came::Started, "the lead merges");
	says(&mut session, panes[0], RESTS);
	let round = session.jobs()[0].rounds[0].clone();
	assert_eq!((round.came, round.done, round.left), (Came::Done, 1, 0));
	assert!(!session.works_alone());
	assert_eq!(command_of(&session, panes[0]), "tern acp --resume claude:a", "it asks again");
	assert!(session.pane(panes[1]).is_none());
	let team = session.round_team(&session.jobs()[0], &round);
	assert_eq!(team.unwrap().tasks[0].state, TaskState::Done);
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
fn a_builder_whose_plan_is_nearly_used_up_is_relieved_but_not_by_the_reviewers_agent() {
	let root = tempfile::tempdir().unwrap();
	let ((mut session, sent), panes) = round(root.path());
	planned(&mut session, &panes);
	says(&mut session, panes[1], WORKS);
	uses(&mut session, panes[1], "69@99999999999 5@-");
	assert!(command_of(&session, panes[1]).contains("claude"));

	uses(&mut session, panes[1], "71@99999999999 5@-");
	assert_eq!(command_of(&session, panes[1]), "tern acp gemini --alone=src --member");
	let pane = session.pane_mut(panes[1]).unwrap();
	(pane.exited, pane.restarting) = (None, false);
	chatting(&mut session, panes[1], "gemini:d", &[]);
	let told = |session: &Session| hears(session, panes[1]).contains("paint it");
	until(&mut session, &sent, &[], told);
}

#[test]
fn a_round_with_every_plan_used_up_rests() {
	let root = tempfile::tempdir().unwrap();
	let ((mut session, _sent), panes) = round(root.path());
	session
		.agents
		.pretend(["claude", "codex"].map(agent).into());
	let soon = stencil_time::clock::now().as_second() + 3600;
	planned(&mut session, &panes);
	uses(&mut session, panes[2], &format!("90@{soon}"));
	says(&mut session, panes[1], WORKS);
	uses(&mut session, panes[1], &format!("90@{soon}"));
	let command = command_of(&session, panes[1]);
	assert_eq!(command, "tern acp --resume claude:b --alone=src --member", "it stops where it is");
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
}
