//! Another chat named in text (`[name](chat://<block>/<sign>)`): one chip, its
//! sign and name, in the composer it is written in and in the message sent.

use serde_json::{Value, json};
use stencil_math::Vec2;
use stencil_ui::{EditCommand, NodeId};
use tern_surface::{EditOp, Output};

use crate::support::Pane;

const CHAT: &str = "[Fix login](chat://7/sign-teal-cup)";

fn chip(pane: &Pane) -> NodeId {
	pane.app.ui.query_all(".sf-chat").expect("selector")[0]
}

/// Whether `el` holds a drawn icon before its text.
fn signed(pane: &mut Pane, el: NodeId) -> bool {
	let ui = &mut pane.app.ui;
	let first = ui.children(el)[0];
	!ui.node(first).is_text() && ui.rect(first).raw().w > 0.0
}

fn caret_x(pane: &mut Pane) -> f32 {
	let caret = pane.app.ui.query_all(".sf-caret").expect("selector")[0];
	pane.app.ui.rect(caret).raw().x
}

#[test]
fn a_chat_named_in_a_draft_is_a_chip_the_text_keeps_whole() {
	let text = format!("ask {CHAT} now");
	let end = 4 + CHAT.len();
	let field = |cursor: usize| {
		json!({"text": text, "cursor": cursor, "decor": [
			{"from": 4, "to": end, "chip": {"icon": "sign-teal-cup", "label": "Fix login"}},
		]})
	};
	let mut pane = Pane::new();
	pane.frame(json!([
		["add", "dock", "s1", null, {"id": "dock", "k": "col", "c": [
			{"id": "ed", "k": "editor", "p": field(4)},
		]}],
		["focus", "ed"],
	]));
	pane.sync();
	let el = chip(&pane);
	assert_eq!(pane.app.ui.text_content(el), "Fix login");
	assert!(signed(&mut pane, el));

	// The caret stands at either side of it, and a click on a half places it
	// there.
	let r = pane.app.ui.rect(el).raw();
	let caret = caret_x(&mut pane);
	assert!((caret - r.x).abs() < 6.0, "{caret} before {r:?}");
	pane.frame(json!([["set", "ed", field(end)]]));
	pane.sync();
	let el = chip(&pane);
	let r = pane.app.ui.rect(el).raw();
	let caret = caret_x(&mut pane);
	assert!((caret - (r.x + r.w)).abs() < 6.0, "{caret} after {r:?}");
	let mut click = |x: f32| -> Vec<Value> {
		pane.view.take();
		pane.press(Vec2::new(x, r.center().y), 1);
		pane.release(Vec2::new(x, r.center().y));
		let out = pane.view.take();
		out.into_iter()
			.filter_map(|o| match o {
				Output::Event(ev) if ev["ev"] == "edit" => Some(ev["cursor"].clone()),
				_ => None,
			})
			.collect()
	};
	assert_eq!(click(r.x + 3.0), [json!(4)]);
	pane.frame(json!([["set", "ed", field(4)]]));
	pane.sync();

	// A copy takes what the text holds, so a paste names the same chat.
	let ui = &mut pane.app.ui;
	pane
		.view
		.edit(ui, EditOp::Command(EditCommand::SelectAll))
		.expect("select all applies");
	let copied = pane
		.view
		.edit(ui, EditOp::Command(EditCommand::Copy))
		.and_then(|edited| edited.copy)
		.expect("copy applies");
	let copied = pane.view.clipboard(copied, pane.screen.surfaces());
	assert_eq!(copied.text.as_deref(), Some(text.as_str()));
}

#[test]
fn a_chat_named_in_a_message_is_the_same_chip_and_no_link() {
	let mut pane = Pane::new();
	pane.plain = true;
	pane.frame(json!([["add", "main", "s1", null, {"id": "main", "k": "col", "c": [
		{"id": "say", "k": "md", "p": {
			"text": format!("ask {CHAT} and [run](chat:other)"), "links": ["chat"],
		}},
	]}]]));
	pane.sync();
	let el = chip(&pane);
	assert_eq!(pane.app.ui.text_content(el), "Fix login");
	assert!(signed(&mut pane, el));
	assert_eq!(
		pane
			.app
			.ui
			.query_all("a[data-claimed]")
			.expect("selector")
			.len(),
		1
	);
	pane.click(el);
	pane.sync();
	let out = pane.view.take();
	assert!(
		!out.iter().any(|o| matches!(o, Output::Open { .. })
			|| matches!(o, Output::Event(ev) if ev["ev"] == "action")),
		"{out:?}"
	);
}
