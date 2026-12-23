//! Selecting an answer's text in a chat with the mouse brings a bar with
//! Reply and Copy over it, and an agent that waits on the user while Tern is
//! in the background calls through the Dock too.
//!
//! Headless: omp's chat with a draft in its composer
//! (`omp-composer-draft-edit.jsonl`).

use stencil_harness::{Session, Viewport};
use stencil_math::Rect;
use stencil_window::Json;
use tern::view::Tern;

use crate::checkout;

const BAR: &str = ".tn-reply-bar";

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

fn open_chat(name: &str, dir: &tempfile::TempDir) -> Session<Tern> {
	let args = vec![String::from("--dir"), dir.path().to_string_lossy().into_owned()];
	let mut session = Session::<Tern>::new(args).expect("a GPU and a boot");
	let viewport = Viewport { width: 1000.0, height: 700.0, scale: 1.0 };
	session
		.open(name, dir.path().to_path_buf(), viewport, false, "")
		.expect("tern boots");
	let path = checkout::crate_dir().join("goldens/fixtures/omp-composer-draft-edit.jsonl");
	let play = format!("surface-play {:?} until 1", path.display().to_string());
	for line in ["ready", &play, "wait 700"] {
		run(&mut session, line);
	}
	session
}

/// The boxes of what `selector` matches and is not on its way out.
fn boxes(session: &mut Session<Tern>, selector: &str) -> Vec<Rect> {
	let ui = &session.app().ui;
	ui.query_all(selector)
		.expect("selector")
		.into_iter()
		.filter(|&node| !ui.is_exiting(node))
		.map(|node| ui.rect_now(node).raw())
		.collect()
}

/// Drags over the answer's first line; the line's box.
fn select(session: &mut Session<Tern>) -> Rect {
	let answer = boxes(session, "[data-id='s.0']")[0];
	let (x, y) = (answer.x + 20.0, answer.y + 10.0);
	run(session, &format!("down {x} {y}"));
	run(session, &format!("move {} {y}", x + 150.0));
	assert!(boxes(session, BAR).is_empty(), "not while the text is being selected");
	run(session, &format!("up {} {y}", x + 150.0));
	run(session, "wait 100");
	Rect::new(x, answer.y, 150.0, 20.0)
}

fn selected(session: &mut Session<Tern>) -> String {
	stencil_ui::input::selection_text(&session.app().ui)
}

#[test]
fn selected_chat_text_offers_reply_and_copy_above_it() {
	let dir = tempfile::tempdir().expect("scratch directory");
	let mut session = open_chat("reply-bar", &dir);
	let text = select(&mut session);
	let bar = boxes(&mut session, BAR)[0];
	assert!(bar.bottom() <= text.y + 1.0, "{bar:?} covers {text:?}");
	assert!(text.y - bar.bottom() < 12.0, "{bar:?} is away from {text:?}");

	run(&mut session, &format!("click {:?}", format!("{BAR} .btn:nth-child(2)")));
	run(&mut session, "wait 400");
	assert!(boxes(&mut session, BAR).is_empty(), "Copy closes it");
	assert!(!selected(&mut session).is_empty(), "and keeps the selection");

	select(&mut session);
	run(&mut session, &format!("click {:?}", format!("{BAR} .btn:nth-child(1)")));
	run(&mut session, "wait 400");
	assert!(boxes(&mut session, BAR).is_empty(), "Reply closes it");
	assert_eq!(selected(&mut session), "", "and lets go of the text it quoted");
	let ui = &session.app().ui;
	assert!(
		ui.focused()
			.is_some_and(|node| ui.has_class(node, "tv-input")),
		"the composer has the keys"
	);
}

#[test]
fn escape_typing_and_a_press_elsewhere_put_the_reply_bar_away() {
	let dir = tempfile::tempdir().expect("scratch directory");
	let mut session = open_chat("reply-bar-away", &dir);
	for away in ["key Escape", "type x", "click 700 420"] {
		select(&mut session);
		assert_eq!(boxes(&mut session, BAR).len(), 1, "before {away}");
		run(&mut session, away);
		run(&mut session, "wait 400");
		assert!(boxes(&mut session, BAR).is_empty(), "after {away}");
	}
}

#[test]
fn a_waiting_agent_calls_through_the_dock_only_from_the_background() {
	let dir = tempfile::tempdir().expect("scratch directory");
	let path = dir.path().join("ask.txt");
	std::fs::write(&path, "\x1b]9;Allow edit?\x07").expect("write notice");
	let mut session = open_chat("dock-call", &dir);
	let calls = |session: &mut Session<Tern>| {
		let system = run(session, "system").expect("system replies");
		system["log"]
			.as_array()
			.into_iter()
			.flatten()
			.filter(|entry| entry["op"] == "attention")
			.count()
	};
	let feed = format!("feed {:?}", path.display().to_string());
	run(&mut session, &feed);
	run(&mut session, "wait 300");
	assert_eq!(calls(&mut session), 0, "Tern is in front");
	run(&mut session, "window-focus off");
	run(&mut session, &feed);
	run(&mut session, "wait 300");
	assert_eq!(calls(&mut session), 1);
}
