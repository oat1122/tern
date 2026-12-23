//! The team over its blocks, and what of it is kept on disk.

use std::{path::Path, sync::Arc};

use parking_lot::Mutex;
use serde_json::{Value as Json, json};
use stencil_encoding::base64::{Engine as _, STANDARD};
use stencil_term::{Inbox, Screen, Terminal};

use super::*;
use crate::{
	daemon::{
		client::{self, Welcome},
		identity::Identity,
		wire::{Inspect, PaneInfo, Reply, Request, VERSION},
	},
	session::{
		Body,
		hosts::{LOCAL, native},
		tests::Played,
	},
	team::{Phase, Said, TaskState},
};

#[cfg(desktop)]
mod rounds;

/// What a window asked its daemon.
type Sent = Arc<Mutex<Vec<Request>>>;

/// A window attached to a daemon that only notes what it is asked.
fn joined() -> (Session, Sent) {
	let (client, sent) = client::recording(VERSION, None);
	let mut session = Session::new(crate::settings::Settings::default(), std::env::temp_dir(), true);
	session.attach(client, Welcome {
		ids:      1,
		layout:   None,
		identity: Identity::local(),
		conn:     1,
		build:    None,
		version:  VERSION,
		plugins:  None,
		window:   Some(String::new()),
	});
	session.set_wake(stencil_thread::Wake::Noop);
	(session, sent)
}

/// Starts a team of three chats in `session`; their blocks.
fn crewed(session: &mut Session) -> Vec<u64> {
	let member = |name: &str, role| (name.to_owned(), role, String::from("tern acp claude"));
	session
		.start_team("ship it".into(), vec![
			member("Lead", Role::Lead),
			member("Builder", Role::Builder),
			member("Reviewer", Role::Reviewer),
		])
		.expect("a team starts");
	let team = session.teams.last().expect("a team");
	team.members.iter().map(|m| m.pane).collect()
}

#[test]
fn a_lost_daemon_takes_no_member_from_the_team_and_no_message_that_waited() {
	let (mut session, _sent) = joined();
	let panes = crewed(&mut session);
	session.poll();
	assert!(session.pane(panes[0]).unwrap().agent.prompt.is_some(), "the goal waits for the chat");
	let gone = |session: &Session| {
		let team = &session.teams[0];
		team.members.iter().map(|m| m.gone).collect::<Vec<_>>()
	};

	session.drop_terminals(LOCAL, "lost");
	session.poll();
	assert_eq!(gone(&session), [false; 3]);
	assert!(session.pane(panes[0]).unwrap().agent.prompt.is_some());

	for &id in &panes {
		let pane = session.pane_mut(id).unwrap();
		pane.term = Some(Terminal::remote(Screen::new(80, 24), Played, &Inbox::new()));
		(pane.error, pane.lost) = (None, false);
	}
	session.poll();
	assert_eq!(gone(&session), [false; 3]);

	// One whose program could not start is gone, until it runs again.
	session.pane_mut(panes[1]).unwrap().error = Some("no such agent".into());
	session.poll();
	assert_eq!(gone(&session), [false, true, false]);
	session.pane_mut(panes[1]).unwrap().error = None;
	session.poll();
	assert_eq!(gone(&session), [false; 3]);
}

#[test]
fn a_chat_whose_agent_ended_is_started_again_once_then_it_is_no_member_until_it_runs() {
	let (mut session, _sent) = joined();
	let panes = crewed(&mut session);
	let turns = [
		("running", false),
		("ended", false),
		("running", false),
		("ended", true),
		("running", false),
	];
	for (at, (said, gone)) in turns.into_iter().enumerate() {
		session.pane_mut(panes[1]).unwrap().restarting = false;
		chatting(&mut session, panes[1], "claude:b", &[]);
		let said = STANDARD.encode(said);
		let var = format!("\x1b]1337;SetUserVar=tern_acp_agent={said}\x07");
		says(&mut session, panes[1], var.as_bytes());
		assert_eq!(session.teams[0].members[1].gone, gone, "turn {at}");
		let command = session.pane(panes[1]).unwrap().agent.command.as_deref();
		let again = command == Some("tern acp --resume claude:b --member");
		assert_eq!(again, at > 0, "turn {at}");
	}
}

#[test]
fn a_message_wakes_the_member_that_sleeps() {
	let (mut session, sent) = joined();
	let panes = crewed(&mut session);
	session.pane_mut(panes[0]).unwrap().hibernated = true;
	session.poll();
	let sent = sent.lock();
	let woken: Vec<u64> = sent
		.iter()
		.filter_map(|r| match r {
			Request::Wake { pane, .. } => Some(*pane),
			_ => None,
		})
		.collect();
	assert_eq!(woken, [native(panes[0])]);
}

/// Shows a chat with the agent ready in block `id`: `chat` is its session,
/// `said` the prompts it got.
fn chatting(session: &mut Session, id: u64, chat: &str, said: &[&str]) {
	let mut screen = Screen::with_config(80, 24, stencil_term::Config {
		surfaces: true,
		..stencil_term::Config::default()
	});
	let said: Vec<Json> = said
		.iter()
		.enumerate()
		.map(|(i, text)| json!({"id": format!("u{i}"), "k": "md", "p": {"text": text}}))
		.collect();
	let hello = json!({"q": "hello", "v": [1], "app": "tern-acp", "features": ["send"]});
	let open = json!({"id": "s:1", "mode": "inline", "chat": true});
	let frame = json!({"sf": "s:1", "s": 1, "ops": [
		["add", "main", "s:1", null, {"id": "main", "k": "col", "c": said}],
		["add", "dock", "s:1", null, {"id": "dock", "k": "col", "c": [
			{"id": "k", "k": "col", "p": {"composerPart": "composer"}, "c": [
				{"id": "k/input", "k": "editor", "p": {"sendable": true}},
			]},
		]}],
	]});
	screen.feed(format!("\x1b_tsp;q;{hello}\x1b\\").as_bytes());
	screen.feed(format!("\x1b_tsp;o;{open}\x1b\\").as_bytes());
	screen.feed(format!("\x1b_tsp;f;{frame}\x1b\\").as_bytes());
	let chat = STANDARD.encode(chat);
	screen.feed(format!("\x1b]1337;SetUserVar=tern_acp_session={chat}\x07").as_bytes());
	session.pane_mut(id).unwrap().term = Some(Terminal::remote(screen, Played, &Inbox::new()));
}

/// The program in block `id` says something.
fn says(session: &mut Session, id: u64, bytes: &[u8]) {
	let term = session.pane_mut(id).unwrap().term.as_mut().unwrap();
	term.screen_mut().feed(bytes);
	session.poll();
}

/// Its turn begins, and ends.
const WORKS: &[u8] = b"\x1b]9;4;3\x07";
const RESTS: &[u8] = b"\x1b]9;4;0\x07";

/// The folders of the teams under `root`, which are all of one project.
fn folders(root: &Path) -> Vec<PathBuf> {
	let inside = |dir: &Path| -> Vec<PathBuf> {
		let entries = std::fs::read_dir(dir).unwrap();
		entries.map(|entry| entry.unwrap().path()).collect()
	};
	let mut teams = inside(&inside(root)[0]);
	teams.sort_unstable();
	teams
}

/// The folder of the one team under `root`.
fn folder(root: &Path) -> PathBuf {
	folders(root).remove(0)
}

/// The team's `state.json` under `root`.
fn on_disk(root: &Path) -> Json {
	serde_json::from_slice(&std::fs::read(folder(root).join("state.json")).unwrap()).unwrap()
}

#[test]
fn a_message_is_on_record_from_before_it_leaves_until_its_agent_took_it_up() {
	let root = tempfile::tempdir().unwrap();
	let (mut session, _sent) = joined();
	session.kept.root = Some(root.path().to_owned());
	let panes = crewed(&mut session);
	let handed = |root: &Path| on_disk(root)["team"]["members"][0]["handed"].clone();
	assert_eq!(handed(root.path()), Json::Null);

	session.poll();
	assert!(session.pane(panes[0]).unwrap().agent.prompt.is_some());
	assert_eq!(handed(root.path())["id"], 1);

	// Typed into the chat, but nobody knows whether it arrived.
	chatting(&mut session, panes[0], "claude:a", &[]);
	session.poll();
	let agent = &session.pane(panes[0]).unwrap().agent;
	assert!(agent.prompt.is_none() && agent.pending);
	assert_eq!(handed(root.path())["id"], 1);
	assert_eq!(on_disk(root.path())["team"]["members"][0]["session"], "claude:a");

	says(&mut session, panes[0], WORKS);
	assert_eq!(handed(root.path()), Json::Null);
	says(&mut session, panes[0], RESTS);
	let team = &session.teams[0];
	assert!(!team.at_work(0), "it hears nothing twice");
}

#[test]
fn a_team_that_cannot_be_written_down_pauses_and_nothing_leaves() {
	let root = tempfile::tempdir().unwrap();
	let (mut session, _sent) = joined();
	session.kept.root = Some(root.path().to_owned());
	let panes = crewed(&mut session);
	// Something is in the way of the file it is written to first.
	let ledger = folder(root.path());
	std::fs::create_dir(ledger.join("state.json.tmp")).unwrap();

	session.poll();
	assert!(session.pane(panes[0]).unwrap().agent.prompt.is_none());
	let team = &session.teams[0];
	assert_eq!(team.phase, Phase::Paused);
	assert_eq!(team.log.last().unwrap().said, Said::Unsaved);

	// Once it can be written the user has it go on.
	std::fs::remove_dir(ledger.join("state.json.tmp")).unwrap();
	session.teams[0].set_paused(false);
	session.poll();
	let prompt = session.pane(panes[0]).unwrap().agent.prompt.as_deref();
	assert!(prompt.is_some_and(|prompt| prompt.contains("ship it") && prompt.ends_with("m1]")));
}

/// A window opened again on the blocks and the ledgers [`crewed`] left in
/// `root`, before it looked at either.
fn opened_again(root: &Path) -> (Session, Sent) {
	let (mut session, sent) = joined();
	// The daemon has them under the same ids, and each room its team's number.
	for team in folders(root) {
		let id = team.file_name().unwrap().to_str().unwrap().parse().unwrap();
		crewed(&mut session);
		let started = session.teams.pop().unwrap().id;
		let mut panes = session.panes.iter_mut();
		let room = panes.find(|pane| pane.team() == Some(started)).unwrap();
		room.body = Body::Team(id);
	}
	session.kept = Kept { root: Some(root.to_owned()), ..Kept::default() };
	(session, sent)
}

/// Polls until `done`: git and the daemon, which says it runs `programs`, are
/// asked on another thread.
fn until(session: &mut Session, sent: &Sent, programs: &[&str], done: impl Fn(&Session) -> bool) {
	let panes = programs.iter().zip(900..).map(|(args, pane)| PaneInfo {
		pane,
		program: String::from("/bin/sh"),
		args: vec![String::from("-c"), String::from(*args)],
		cwd: String::new(),
		cols: 80,
		rows: 24,
		width: 0,
		height: 0,
		exited: None,
		identity: Identity::local(),
		keep_open: false,
		title: String::new(),
		followed: false,
		omp_session_file: None,
		quiet_ms: 0,
		working: false,
		hibernated: false,
		can_sleep: false,
		keep_awake: false,
	});
	let inspect =
		Inspect { layout: None, panes: panes.collect(), clients: Vec::new(), revision: 0 };
	for _ in 0..1000 {
		session.poll();
		let asked = std::mem::take(&mut *sent.lock());
		for request in asked {
			if let Request::Inspect { id } = request {
				let daemon = session.host(LOCAL).unwrap().link.client().unwrap();
				daemon.replay(Reply::Inspect { id, inspect: inspect.clone() });
			}
		}
		if done(session) {
			return;
		}
		std::thread::sleep(std::time::Duration::from_millis(5));
	}
	panic!("it did not come to that: {:?}", session.teams);
}

fn settled(session: &Session) -> bool {
	let team = session.teams.first();
	team.is_some_and(|team| team.members.iter().all(|m| m.settled))
}

fn prompt(session: &Session, pane: u64) -> &str {
	let prompt = &session.pane(pane).unwrap().agent.prompt;
	prompt.as_deref().unwrap_or_default()
}

/// A team whose builder is at work on task 1: its blocks, and what the lead and
/// the builder heard.
fn at_work(root: &Path) -> ((Session, Sent), Vec<u64>, [String; 2]) {
	let (mut session, sent) = joined();
	session.kept.root = Some(root.to_owned());
	let panes = crewed(&mut session);
	session.poll();
	let goal = prompt(&session, panes[0]).to_owned();
	for (&pane, chat) in panes.iter().zip(["claude:a", "claude:b", "claude:c"]) {
		chatting(&mut session, pane, chat, &[]);
	}
	session.poll();
	says(&mut session, panes[0], WORKS);
	let add =
		Act::Add { to: "Builder".into(), files: vec!["a".into()], text: "paint it".into() };
	session.team_act(panes[0], add).unwrap();
	session.team_act(panes[0], Act::Ready).unwrap();
	says(&mut session, panes[0], RESTS);
	session.teams[0].approve_plan();
	session.poll_team();
	let task = prompt(&session, panes[1]).to_owned();
	assert!(task.contains("paint it"));
	session.poll();
	says(&mut session, panes[1], WORKS);
	assert!(session.teams[0].members[1].handed.is_none());
	((session, sent), panes, [goal, task])
}

#[test]
fn agents_go_on_after_tern_was_closed_and_are_told_only_if_they_rest() {
	for working in [false, true] {
		let root = tempfile::tempdir().unwrap();
		let (session, panes, [goal, task]) = at_work(root.path());
		drop(session);
		let (mut session, sent) = opened_again(root.path());
		chatting(&mut session, panes[0], "claude:a", &[&goal]);
		chatting(&mut session, panes[1], "claude:b", &[&task]);
		chatting(&mut session, panes[2], "claude:c", &[]);
		if working {
			let term = session.pane_mut(panes[1]).unwrap().term.as_mut().unwrap();
			term.screen_mut().feed(WORKS);
		}
		// What it is told leaves the block at once.
		let team = |s: &Session| s.teams.first().map(|team| team.members[1].handed.clone());
		until(&mut session, &sent, &[], settled);
		let told = team(&session).flatten();
		if working {
			assert_eq!(told, None, "it is at it");
		} else {
			let told = told.expect("a word").text;
			assert!(told.contains("Go on with task 1") && told.contains("paint it"), "{told}");
		}
		let team = &session.teams[0];
		assert_eq!(team.phase, Phase::Running);
		assert!(!team.at_work(0) && !team.at_work(2), "nothing waits for them");
	}
}

#[test]
fn a_new_chat_in_a_members_block_is_told_everything() {
	let root = tempfile::tempdir().unwrap();
	let (session, panes, [goal, _]) = at_work(root.path());
	drop(session);
	let (mut session, sent) = opened_again(root.path());
	chatting(&mut session, panes[0], "claude:a", &[&goal]);
	// Its session could not be opened again.
	chatting(&mut session, panes[1], "claude:other", &[]);
	chatting(&mut session, panes[2], "claude:c", &[]);
	until(&mut session, &sent, &[], settled);
	let builder = &session.teams[0].members[1];
	assert_eq!(builder.session.as_deref(), Some("claude:other"));
	let told = &builder.handed.as_ref().expect("a word").text;
	assert!(told.contains("you take its place") && told.contains("paint it"), "{told}");
}

/// The team as a window finds it that closed right after handing the lead the
/// goal, with `shown` of it in the lead's chat.
fn closed_on_the_goal(shown: impl Fn(&str) -> String) -> (Vec<u64>, Session, tempfile::TempDir) {
	let root = tempfile::tempdir().unwrap();
	let (mut session, _sent) = joined();
	session.kept.root = Some(root.path().to_owned());
	let panes = crewed(&mut session);
	session.poll();
	let goal = prompt(&session, panes[0]).to_owned();
	drop(session);
	let (mut session, sent) = opened_again(root.path());
	chatting(&mut session, panes[0], "claude:a", &[&shown(&goal)]);
	for &pane in &panes[1..] {
		chatting(&mut session, pane, "claude:b", &[]);
	}
	until(&mut session, &sent, &[], settled);
	(panes, session, root)
}

#[test]
fn a_message_that_may_have_arrived_goes_out_again_only_once_the_user_says_so() {
	let (panes, mut session, _root) = closed_on_the_goal(|_| "something else".into());
	let team = &session.teams[0];
	assert_eq!(team.phase, Phase::Paused);
	assert_eq!(team.log.last().unwrap().said, Said::Unsure);
	assert!(team.members[0].handed.is_none());
	assert!(prompt(&session, panes[0]).is_empty());

	session.teams[0].set_paused(false);
	session.poll();
	let again = session.teams[0].members[0].handed.clone().unwrap();
	assert_eq!(again.id, 1, "the same message");
	assert!(again.text.starts_with("You may have got this") && again.text.contains("ship it"));
}

#[test]
fn a_message_the_chat_shows_is_not_sent_again_and_one_it_would_show_is() {
	let (_, session, _root) = closed_on_the_goal(str::to_owned);
	let team = &session.teams[0];
	assert_eq!(team.phase, Phase::Planning);
	let told = team.members[0].handed.as_ref().expect("a word");
	assert!(told.id == 2 && told.text.contains("Go on planning"), "{}", told.text);

	// Another message of this team is there: it would show this one as well.
	let (_, session, _root) = closed_on_the_goal(|goal| goal.replace(" m1]", " m7]"));
	let team = &session.teams[0];
	assert_eq!(team.phase, Phase::Planning);
	let told = team.members[0].handed.as_ref().expect("a word");
	assert!(told.id == 1 && told.text.contains("ship it"), "{}", told.text);
}

#[test]
fn a_stopped_team_comes_back_only_to_be_read() {
	let root = tempfile::tempdir().unwrap();
	let (mut session, _sent) = joined();
	session.kept.root = Some(root.path().to_owned());
	let panes = crewed(&mut session);
	session.stop_team(session.teams[0].id);
	drop(session);
	let (mut session, _sent) = opened_again(root.path());
	for &pane in &panes {
		chatting(&mut session, pane, "claude:a", &[]);
	}
	for _ in 0..20 {
		session.poll();
	}
	let team = session.teams.last().expect("the team");
	assert_eq!(team.phase, Phase::Stopped);
	assert!(panes.iter().all(|&pane| prompt(&session, pane).is_empty()));
}

#[test]
fn every_team_at_work_comes_back_with_its_room_beside_its_lead() {
	let root = tempfile::tempdir().unwrap();
	let (mut session, _sent) = joined();
	session.kept.root = Some(root.path().to_owned());
	let leads = [crewed(&mut session)[0], crewed(&mut session)[0]];
	session.poll();
	let ids: Vec<u64> = session.teams.iter().map(|team| team.id).collect();
	drop(session);

	let (mut session, _sent) = opened_again(root.path());
	// One room is not among the blocks any more.
	let lost = session.room(ids[1]).unwrap();
	session.close_pane(lost);
	let shown = session.focus_id();
	session.poll();
	assert_eq!(session.teams.iter().map(|team| team.id).collect::<Vec<_>>(), ids);
	for (&id, lead) in ids.iter().zip(leads) {
		assert_eq!(session.team(id).unwrap().members[0].pane, lead);
		let room = session.room(id).expect("its room");
		assert_eq!(session.tab_of(room), session.tab_of(lead));
	}
	assert_eq!(session.focus_id(), shown, "the keyboard stays");
}

#[test]
fn what_a_member_does_goes_on_the_record_of_its_own_team() {
	let root = tempfile::tempdir().unwrap();
	let (mut session, _sent) = joined();
	session.kept.root = Some(root.path().to_owned());
	let leads = [crewed(&mut session)[0], crewed(&mut session)[0]];
	let add = Act::Add { to: "Builder".into(), files: Vec::new(), text: "paint it".into() };
	session.team_act(leads[1], add).unwrap();
	let planned: Vec<usize> = folders(root.path())
		.iter()
		.map(|dir| std::fs::read(dir.join("state.json")).unwrap())
		.map(|state| serde_json::from_slice::<Json>(&state).unwrap())
		.map(|state| state["team"]["tasks"].as_array().unwrap().len())
		.collect();
	assert_eq!(planned, [0, 1]);
}

#[test]
fn a_team_belongs_to_the_window_that_has_it() {
	let root = tempfile::tempdir().unwrap();
	let (mut first, _sent) = joined();
	first.kept.root = Some(root.path().to_owned());
	crewed(&mut first);
	let (mut second, _sent) = opened_again(root.path());
	second.poll();
	assert!(second.teams.is_empty());
}

/// The team of [`at_work`] in a window opened again without the builder's
/// block, the daemon running `programs`.
fn without_the_builder(programs: &[&str], done: impl Fn(&Session, u64) -> bool) -> (Session, u64) {
	let root = tempfile::tempdir().unwrap();
	let (session, panes, [goal, _]) = at_work(root.path());
	drop(session);
	let (mut session, sent) = opened_again(root.path());
	session.close_pane(panes[1]);
	chatting(&mut session, panes[0], "claude:a", &[&goal]);
	chatting(&mut session, panes[2], "claude:c", &[]);
	until(&mut session, &sent, programs, |session| {
		!session.teams.is_empty() && done(session, panes[1])
	});
	(session, panes[1])
}

#[test]
fn a_member_whose_block_is_gone_is_opened_again_only_if_it_runs_nowhere() {
	let (session, was) = without_the_builder(&["tern acp codex"], |session, was| {
		session.teams[0].members[1].pane != was
	});
	let team = &session.teams[0];
	let pane = session.pane(team.members[1].pane).expect("a new block");
	assert_ne!(pane.id, was);
	assert_eq!(pane.agent.command.as_deref(), Some("tern acp --resume claude:b --member"));
	assert_eq!(team.tasks[0].state, TaskState::Working);

	let elsewhere = "tern acp --resume claude:b";
	let (session, was) = without_the_builder(&[elsewhere], |session, _| settled(session));
	let team = &session.teams[0];
	assert_eq!((team.members[1].pane, team.tasks[0].state), (was, TaskState::Blocked));
}

#[test]
fn a_member_is_found_in_the_block_its_chat_is_in_now() {
	let root = tempfile::tempdir().unwrap();
	let (session, panes, [goal, task]) = at_work(root.path());
	drop(session);
	let (mut session, sent) = opened_again(root.path());
	session.close_pane(panes[1]);
	let now = session.new_agent(std::env::temp_dir(), "tern acp claude".into(), None);
	chatting(&mut session, panes[0], "claude:a", &[&goal]);
	chatting(&mut session, now, "claude:b", &[&task]);
	chatting(&mut session, panes[2], "claude:c", &[]);
	until(&mut session, &sent, &[], settled);
	let team = &session.teams[0];
	assert_eq!((team.members[1].pane, team.tasks[0].state), (now, TaskState::Working));
}

/// The program in block `id` ends with `status`.
fn ends(session: &mut Session, id: u64, status: i32) {
	let pane = session.pane_mut(id).unwrap();
	(pane.term, pane.exited, pane.restarting) = (None, Some(status), false);
	session.poll();
}

#[test]
fn an_agent_that_crashes_takes_its_chat_up_again_once_until_its_task_gets_on() {
	let root = tempfile::tempdir().unwrap();
	let ((mut session, sent), panes, [_, task]) = at_work(root.path());
	let state = |session: &Session| session.teams[0].tasks[0].state;

	ends(&mut session, panes[1], 1);
	let pane = session.pane(panes[1]).unwrap();
	assert_eq!(pane.agent.command.as_deref(), Some("tern acp --resume claude:b --member"));
	assert_eq!(on_disk(root.path())["team"]["members"][1]["dropped"], true);
	assert_eq!(state(&session), TaskState::Working);

	let pane = session.pane_mut(panes[1]).unwrap();
	(pane.exited, pane.restarting) = (None, false);
	chatting(&mut session, panes[1], "claude:b", &[&task]);
	until(&mut session, &sent, &[], settled);
	let told = &session.teams[0].members[1].handed;
	assert!(
		told
			.as_ref()
			.is_some_and(|told| told.text.contains("Go on with task 1"))
	);

	ends(&mut session, panes[1], 1);
	assert_eq!(state(&session), TaskState::Blocked, "it did not get on: the user decides");
}

#[test]
fn a_member_the_user_ends_is_not_started_again() {
	let root = tempfile::tempdir().unwrap();
	let ((mut session, _sent), panes, _) = at_work(root.path());
	ends(&mut session, panes[1], 130);
	let team = &session.teams[0];
	assert!(team.members[1].gone);
	assert_eq!(team.tasks[0].state, TaskState::Blocked);
}

#[test]
fn a_checks_output_has_a_file_with_the_team_and_its_result_is_on_record() {
	let root = tempfile::tempdir().unwrap();
	let ((mut session, _sent), panes, _) = at_work(root.path());
	session.team_act(panes[1], Act::Check { task: 1 }).unwrap();
	let reply = &session.teams[0].members[1].reply;
	assert_eq!(Path::new(reply), folder(root.path()).join("out/1-0.log"));

	let (cmd, tail) = (String::from("just test"), String::from("1 failed"));
	let checked = Act::Checked { task: 1, cmd, code: 1, tail, log: Some(reply.into()) };
	session.team_act(panes[1], checked).unwrap();
	let check = &on_disk(root.path())["team"]["tasks"][0]["checks"][0];
	assert_eq!((&check["code"], &check["cmd"]), (&json!(1), &json!("just test")));
}
