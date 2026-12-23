//! Esc with a tab bar panel (Agent team, Colab, problems) open over an agent
//! chat closes the panel: the chat's composer, which holds the keyboard,
//! used to take it and stop the agent's turn.

use stencil_harness::{Session, Viewport};
use stencil_window::Json;
use tern::view::Tern;

use crate::checkout;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// Whether `selector` matches anything.
fn shows(session: &mut Session<Tern>, selector: &str) -> bool {
	let dump = run(session, &format!("dump {selector}")).expect("dump");
	dump["elements"].as_array().is_some_and(|e| !e.is_empty())
}

#[test]
fn escape_closes_a_panel_over_a_chat() {
	let args = vec![String::from("--dir"), std::env::temp_dir().to_string_lossy().into_owned()];
	let mut session = Session::<Tern>::new(args).expect("a GPU and a boot");
	let viewport = Viewport { width: 1200.0, height: 800.0, scale: 1.0 };
	let shots = std::env::temp_dir().join("stencil-panel-escape");
	session
		.open("panel-escape", shots, viewport, false, "")
		.expect("tern boots");
	let chat = checkout::crate_dir().join("goldens/fixtures/omp-panel-ask-tall.jsonl");
	let play = format!("surface-play {:?} until 1", chat.display().to_string());
	for line in ["ready", &play, "wait 500", "click .tb-team", "wait 500"] {
		run(&mut session, line);
	}
	assert!(shows(&mut session, ".tn-team"), "the panel opens");
	for line in ["key Escape", "wait 500"] {
		run(&mut session, line);
	}
	assert!(!shows(&mut session, ".tn-team"), "Esc closes it");
}
