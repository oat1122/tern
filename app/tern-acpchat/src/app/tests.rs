use std::{
	io,
	path::{Path, PathBuf},
	time::{Duration, Instant},
};

use jiff::Timestamp;
use serde_json::json;
use stencil_acp::{
	Event, RpcError,
	catalog::{Launch as Via, Source},
	ext::{QuotaStatus, SteerOutcome, cursor},
};
use tern_sdk::ui::Node;

use super::{
	agent::{client_caps, thinking, thinking_meta, with_ask_note},
	answers::advertised_name,
	commands::{log_name, log_text, next_mode, next_value},
	events::{own_tool_allowed, owner, turn_is_ours},
	input::{Escape, Shortcut, escape, plan_outcome, shortcut},
	prompts::{
		Gate, Lane, decoded_len, enqueue, limit_images, preempted_end, preview_images, run_status,
		settled_of, taken,
	},
	render::{legacy_current, placeholder},
	requests::{Cancel, Pending, Scope, Sheet, withdrawn_error},
	session::{
		config_pick, legacy_find, list_request, mcp_for, merge_meta, place_of, saved_model,
		usable_dirs,
	},
	sign_in::{AuthNeed, auth_need, merge_methods},
	*,
};
use crate::{
	model::{Block, Tone},
	transcript::End,
	view::dock::{self, Delivery, Dock},
};

/// `name` with modifiers (`"ctrl+r"`, `"shift+tab"`, a typed `"?"`).
fn chord(chord: &str) -> tern_sdk::Key {
	let mut key = tern_sdk::Key::default();
	let mut name = chord;
	while let Some((modifier, rest)) = name.split_once('+').filter(|(_, rest)| !rest.is_empty()) {
		match modifier {
			"ctrl" => key.ctrl = true,
			"alt" => key.alt = true,
			"shift" => key.shift = true,
			_ => break,
		}
		name = rest;
	}
	key.name = name.to_owned();
	if !(key.ctrl || key.alt) && name.chars().count() == 1 {
		key.text = Some(name.to_owned());
	}
	key
}

#[test]
fn claude_code_keys_reach_their_shortcuts() {
	for (keys, expected) in [
		("escape", Shortcut::Escape),
		("shift+tab", Shortcut::CycleThinking),
		("alt+m", Shortcut::CycleMode),
		("alt+up", Shortcut::Unqueue),
		("ctrl+enter", Shortcut::FollowUp),
		("ctrl+q", Shortcut::FollowUp),
		("ctrl+r", Shortcut::SearchHistory),
		("alt+p", Shortcut::PickModel),
		("alt+t", Shortcut::CycleThinking),
		("ctrl+o", Shortcut::ExpandAll),
		("ctrl+t", Shortcut::Todos),
	] {
		for empty in [true, false] {
			assert_eq!(shortcut(&chord(keys), empty), Some(expected), "{keys}");
		}
	}
	// On an empty draft only: elsewhere Ctrl+D deletes and `?` types.
	assert_eq!(shortcut(&chord("ctrl+d"), true), Some(Shortcut::Quit));
	assert_eq!(shortcut(&chord("ctrl+d"), false), None);
	assert_eq!(shortcut(&chord("?"), true), Some(Shortcut::Help));
	assert_eq!(shortcut(&chord("?"), false), None);
	// The composer's own keys pass.
	for keys in ["enter", "ctrl+j", "ctrl+_", "tab", "up", "a", "/", "@", "!", "#"] {
		assert_eq!(shortcut(&chord(keys), true), None, "{keys}");
	}
}

#[test]
fn esc_stops_a_turn_and_clears_a_draft_only_on_a_second_press() {
	assert_eq!(escape(true, true, true), Escape::Stop);
	assert_eq!(escape(true, false, false), Escape::Stop);
	assert_eq!(escape(false, true, false), Escape::Arm);
	assert_eq!(escape(false, true, true), Escape::Clear);
	assert_eq!(escape(false, false, false), Escape::Arm);
	assert_eq!(escape(false, false, true), Escape::Rewind);
}

/// A pasted picture.
fn picture() -> crate::composer::Attachment {
	crate::composer::Attachment::Image {
		data:    vec![1, 2, 3],
		mime:    "image/png".into(),
		preview: None,
	}
}

/// The text of the toast the chat shows.
fn toast(chat: &Chat) -> Option<&str> {
	chat.app.screen.hint.as_deref()
}

#[test]
fn an_image_alone_is_a_draft_to_clear_before_leaving() {
	for keys in [["ctrl+c", "ctrl+c"], ["escape", "escape"], ["ctrl+d", "ctrl+d"]] {
		let mut chat = Chat::with(json!({"protocolVersion": 1}));
		chat.app.draft.composer.attach(picture());
		chat.press(keys[0]);
		assert!(chat.app.leave.exit.is_none(), "{} left with an image attached", keys[0]);
		chat.press(keys[1]);
		assert!(chat.app.leave.exit.is_none(), "{} twice left at once", keys[0]);
		if keys[0] == "ctrl+d" {
			assert_eq!(chat.app.draft.composer.attachments().len(), 1, "nothing to do for it");
			continue;
		}
		assert!(chat.app.draft.composer.is_empty(), "{} twice clears the image", keys[0]);
		chat.press("ctrl+z");
		assert_eq!(chat.app.draft.composer.attachments().len(), 1, "an undo brings it back");
	}
}

#[test]
fn a_failed_prompt_says_why() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.submit("work", Delivery::Interrupt);
	chat.reply(
		|p| matches!(p, Pending::Prompt(_)),
		Err(RpcError {
			code:    RpcError::INTERNAL,
			message: "Internal error".into(),
			data:    Some(json!({"details": "rate limit hit"})),
		}),
	);
	let shown = format!("{:?}", crate::view::tools::testkit::render(&chat.app.transcript));
	assert!(shown.contains("Internal error: rate limit hit"), "{shown}");
}

#[test]
fn a_press_again_hint_is_a_toast_the_next_key_takes_down() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	let entries = chat.app.transcript.items().len();
	chat.press("ctrl+c");
	assert!(toast(&chat).is_some());
	chat.press("a");
	assert_eq!(toast(&chat), None);
	chat.press("escape");
	assert!(toast(&chat).is_some());
	assert_eq!(chat.app.transcript.items().len(), entries, "nothing stays in the chat");
}

#[test]
fn terns_stop_ends_the_turn_and_keeps_the_draft() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.submit("work", Delivery::Interrupt);
	chat.press("a");
	chat.act("dock.composer.editor", "interrupt", Value::Null);
	let wire = chat.wire_until(|wire| wire.iter().any(|m| m["method"] == "session/cancel"));
	assert!(wire.iter().any(|m| m["method"] == "session/cancel"));
	assert_eq!(chat.app.draft.composer.text, "a");
}

#[test]
fn a_shell_command_named_as_terns_tool_is_still_asked_about() {
	let transcript = Transcript::new();
	let allowed = |kind: &str| {
		let request = serde_json::from_value(json!({
			"sessionId": "s",
			"toolCall": {"toolCallId": "c", "title": "./tern/list_problems", "kind": kind},
			"options": [{"optionId": "once", "name": "Allow", "kind": "allow_once"}],
		}))
		.expect("a request");
		own_tool_allowed(&transcript, &request).is_some()
	};
	assert!(!allowed("execute"), "its title is its command");
	assert!(allowed("other"), "an agent's way to write the tool's name");
}

#[test]
fn alt_m_cycles_claudes_modes_through_plan_and_wraps() {
	let modes: acp::SessionModeState = serde_json::from_value(json!({
		"currentModeId": "default",
		"availableModes": [
			{"id": "default", "name": "Default"},
			{"id": "acceptEdits", "name": "Accept Edits"},
			{"id": "plan", "name": "Plan Mode"},
			{"id": "bypassPermissions", "name": "Bypass Permissions"},
		],
	}))
	.expect("modes");
	let next = |current| next_mode(&modes, current).0.to_string();
	assert_eq!(next(Some("acceptEdits")), "plan");
	assert_eq!(next(Some("bypassPermissions")), "default");
	assert_eq!(next(None), "default");
}

#[test]
fn shift_tab_steps_the_thought_level_and_leaves_other_options() {
	let config: Vec<acp::SessionConfigOption> = serde_json::from_value(json!([
		{"id": "model", "name": "Model", "category": "model", "type": "select",
			"currentValue": "opus", "options": [{"value": "sonnet", "name": "Sonnet"}, {"value": "opus", "name": "Opus"}]},
		{"id": "effort", "name": "Thinking", "category": "thought_level", "type": "select",
			"currentValue": "high", "options": [{"value": "low", "name": "Low"}, {"value": "high", "name": "High"}]},
	]))
	.expect("config");
	let (id, value) =
		next_value(&config, &acp::SessionConfigOptionCategory::ThoughtLevel).expect("a level");
	assert_eq!((&*id.0, &*value.0), ("effort", "low"));
	assert_eq!(next_value(&config, &acp::SessionConfigOptionCategory::Mode), None);
}

#[test]
fn spawns_on_the_open_or_opening_session_are_root_others_nest() {
	let (open, child) = (acp::SessionId::new("sess-P"), acp::SessionId::new("a7f3c2"));
	assert_eq!(owner(&open, Some(&open), None), None);
	assert_eq!(owner(&child, Some(&open), None), Some("a7f3c2"));
	// A load replays the opening session's spawns before it is adopted.
	assert_eq!(owner(&open, None, Some(&open)), None);
	assert_eq!(owner(&child, Some(&child), Some(&open)), None);
	assert_eq!(owner(&child, None, Some(&open)), Some("a7f3c2"));
	// A session being created has no id yet: its spawns are root.
	assert_eq!(owner(&child, None, None), None);
}

#[test]
fn only_injected_and_started_turns_keep_a_steer_out_of_the_queue() {
	let outcome = |result: Value| SteerOutcome::parse(&result);
	assert!(taken(outcome(json!({"outcome": "injected"}))));
	assert!(taken(outcome(json!({"outcome": "startedNewTurn"}))));
	assert!(!taken(outcome(json!({"outcome": "promptRequired", "reason": "noRunningTurn"}))));
	assert!(!taken(outcome(json!({"outcome": "failed"}))));
	assert!(!taken(outcome(json!({}))));
	assert!(!taken(None));
}

/// A gate with a session, an idle agent that takes steers.
const IDLE: Gate = Gate {
	session:  true,
	settling: false,
	turn:     false,
	stopping: false,
	steering: false,
	steers:   true,
	owed:     false,
};

#[test]
fn an_unanswered_steer_holds_every_submission_and_the_queue() {
	let running = Gate { turn: true, ..IDLE };
	assert_eq!(running.lane(Delivery::Interrupt), Lane::Steer);
	// A second steer, or a prompt after the turn ended, would overtake
	// the first if it were refused.
	assert_eq!(Gate { steering: true, ..running }.lane(Delivery::Interrupt), Lane::Queue);
	assert_eq!(Gate { steering: true, ..IDLE }.lane(Delivery::Interrupt), Lane::Queue);
	assert!(!Gate { steering: true, ..IDLE }.drains());
	assert!(IDLE.drains());
	assert_eq!(IDLE.lane(Delivery::Interrupt), Lane::Prompt);
}

#[test]
fn enter_interrupts_a_running_turn_and_a_follow_up_waits_for_it() {
	let running = Gate { turn: true, ..IDLE };
	let plain = Gate { steers: false, ..running };
	// Without steering the turn stops so the prompt goes next.
	assert_eq!(plain.lane(Delivery::Interrupt), Lane::Interrupt);
	// A turn already stopping isn't stopped again.
	assert_eq!(Gate { stopping: true, ..plain }.lane(Delivery::Interrupt), Lane::Queue);
	assert_eq!(Gate { stopping: true, ..running }.lane(Delivery::Interrupt), Lane::Queue);
	// A follow-up neither steers nor stops the turn, and starts one when idle.
	assert_eq!(running.lane(Delivery::FollowUp), Lane::Queue);
	assert_eq!(plain.lane(Delivery::FollowUp), Lane::Queue);
	assert_eq!(IDLE.lane(Delivery::FollowUp), Lane::Prompt);
	assert!(!running.drains());
	assert_eq!(Gate { session: false, ..IDLE }.lane(Delivery::Interrupt), Lane::Queue);
	assert!(!Gate { session: false, ..IDLE }.drains());
}

/// A queued prompt `text` without images, sent with Enter.
fn queued(text: &str) -> Queued {
	Queued {
		text:        text.to_owned(),
		attachments: Vec::new(),
		delivery:    Delivery::Interrupt,
	}
}

/// A queued follow-up `text` without images, sent with Ctrl+Enter.
fn follow_up(text: &str) -> Queued {
	Queued { delivery: Delivery::FollowUp, ..queued(text) }
}

#[test]
fn prompts_that_interrupt_queue_ahead_of_follow_ups() {
	let mut queue = Vec::new();
	enqueue(&mut queue, follow_up("X"));
	enqueue(&mut queue, queued("A"));
	enqueue(&mut queue, follow_up("Y"));
	enqueue(&mut queue, queued("B"));
	assert_eq!(texts(&queue), ["A", "B", "X", "Y"]);
	// A refused steer goes back among them, never behind a follow-up.
	Steer { prompt: queued("S"), images: vec![], media: Vec::new(), before: 4 }.requeue(&mut queue);
	assert_eq!(texts(&queue), ["A", "B", "S", "X", "Y"]);
}

/// The queue's texts, in order.
fn texts(queue: &[Queued]) -> Vec<&str> {
	queue.iter().map(|q| q.text.as_str()).collect()
}

#[test]
fn a_refused_steer_requeues_between_earlier_and_later_submissions() {
	// X was queued before steer A; B and C while A was out.
	let mut queue = vec![queued("X"), queued("B"), queued("C")];
	Steer { prompt: queued("A"), images: vec![], media: Vec::new(), before: 1 }.requeue(&mut queue);
	assert_eq!(texts(&queue), ["X", "A", "B", "C"]);
	// Nothing queued before it: it goes first.
	let mut queue = vec![queued("B")];
	Steer { prompt: queued("A"), images: vec![], media: Vec::new(), before: 0 }.requeue(&mut queue);
	assert_eq!(texts(&queue), ["A", "B"]);
	// Earlier prompts pulled back out: it never lands past the end.
	let mut queue = Vec::new();
	Steer { prompt: queued("A"), images: vec![], media: Vec::new(), before: 2 }.requeue(&mut queue);
	assert_eq!(texts(&queue), ["A"]);
}

#[test]
fn a_withdrawn_or_cancelled_url_sheet_past_continue_gets_nothing_more() {
	let answered = Sheet::Link { elicitation: "e1".to_owned(), answered: true };
	assert!(!answered.owed());
	assert_eq!(answered.cancelled(), None);
	let open = Sheet::Link { elicitation: "e1".to_owned(), answered: false };
	assert!(open.owed());
	assert_eq!(open.cancelled(), Some(json!({"action": "cancel"})));
	assert_eq!(Sheet::Ask.cancelled(), Some(json!({"action": "cancel"})));
}

#[test]
fn cancelled_sheets_answer_in_their_requests_shape() {
	assert_eq!(Sheet::Permission.cancelled(), Some(json!({"outcome": {"outcome": "cancelled"}})));
	assert_eq!(Sheet::CursorAsk.cancelled(), Some(cursor::AskOutcome::Cancelled.to_result()));
	let plan = Sheet::Plan { tool_call: "t1".to_owned() };
	assert_eq!(plan.cancelled(), Some(cursor::PlanOutcome::Cancelled.to_result()));
	assert_eq!(withdrawn_error().code, -32800);
}

#[test]
fn esc_ends_its_sessions_requests_and_its_prompts_only() {
	let session =
		Scope::of(&acp::ElicitationSessionScope::new(acp::SessionId::new("sess-A")).into());
	assert_eq!(session, Scope::Session("sess-A".to_owned()));
	let request = Scope::of(&acp::ElicitationRequestScope::new(acp::RequestId::Number(7)).into());
	assert_eq!(request, Scope::Request(7));
	let named =
		Scope::of(&acp::ElicitationRequestScope::new(acp::RequestId::Str("x".into())).into());
	assert_eq!(named, Scope::Unscoped);

	let esc = Cancel { session: Some("sess-A"), requests: &[7] };
	assert!(session.ends(&esc));
	assert!(request.ends(&esc));
	assert!(Scope::Turn.ends(&esc));
	assert!(!Scope::Unscoped.ends(&esc));
	let other = Cancel { session: Some("sess-B"), requests: &[8] };
	assert!(!session.ends(&other));
	assert!(!request.ends(&other));
	// Withdrawing a request of ours ends only what it scopes, not the turn.
	let withdrawn = Cancel { session: None, requests: &[7] };
	assert!(request.ends(&withdrawn));
	assert!(!session.ends(&withdrawn));
	assert!(!Scope::Turn.ends(&withdrawn));
}

#[test]
fn mcp_servers_go_by_the_agents_transports() {
	let servers = vec![
		acp::McpServer::Stdio(acp::McpServerStdio::new("files", "/usr/bin/mcp-files")),
		acp::McpServer::Http(acp::McpServerHttp::new("docs", "https://mcp.example/docs")),
		acp::McpServer::Sse(acp::McpServerSse::new("events", "https://mcp.example/sse")),
	];
	// Goose and Kimi: HTTP only.
	let (kept, skipped) = mcp_for(&servers, &acp::McpCapabilities::new().http(true));
	assert_eq!(kept, servers[..2]);
	assert_eq!(skipped, ["events"]);
	// Vibe: none, stdio still goes.
	let (kept, skipped) = mcp_for(&servers, &acp::McpCapabilities::new());
	assert_eq!(kept, servers[..1]);
	assert_eq!(skipped, ["docs", "events"]);
	let both = acp::McpCapabilities::new().http(true).sse(true);
	let (kept, skipped) = mcp_for(&servers, &both);
	assert_eq!(kept, servers);
	assert!(skipped.is_empty());
}

#[test]
fn only_existing_absolute_directories_are_added() {
	let tmp = std::env::temp_dir();
	let missing = tmp.join("tern-acp-no-such-dir-4f1c");
	let relative = PathBuf::from("relative/dir");
	let dirs = vec![tmp.clone(), relative.clone(), missing.clone()];
	let (kept, skipped) = usable_dirs(&dirs);
	assert_eq!(kept, [tmp]);
	assert_eq!(skipped, [&relative, &missing]);
}

#[test]
fn auth_errors_and_gooses_missing_provider_open_the_sign_in_sheet() {
	let err = |code: i64, message: &str| RpcError { code, message: message.to_owned(), data: None };
	assert_eq!(
		auth_need(&err(-32000, "This client is no longer supported for Gemini Code Assist")),
		AuthNeed::SignIn
	);
	assert_eq!(
		auth_need(&err(
			-32603,
			"Failed to resolve provider: Configuration value not found: GOOSE_PROVIDER"
		)),
		AuthNeed::Configure
	);
	assert_eq!(auth_need(&err(-32603, "Internal error")), AuthNeed::None);
	assert_eq!(auth_need(&err(-32602, "Failed to resolve provider")), AuthNeed::None);
}

#[test]
fn an_image_sent_by_its_path_gets_a_thumbnail() {
	let dir = std::env::temp_dir().join(format!("tern-typed-image-{}", std::process::id()));
	std::fs::create_dir_all(&dir).expect("scratch");
	let path = dir.join("Screenshot at 15.55.png");
	let png = stencil_encoding::base64::decode_forgiving(
		b"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
	)
	.expect("a png");
	std::fs::write(&path, &png).expect("written");
	let text = format!("{} look", path.display().to_string().replace(' ', "\\ "));
	let caps = acp::PromptCapabilities::new().image(true);
	let pasted = crate::composer::Attachment::Image {
		data:    png.clone(),
		mime:    "image/png".into(),
		preview: Some(crate::composer::Preview { blob: "pasted".into(), size: None }),
	};
	let mut prompt = crate::prompt::build(&text, &dir, vec![pasted], &caps);
	let mut uploads = Vec::new();
	preview_images(&mut prompt, &mut |bytes, mime| {
		uploads.push((bytes, mime.to_owned()));
		Some("typed".into())
	});
	std::fs::remove_dir_all(&dir).expect("removed");
	assert_eq!(prompt.images, [Some("typed".to_owned()), Some("pasted".to_owned())]);
	assert_eq!(uploads, [(png, "image/png".to_owned())], "a pasted one is up already");
}

#[test]
fn images_past_the_agents_limits_stay_behind() {
	// `bytes` a multiple of 3: unpadded base64.
	let image = |bytes: usize| {
		acp::ContentBlock::Image(acp::ImageContent::new("AAAA".repeat(bytes / 3), "image/png"))
	};
	assert_eq!(decoded_len("AAAA"), 3);
	assert_eq!(decoded_len("AAA="), 2);
	assert_eq!(decoded_len("AA=="), 1);
	let blocks = vec![
		acp::ContentBlock::Text(acp::TextContent::new("look")),
		image(9),
		image(99),
		image(21),
		image(30),
	];
	let limits = ext::ImageLimits { max_bytes: Some(50), max_images: Some(2) };
	let mut prompt = crate::prompt::Prompt {
		blocks,
		images: vec![None, Some("large".into()), Some("kept".into()), Some("extra".into())],
		dropped: 0,
		media: Vec::new(),
	};
	assert_eq!(limit_images(&mut prompt, &limits), 2);
	assert_eq!(prompt.images, [None, Some("kept".into())]);
	let blocks = prompt.blocks;
	let kept: Vec<u64> = blocks
		.iter()
		.filter_map(|b| match b {
			acp::ContentBlock::Image(i) => Some(decoded_len(&i.data)),
			_ => None,
		})
		.collect();
	assert_eq!(kept, [9, 21]);
	assert_eq!(blocks.len(), 3);
	let mut free = crate::prompt::Prompt {
		blocks:  vec![image(9_999)],
		images:  vec![None],
		dropped: 0,
		media:   Vec::new(),
	};
	assert_eq!(limit_images(&mut free, &ext::ImageLimits::default()), 0);
}

#[test]
fn a_plan_sheets_answer_reads_back_as_its_outcome() {
	for outcome in [
		cursor::PlanOutcome::Accepted,
		cursor::PlanOutcome::Rejected(Some("smaller steps".to_owned())),
		cursor::PlanOutcome::Rejected(None),
		cursor::PlanOutcome::Cancelled,
	] {
		assert_eq!(plan_outcome(&outcome.to_result()), outcome);
	}
	assert_eq!(plan_outcome(&json!({})), cursor::PlanOutcome::Cancelled);
}

#[test]
fn launch_options_pick_config_values_by_id_then_name() {
	// Antigravity's: models without their thinking levels, which a level
	// option of its own picks.
	let config: Vec<acp::SessionConfigOption> = serde_json::from_value(json!([
		{"id": "model", "name": "Model", "category": "model", "type": "select",
			"currentValue": "gemini-4-neon", "options": [
				{"value": "gemini-4-neon", "name": "Gemini 4 Neon"},
				{"value": "gemini-4-carbon", "name": "Gemini 4 Carbon"}]},
		{"id": "thought_level", "name": "Thinking Level", "category": "thought_level",
			"type": "select", "currentValue": "high", "options": [
				{"value": "high", "name": "High"}, {"value": "xhigh", "name": "Extra"}]},
	]))
	.expect("config");
	let pick = |category, wanted| {
		config_pick(&config, &category, wanted)
			.map(|(id, value, current)| (id.0.to_string(), value.0.to_string(), current))
	};
	let model = acp::SessionConfigOptionCategory::Model;
	let level = acp::SessionConfigOptionCategory::ThoughtLevel;
	let hit = |id: &str, value: &str, current| Some((id.to_owned(), value.to_owned(), current));
	assert_eq!(pick(model.clone(), "gemini 4 carbon"), hit("model", "gemini-4-carbon", false));
	assert_eq!(pick(model.clone(), "gemini-4-neon"), hit("model", "gemini-4-neon", true));
	// Its legacy list's id, which `--model` then sets.
	assert_eq!(pick(model, "gemini-4-neon-high"), None);
	assert_eq!(pick(level.clone(), "xhigh"), hit("thought_level", "xhigh", false));
	assert_eq!(pick(level.clone(), "extra"), hit("thought_level", "xhigh", false));
	assert_eq!(pick(level, "max"), None);
	assert_eq!(pick(acp::SessionConfigOptionCategory::Mode, "plan"), None);
}

#[test]
fn saved_antigravity_model_resolves_orchestrators_and_separate_effort() {
	let dir = tempfile::tempdir().expect("home");
	let folder = dir.path().join(".gemini/antigravity-cli");
	std::fs::create_dir_all(&folder).expect("settings folder");
	let path = folder.join("settings.json");
	std::fs::write(&path, r#"{"model":" Orchestrator (Neon) ","other":true}"#).expect("settings");
	let saved = crate::agy::default_model(dir.path()).expect("model");
	let config: Vec<acp::SessionConfigOption> = serde_json::from_value(json!([
		{"id":"model","name":"Model","category":"model","type":"select","currentValue":"neon",
		"options":[{"value":"neon","name":"Gemini Neon"},{"value":"orch","name":"Orchestrator (Neon)"}]},
		{"id":"level","name":"Effort","category":"thought_level","type":"select","currentValue":"low",
		"options":[{"value":"xhigh","name":"Extra"},{"value":"low","name":"Low"}]}
	]))
	.expect("options");
	let pick = |s: &str| saved_model(&config, None, s);
	assert!(
		matches!(pick(&saved), Some((crate::overlay::ModelChoice::Config(_, id), None)) if &*id.0 == "orch")
	);
	assert!(matches!(pick("Gemini Neon (XHigh)"), Some((_, Some(id))) if &*id.0 == "xhigh"));
	assert!(pick("Gemini Neon (Low)").is_none());
	assert!(pick("Retired").is_none());
	std::fs::write(path, "{").expect("incomplete settings");
	assert!(crate::agy::default_model(dir.path()).is_none());
}

#[test]
fn saved_antigravity_model_under_its_older_name_resolves_through_its_id() {
	// agy 1.6.1's `session/new`, trimmed. Its CLI still resolves names that
	// earlier versions saved, such as `Gemini 4 Neon (XHigh)`.
	let session = json!({
		"sessionId": "s",
		"models": {"currentModelId": "gemini-4-neon-high", "availableModels": [
			{"modelId": "gemini-4-neon-high", "name": "Gemini Neon (High)"},
			{"modelId": "gemini-4-neon-xhigh", "name": "Gemini Neon (XHigh)"},
			{"modelId": "gemini-4-carbon-high", "name": "Gemini Carbon (High)"}]},
		"configOptions": [
			{"id": "model", "name": "Model", "category": "model", "type": "select",
				"currentValue": "gemini-4-neon", "options": [
					{"value": "gemini-4-neon", "name": "Gemini Neon"},
					{"value": "gemini-4-carbon", "name": "Gemini Carbon"}]},
			{"id": "thought_level", "name": "Thinking Level", "category": "thought_level",
				"type": "select", "currentValue": "high", "options": [
					{"value": "high", "name": "High"}, {"value": "xhigh", "name": "Extra"}]}]
	});
	let legacy = legacy::Models::from_response(&session).expect("models state");
	let config: Vec<acp::SessionConfigOption> =
		serde_json::from_value(session["configOptions"].clone()).expect("options");
	let pick = |saved: &str| {
		saved_model(&config, Some(&legacy), saved).map(|(model, effort)| match model {
			crate::overlay::ModelChoice::Config(_, value) => {
				(value.0.to_string(), effort.map(|e| e.0.to_string()))
			},
			crate::overlay::ModelChoice::Legacy(id) => (id, None),
		})
	};
	assert_eq!(
		pick("Gemini 4 Neon (XHigh)"),
		Some(("gemini-4-neon".to_owned(), Some("xhigh".to_owned())))
	);
	assert!(pick("Gemini 4 Neon (High)").is_none(), "already the session's model");
	assert!(pick("Gemini 3 Pro (High)").is_none());
}

#[test]
fn legacy_models_match_by_id_then_name_and_show_by_name() {
	let models = legacy::Models::from_response(&json!({
		"sessionId": "s",
		"models": {
			"currentModelId": "gemini-2.5-pro",
			"availableModels": [
				{"modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"},
				{"modelId": "gemini-2.5-flash", "name": "Gemini 2.5 Flash"}
			]
		}
	}))
	.expect("models state");
	assert_eq!(legacy_current(&models), "Gemini 2.5 Pro");
	assert_eq!(
		legacy_find(&models, "gemini-2.5-flash").map(|m| m.id.as_str()),
		Some("gemini-2.5-flash")
	);
	assert_eq!(
		legacy_find(&models, "gemini 2.5 flash").map(|m| m.id.as_str()),
		Some("gemini-2.5-flash")
	);
	assert!(legacy_find(&models, "gpt-5").is_none());
}

#[test]
fn a_custom_agent_without_a_name_takes_the_advertised_one() {
	let agent = |name: &str, source: Source| stencil_acp::catalog::Agent {
		id: "my-agent".to_owned(),
		name: name.to_owned(),
		cli: None,
		cli_path: None,
		launch: Via::Command {
			program: "my-agent".to_owned(),
			args:    Vec::new(),
			env:     Vec::new(),
		},
		source,
		version: None,
		icon: stencil_acp::catalog::AgentIcon::None,
		installed: None,
		available: true,
		typed: false,
	};
	let info = acp::Implementation::new("fast-agent", "0.3").title("Fast Agent".to_owned());
	assert_eq!(
		advertised_name(&agent("my-agent", Source::Custom), &info).as_deref(),
		Some("Fast Agent")
	);
	assert_eq!(advertised_name(&agent("", Source::Custom), &info).as_deref(), Some("Fast Agent"));
	let untitled = acp::Implementation::new("fast-agent", "0.3");
	assert_eq!(
		advertised_name(&agent("", Source::Custom), &untitled).as_deref(),
		Some("fast-agent")
	);
	assert_eq!(advertised_name(&agent("Mine", Source::Custom), &info), None);
	assert_eq!(advertised_name(&agent("my-agent", Source::BuiltIn), &info), None);
}

#[test]
fn a_refused_steer_keeps_its_own_images() {
	let image = crate::composer::Attachment::new(vec![1, 2], "image/png".to_owned());
	let prompt = Queued { attachments: vec![image.clone()], ..queued("look") };
	let mut queue = vec![queued("later")];
	Steer { prompt, images: vec![None], media: Vec::new(), before: 0 }.requeue(&mut queue);
	assert_eq!(queue[0].attachments, [image]);
	assert!(queue[1].attachments.is_empty());
}

/// The reply that opens a TSP session.
const HELLO: &[u8] = b"\x1b_tsp;r;{\"r\":\"hello\",\"v\":1,\"credits\":2}\x1b\\";

/// A terminal that reads what the test queues, Tern's `hello` reply first,
/// and drops what the chat writes.
struct Scripted(flume::Receiver<Vec<u8>>);

impl tern_sdk::term::Terminal for Scripted {
	fn write(&mut self, _: &[u8]) -> io::Result<()> {
		Ok(())
	}

	fn read(&mut self, buf: &mut [u8], _: Option<Duration>) -> io::Result<Option<usize>> {
		let Ok(bytes) = self.0.try_recv() else {
			return Ok(None);
		};
		buf[..bytes.len()].copy_from_slice(&bytes);
		Ok(Some(bytes.len()))
	}
}

/// Set for this test binary rerun as the agent.
const SILENT_AGENT: &str = "TERN_ACPCHAT_SILENT_AGENT";

/// The agent the chat tests talk to: this binary rerun with
/// [`SILENT_AGENT`] reads what the chat sends until it closes and answers
/// nothing, the tests answering for it. Returns at once otherwise.
#[test]
fn silent_agent_main() {
	if std::env::var_os(SILENT_AGENT).is_some() {
		io::copy(&mut io::stdin().lock(), &mut io::sink()).expect("the chat's messages");
	}
}

/// The `omp.composer.fact` segments under `node`: their text and tooltip.
fn collect_facts(node: &Node<Msg>, out: &mut Vec<(String, Option<String>)>) {
	if node.props().get("role").and_then(Value::as_str) == Some("omp.composer.fact") {
		let mut text = String::new();
		collect_text(node, &mut text);
		let title = node
			.props()
			.get("title")
			.and_then(Value::as_str)
			.map(str::to_owned);
		out.push((text, title));
	}
	for child in node.child_nodes() {
		collect_facts(child, out);
	}
}

fn collect_text(node: &Node<Msg>, out: &mut String) {
	if let Some(text) = node.props().get("text").and_then(Value::as_str) {
		out.push_str(text);
	}
	if let Some(spans) = node.props().get("spans").and_then(Value::as_array) {
		for span in spans {
			if let Some(text) = span.get("t").and_then(Value::as_str) {
				out.push_str(text);
			}
		}
	}
	for child in node.child_nodes() {
		collect_text(child, out);
	}
}

/// A chat in session `s1` of a [`silent_agent_main`].
struct Chat {
	/// The chat.
	app:    App,
	/// Its TSP side.
	ui:     Ui,
	/// What the terminal reads next.
	input:  flume::Sender<Vec<u8>>,
	/// A wake for each message the chat sends or reads.
	wakes:  flume::Receiver<()>,
	/// Keeps the wakes coming.
	_watch: traffic::Watch,
	/// The chat's folder.
	_cwd:   tempfile::TempDir,
}

impl Chat {
	/// A chat with Antigravity, which steers its turn with another
	/// `session/prompt`.
	fn agy() -> Self {
		Self::with(json!({
			"protocolVersion": 1,
			"agentInfo": {"name": "Antigravity ACP Server", "version": "1.6.1"},
		}))
	}

	/// A chat with an agent that answered `initialize` with `init` and has
	/// session `s1` open.
	fn with(init: Value) -> Self {
		let mut chat = Self::opening();
		chat.app.agent.init = Some(serde_json::from_value(init).expect("an initialize answer"));
		chat.app.session.id = Some(acp::SessionId::new("s1"));
		chat
	}

	/// A chat after `initialize` answered `init` and its first session
	/// opened as `s1`. A `quota/status` request stays pending.
	fn opened(init: Value) -> Self {
		let mut chat = Self::opening();
		chat.app.answer(
			&mut chat.ui,
			Request {
				what:   Pending::Initialize,
				method: acp::AGENT_METHOD_NAMES.initialize,
				params: Value::Null,
			},
			Ok(init),
		);
		assert_eq!(chat.sent(1), ["session/new"]);
		chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s1"})));
		chat
	}

	/// A chat connected to its scripted agent, before `initialize` answered
	/// and before a session opened.
	fn opening() -> Self {
		let cwd = tempfile::tempdir().expect("cwd");
		let dir = cwd.path();
		let exe = std::env::current_exe().expect("this test binary");
		let agent = stencil_acp::catalog::Agent {
			id:        "agy".to_owned(),
			name:      "Antigravity".to_owned(),
			cli:       None,
			cli_path:  None,
			launch:    Via::Command {
				program: exe.to_str().expect("a UTF-8 path").to_owned(),
				args:    ["--exact", "app::tests::silent_agent_main", "--nocapture"]
					.map(str::to_owned)
					.to_vec(),
				env:     vec![(SILENT_AGENT.to_owned(), "1".to_owned())],
			},
			source:    Source::BuiltIn,
			version:   None,
			icon:      stencil_acp::catalog::AgentIcon::None,
			installed: None,
			available: true,
			typed:     false,
		};
		let spec = stencil_acp::launch::spec(
			&agent,
			&stencil_acp::Dirs { agents: dir.join("agents"), cache: dir.join("cache") },
			std::ffi::OsStr::new(""),
		)
		.expect("the silent agent");
		let launch = Launch {
			agent,
			agents: Vec::new(),
			omp: false,
			cwd: dir.to_owned(),
			start: crate::Start::New,
			model: None,
			effort: None,
			mode: None,
			prompt: None,
			dirs: stencil_acp::Dirs { agents: dir.join("agents"), cache: dir.join("cache") },
			path: std::ffi::OsString::new(),
			fork: None,
			block_of: None,
			chats: None,
			tern_version: "1.0.0".to_owned(),
			exe: None,
			mcp_servers: Vec::new(),
			add_dirs: Vec::new(),
			show_thinking: false,
			host_tools: false,
			state_dir: dir.join("state"),
			forward: crate::Forward::default(),
			alone: None,
			member: false,
		};
		let (input, typed) = flume::unbounded();
		input.send(HELLO.to_vec()).expect("the terminal");
		let mut tern = Session::with_terminal(Scripted(typed), Options::new().record(None))
			.expect("the handshake")
			.expect("a TSP session");
		let sf = tern
			.open(SurfaceOptions::inline().id(SURFACE))
			.expect("the surface");
		let mut ui = Ui { tern, sf, focus: None };
		let mut app = App::new(launch, Options::new().record(None), &mut ui);
		let (woke, wakes) = flume::unbounded();
		let client =
			Client::spawn(spec.command(dir), dir.to_owned(), Wake::Channel(woke)).expect("the agent");
		let watch = client.watch_traffic();
		app.agent.client = Some(client);
		Self { app, ui, input, wakes, _watch: watch, _cwd: cwd }
	}

	/// The user runs `act` with `value` on node `id`, as Tern reports it.
	fn act(&mut self, id: &str, act: &str, value: Value) {
		self.app.render(&mut self.ui);
		let event = json!({"ev": "action", "sf": SURFACE, "id": id, "act": act, "value": value});
		let bytes = format!("\x1b_tsp;e;{event}\x1b\\").into_bytes();
		self.input.send(bytes).expect("the terminal");
		let input = self
			.ui
			.tern
			.next(Some(Duration::ZERO))
			.expect("reading the terminal")
			.expect("the action");
		assert!(matches!(input, tern_sdk::Input::Msg(..)), "nothing on {id} takes {act}");
		self.app.input(&mut self.ui, input);
	}

	/// The user presses `keys` (see [`chord`]).
	fn press(&mut self, keys: &str) {
		self
			.app
			.input(&mut self.ui, tern_sdk::Input::Key(chord(keys)));
	}

	/// The agent exits on its own.
	fn exit(&mut self) {
		self
			.app
			.event(&mut self.ui, Event::Closed { status: None, stderr: Vec::new() });
	}

	/// The user picks `dir` from the composer bar's folder chip.
	fn pick_folder(&mut self, dir: &Path) {
		self.act("dock.composer.editor", "session.move", json!(dir));
	}

	/// Submits `text` from the composer as `delivery`.
	fn submit(&mut self, text: &str, delivery: Delivery) {
		self.app.submit(&mut self.ui, text, delivery);
	}

	/// The agent answers the one request in flight `picks` chooses with
	/// `result`.
	fn reply(&mut self, picks: impl Fn(&Pending) -> bool, result: Result<Value, RpcError>) {
		let ids = self.app.requests.ids(picks);
		assert_eq!(ids.len(), 1, "requests in flight");
		let request = self.app.requests.answered(ids[0]).expect("in flight");
		self.app.answer(&mut self.ui, request, result);
	}

	/// The agent answers the prompt sent as `text` (`None`: the steer) with
	/// `result`.
	fn answer(&mut self, text: Option<&str>, result: Result<Value, RpcError>) {
		self.reply(|p| matches!(p, Pending::Prompt(t) if t.as_deref() == text), result);
	}

	/// The agent streams `text` into its reply.
	fn stream(&mut self, text: &str) {
		self.stream_in("s1", text);
	}

	fn stream_in(&mut self, session: &str, text: &str) {
		let update = serde_json::from_value(json!({
			"sessionUpdate": "agent_message_chunk",
			"content": {"type": "text", "text": text},
		}))
		.expect("a reply chunk");
		let note = acp::SessionNotification::new(acp::SessionId::new(session.to_owned()), update);
		self.app.event(&mut self.ui, Event::Update(note));
	}

	/// The user signs in from the sheet the chat opened.
	fn sign_in(&mut self) {
		assert!(self.app.overlays.contains(auth::KEY), "the sign-in sheet is open");
		let request = Request {
			what:   Pending::Authenticate,
			method: acp::AGENT_METHOD_NAMES.authenticate,
			params: Value::Null,
		};
		self.app.answer(&mut self.ui, request, Ok(json!({})));
	}

	/// The messages sent to the agent, once `done` says enough went out.
	fn wire_until(&self, done: impl Fn(&[Value]) -> bool) -> Vec<Value> {
		let client = self.app.agent.client.as_ref().expect("the agent");
		let deadline = Instant::now() + Duration::from_secs(30);
		loop {
			let sent: Vec<Value> = client
				.traffic_since(0)
				.0
				.into_iter()
				.filter(|m| m.direction == traffic::Direction::Out)
				.map(|m| serde_json::from_str(&m.json).expect("a JSON message"))
				.collect();
			if done(&sent) {
				return sent;
			}
			let left = deadline.saturating_duration_since(Instant::now());
			assert!(self.wakes.recv_timeout(left).is_ok(), "only {sent:?} went out");
		}
	}

	/// The methods sent to the agent, once `count` went out.
	fn sent(&self, count: usize) -> Vec<String> {
		self
			.wire(count)
			.iter()
			.map(|m| m["method"].as_str().expect("a method").to_owned())
			.collect()
	}

	/// The messages sent to the agent, once `count` went out.
	fn wire(&self, count: usize) -> Vec<Value> {
		self.wire_until(|sent| sent.len() >= count)
	}

	/// The dock's limit facts: each fact's text and tooltip.
	fn limit_facts(&self) -> Vec<(String, Option<String>)> {
		let cx = Dock {
			composer:    &self.app.draft.composer,
			placeholder: "".into(),
			sendable:    true,
			readonly:    false,
			busy:        None,
			queued:      &[],
			steering:    None,
			account:     None,
			transcript:  &self.app.transcript,
			limits:      self.app.limits(),
			tray:        false,
			child:       None,
			now:         10_000,
			model:       "Model",
			effort:      None,
			mode:        self.app.unusual_mode(),
			team:        false,
			colab:       None,
			context:     None,
			cost:        None,
			ghost:       "",
			folded:      false,
		};
		let mut facts = Vec::new();
		for node in dock::nodes(&cx, None) {
			collect_facts(&node, &mut facts);
		}
		facts
	}

	/// The texts of the prompts sent to the agent, once `count` went out.
	fn prompted(&self, count: usize) -> Vec<String> {
		let texts = |sent: &[Value]| -> Vec<String> {
			sent
				.iter()
				.filter(|m| m["method"] == "session/prompt")
				.map(|m| {
					m["params"]["prompt"][0]["text"]
						.as_str()
						.expect("a text")
						.to_owned()
				})
				.collect()
		};
		texts(&self.wire_until(|sent| texts(sent).len() >= count))
	}

	/// Whether the agent's replies show `text`.
	fn says(&self, text: &str) -> bool {
		self.app.transcript.items().iter().any(|item| {
			let Entry::Turn(turn) = &item.entry else {
				return false;
			};
			turn
				.blocks
				.iter()
				.any(|block| matches!(block, Block::Text(said, _) if said.contains(text)))
		})
	}

	/// The user cards in the transcript.
	fn cards(&self) -> usize {
		self
			.app
			.transcript
			.items()
			.iter()
			.filter(|item| matches!(item.entry, Entry::User(_)))
			.count()
	}
}

#[test]
fn antigravity_turns_take_a_second_prompt_and_end_with_its_answer() {
	let end_turn = || Ok(json!({"stopReason": "end_turn"}));
	let mut chat = Chat::agy();
	chat.submit("A", Delivery::Interrupt);
	chat.submit("later", Delivery::FollowUp);
	// Enter steers the running turn with another prompt; nothing stops it.
	chat.submit("B", Delivery::Interrupt);
	assert_eq!(chat.sent(2), ["session/prompt", "session/prompt"]);
	// The agent answers the first prompt at once and works on.
	chat.answer(Some("A"), end_turn());
	assert!(chat.app.prompts.turn.is_some());
	assert_eq!(texts(&chat.app.prompts.queue), ["later"]);
	// The steer's answer ends the turn, and the follow-up goes.
	chat.answer(None, end_turn());
	assert!(chat.app.prompts.queue.is_empty());
	assert_eq!(chat.sent(3), ["session/prompt", "session/prompt", "session/prompt"]);
	chat.answer(Some("later"), end_turn());
	assert!(chat.app.prompts.turn.is_none());
}

#[test]
fn a_team_member_reads_up_once_after_each_compaction() {
	let read_up = |text: &String| text.contains("`tern team`") && text.contains("`git diff`");
	let compacts = |chat: &mut Chat, id: &str| {
		let update = json!({
			"sessionUpdate": "compaction_update", "compactionId": id, "status": "completed",
		});
		let update = serde_json::from_value(update).expect("a compaction");
		let note = acp::SessionNotification::new(acp::SessionId::new("s1"), update);
		chat.app.event(&mut chat.ui, Event::Update(note));
	};
	let mut chat = Chat::agy();
	chat.submit("paint it", Delivery::Interrupt);
	compacts(&mut chat, "c0");
	chat.app.launch.member = true;
	compacts(&mut chat, "c1");
	compacts(&mut chat, "c1");
	chat.submit("and the door", Delivery::Interrupt);
	let told: Vec<bool> = chat.prompted(3).iter().map(read_up).collect();
	assert_eq!(told, [false, true, false], "into the running turn, a member alone");

	// One that takes nothing into its turn hears it with the next prompt.
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.app.launch.member = true;
	chat.submit("paint it", Delivery::Interrupt);
	compacts(&mut chat, "c1");
	chat.answer(Some("paint it"), Ok(json!({"stopReason": "end_turn"})));
	chat.submit("and the door", Delivery::Interrupt);
	chat.answer(Some("and the door"), Ok(json!({"stopReason": "end_turn"})));
	chat.submit("and the roof", Delivery::Interrupt);
	let told: Vec<bool> = chat
		.wire(3)
		.iter()
		.map(|m| read_up(&m["params"]["prompt"].to_string()))
		.collect();
	assert_eq!(told, [false, true, false]);
}

#[test]
fn ticked_modes_go_with_every_prompt_but_the_agents_commands() {
	let mut chat = Chat::agy();
	chat.app.prompts.team = true;
	chat.app.prompts.colab = Some(true);
	chat.app.transcript.session.commands = vec![acp::AvailableCommand::new("apps/web:deploy", "")];
	let prompts = [
		("fix it", true),
		// A dropped screenshot types its path ahead of the words.
		("/var/folders/n6/T/Screenshot\\ 1.png\n\nfix it", true),
		("/compact", false),
		("/seo:audit a/b", false),
		("/apps/web:deploy now", false),
	];
	for (text, _) in prompts {
		chat.submit(text, Delivery::Interrupt);
	}
	let told: Vec<bool> = chat
		.wire(prompts.len())
		.iter()
		.map(|m| {
			let sent = m["params"]["prompt"].to_string();
			let modes = ["<tern-team-mode>", "<tern-colab-mode>"].map(|tag| sent.contains(tag));
			assert_eq!(modes[0], modes[1], "{sent}");
			modes[0]
		})
		.collect();
	assert_eq!(told, prompts.map(|(_, told)| told));
}

#[test]
fn a_steer_refused_for_a_sign_in_keeps_the_reply_and_asks_once_the_turn_settles() {
	let auth = || Err(RpcError::new(RpcError::AUTH_REQUIRED, "Authentication required"));
	let end_turn = || Ok(json!({"stopReason": "end_turn"}));
	let errors = |chat: &Chat| {
		let items = chat.app.transcript.items();
		items
			.iter()
			.filter(|item| matches!(item.entry, Entry::Notice { tone: Tone::Error, .. }))
			.count()
	};
	let mut chat = Chat::agy();
	chat.submit("A", Delivery::Interrupt);
	chat.stream("A's reply");
	chat.submit("B", Delivery::Interrupt);
	chat.submit("later", Delivery::FollowUp);
	// Refused while the first prompt runs: the turn and its reply stay, the
	// refusal shows as an error, and sign-in waits for the turn.
	chat.answer(None, auth());
	assert!(chat.app.prompts.turn.is_some());
	assert!(chat.says("A's reply"));
	assert_eq!(chat.cards(), 2);
	assert_eq!(errors(&chat), 1);
	assert!(!chat.app.overlays.contains(auth::KEY));
	// The turn settles: sign-in is asked for, and the follow-up waits for it.
	chat.answer(Some("A"), end_turn());
	assert!(chat.app.overlays.contains(auth::KEY));
	assert!(!chat.app.prompting());
	assert_eq!(texts(&chat.app.prompts.queue), ["later"]);
	chat.sign_in();
	assert!(chat.app.prompts.queue.is_empty());
	chat.answer(Some("later"), end_turn());

	// Refused once the first prompt was answered: the turn ends with its
	// reply, and sign-in is asked for at once.
	chat.submit("C", Delivery::Interrupt);
	chat.stream("C's reply");
	chat.submit("D", Delivery::Interrupt);
	chat.answer(Some("C"), end_turn());
	chat.answer(None, auth());
	assert!(chat.app.prompts.turn.is_none());
	assert!(chat.says("C's reply"));
	chat.sign_in();

	// The turn's own prompt refused is taken back and goes again once signed
	// in; no steer does.
	chat.submit("E", Delivery::Interrupt);
	chat.answer(Some("E"), auth());
	chat.sign_in();
	assert_eq!(chat.prompted(7), ["A", "B", "later", "C", "D", "E", "E"]);
}

/// agy 1.6.1's `session/new` answer, trimmed: Gemini Neon at thinking level
/// high.
fn agy_session() -> Value {
	json!({
		"sessionId": "s1",
		"models": {"currentModelId": "gemini-4-neon-high", "availableModels": [
			{"modelId": "gemini-4-neon-high", "name": "Gemini Neon (High)"},
			{"modelId": "gemini-4-neon-xhigh", "name": "Gemini Neon (XHigh)"}]},
		"configOptions": [
			{"id": "model", "name": "Model", "category": "model", "type": "select",
				"currentValue": "gemini-4-neon", "options": [
					{"value": "gemini-4-neon", "name": "Gemini Neon"}]},
			{"id": "thought_level", "name": "Thinking Level", "category": "thought_level",
				"type": "select", "currentValue": "high", "options": [
					{"value": "high", "name": "High"}, {"value": "xhigh", "name": "Extra"}]}]
	})
}

#[test]
fn a_saved_antigravity_model_lands_before_the_launch_prompt() {
	let session = agy_session();
	let config: Vec<acp::SessionConfigOption> =
		serde_json::from_value(session["configOptions"].clone()).expect("options");
	let answered = || Ok(json!({"configOptions": session["configOptions"]}));
	let mut chat = Chat::agy();
	chat.app.launch.prompt = Some("hi".to_owned());
	chat.app.session.legacy = legacy::Models::from_response(&session);
	let id = acp::SessionId::new("s1");
	chat
		.app
		.adopt(&mut chat.ui, id, None, Some(config), Some("Gemini 4 Neon (XHigh)"));
	// The model goes first, and the prompt waits for it and for the thinking
	// level, which only goes once the model is set.
	assert_eq!(chat.sent(1), ["session/set_config_option"]);
	assert_eq!(texts(&chat.app.prompts.queue), ["hi"]);
	chat.reply(|p| matches!(p, Pending::SetConfig { .. }), answered());
	let level = &chat.wire(2)[1]["params"];
	assert_eq!((&level["configId"], &level["value"]), (&json!("thought_level"), &json!("xhigh")));
	assert_eq!(texts(&chat.app.prompts.queue), ["hi"]);
	chat.reply(|p| matches!(p, Pending::SetConfig { .. }), answered());
	assert_eq!(chat.prompted(1), ["hi"]);
	assert_eq!(chat.sent(3), [
		"session/set_config_option",
		"session/set_config_option",
		"session/prompt"
	]);
}

#[test]
fn a_launch_effort_waits_until_the_agent_has_the_launch_model() {
	let config = |model: &str, level: &str| {
		json!([
			{"id": "model", "name": "Model", "category": "model", "type": "select",
				"currentValue": model, "options": [
					{"value": "gemini-4-neon", "name": "Gemini Neon"},
					{"value": "gemini-helium", "name": "Gemini Helium"}]},
			{"id": "thought_level", "name": "Thinking Level", "category": "thought_level",
				"type": "select", "currentValue": level, "options": [
					{"value": "low", "name": "Low"}, {"value": "high", "name": "High"}]}])
	};
	let set = |p: &Pending| matches!(p, Pending::SetConfig { .. });
	let mut chat = Chat::agy();
	chat.app.launch.model = Some("gemini-helium".to_owned());
	chat.app.launch.effort = Some("low".to_owned());
	let options = serde_json::from_value(config("gemini-4-neon", "high")).expect("options");
	let id = acp::SessionId::new("s1");
	// The model the CLI has saved is not even asked for.
	chat
		.app
		.adopt(&mut chat.ui, id, None, Some(options), Some("Gemini Neon"));
	assert_eq!(chat.app.requests.ids(set).len(), 1, "one change at a time");
	assert_eq!(chat.wire(1)[0]["params"]["value"], "gemini-helium");
	chat.reply(set, Ok(json!({"configOptions": config("gemini-helium", "high")})));
	let level = &chat.wire(2)[1]["params"];
	assert_eq!((&level["configId"], &level["value"]), (&json!("thought_level"), &json!("low")));
}

#[test]
fn only_antigravity_takes_a_model_name_for_the_id_it_spells() {
	let mut agy = Chat::agy();
	agy.app.session.legacy = legacy::Models::from_response(&agy_session());
	agy.app.apply_model("Gemini 4 Neon (XHigh)", None);
	assert_eq!(agy.wire(1)[0]["params"]["modelId"], "gemini-4-neon-xhigh");
	// Grok lists `grok-4` as `Grok 4`: `grok/4` names neither.
	let mut grok = Chat::agy();
	grok.app.launch.agent.id = "grok".to_owned();
	grok.app.session.legacy = legacy::Models::from_response(&json!({"sessionId": "s1", "models": {
		"currentModelId": "grok-3", "availableModels": [
			{"modelId": "grok-3", "name": "Grok 3"}, {"modelId": "grok-4", "name": "Grok 4"}]}}));
	grok.app.apply_model("grok/4", None);
	assert!(grok.app.requests.ids(|_| true).is_empty(), "no model change");
	let warned = grok.app.transcript.items().iter().any(|item| {
		matches!(&item.entry, Entry::Notice { tone: Tone::Warning, text, .. } if text.contains("grok/4"))
	});
	assert!(warned);
}

#[test]
fn own_tools_turn_off_fs_and_terminals() {
	let host = params(&client_caps(true));
	assert_eq!(host["fs"], json!({"readTextFile": true, "writeTextFile": true}));
	assert_eq!(host["terminal"], json!(true));
	assert_eq!(host["_meta"], json!({"terminal_output": true, "terminal-auth": true}));
	assert_eq!(host["plan"], json!({}));
	assert_eq!(host["subagents"], json!({}));
	let own = params(&client_caps(false));
	assert_eq!(own["fs"], json!({"readTextFile": false, "writeTextFile": false}));
	assert_eq!(own["terminal"], json!(false));
	assert_eq!(own["_meta"], json!({"terminal-auth": true}));
	assert_eq!(own["plan"], json!({}));
}

#[test]
fn claudes_thinking_follows_max_thinking_tokens() {
	let adaptive = json!({"type": "adaptive", "display": "summarized"});
	assert_eq!(thinking(None), Some(adaptive.clone()));
	assert_eq!(
		thinking(Some("8000")),
		Some(json!({"type": "enabled", "budgetTokens": 8000, "display": "summarized"}))
	);
	assert_eq!(thinking(Some("0")), None);
	assert_eq!(thinking(Some("lots")), Some(adaptive.clone()));
	let meta = thinking_meta(adaptive.clone());
	assert_eq!(
		Value::Object(meta.clone()),
		json!({"claudeCode": {"options": {"thinking": adaptive}}})
	);
	// A fork point rides along with it.
	let fork = ext::fork_meta("msg_1", Some("sha256:ab"), Some(2));
	let both = merge_meta(Some(meta), fork);
	assert!(both.contains_key("claudeCode"));
	assert_eq!(both["jetbrains"]["air"]["fork"]["messageId"], json!("msg_1"));
	assert_eq!(merge_meta(None, acp::Meta::new()), acp::Meta::new());
	// Flags typed with `claude` sit beside the thinking, not over it.
	let Value::Object(typed) = json!({"claudeCode": {"options": {"extraArgs": {"bare": null}}}})
	else {
		unreachable!("an object");
	};
	let both = merge_meta(Some(both), typed);
	assert_eq!(
		both["claudeCode"],
		json!({"options": {"thinking": adaptive, "extraArgs": {"bare": null}}})
	);
}

#[test]
fn claude_is_told_to_ask_in_a_sheet_beside_the_users_own_system_prompt() {
	let told = |prompt: Value| {
		let mut meta = acp::Meta::new();
		meta.insert("systemPrompt".to_owned(), prompt);
		with_ask_note(meta)
			.remove("systemPrompt")
			.expect("a prompt")
	};
	let note = with_ask_note(acp::Meta::new())["systemPrompt"]["append"].clone();
	let note = note.as_str().expect("a note");
	assert!(note.contains("AskUserQuestion"));
	assert_eq!(
		told(json!({"append": "Be terse.", "excludeDynamicSections": true})),
		json!({"append": format!("Be terse.\n\n{note}"), "excludeDynamicSections": true})
	);
	assert_eq!(told(json!("You review.")), json!("You review."), "a replaced prompt stays");
}

#[test]
fn refusal_auth_methods_merge_by_id_not_name() {
	let method = |id: &str, name: &str| {
		acp::AuthMethod::Agent(acp::AuthMethodAgent::new(id.to_owned(), name.to_owned()))
	};
	let mut methods = vec![method("oauth", "Sign in")];
	merge_methods(&mut methods, vec![
		method("oauth", "Sign in with a browser"),
		method("api-key", "Sign in"),
	]);
	let ids: Vec<&str> = methods.iter().map(|m| &*m.id().0).collect();
	assert_eq!(ids, ["oauth", "api-key"]);
	assert_eq!(methods[0], method("oauth", "Sign in"));
}

#[test]
fn qwen_turn_events_belong_to_their_session() {
	let open = acp::SessionId::new("s1");
	let ours = json!({"sessionId": "s1", "source": "goal"});
	let theirs = json!({"sessionId": "s2", "source": "goal"});
	let unnamed = json!({"source": "goal"});
	assert!(turn_is_ours(&ours, Some(&open)));
	assert!(!turn_is_ours(&theirs, Some(&open)));
	assert!(!turn_is_ours(&ours, None));
	assert!(turn_is_ours(&unnamed, Some(&open)));
}

#[test]
fn turns_settle_the_program_status() {
	let done = settled_of(&End::Response(json!({"stopReason": "end_turn"})));
	assert_eq!(done, (osc::State::Done, None));
	let stopped = settled_of(&End::Response(json!({"stopReason": "cancelled"})));
	assert_eq!(stopped, (osc::State::Idle, None));
	let failed = settled_of(&End::Failed { code: -32603, message: "quota".to_owned() });
	assert_eq!(failed, (osc::State::Error, Some("quota".to_owned())));
	assert_eq!(settled_of(&End::Interrupted), (osc::State::Idle, None));

	// Nothing happened yet: nothing to report.
	assert_eq!(run_status(None, false, None), None);
	assert_eq!(run_status(None, true, None), Some((osc::State::Working, None, None)));
	// A sheet blocks over a running turn; answered, the turn works on.
	let blocked = run_status(Some((osc::Kind::Permission, "npm test")), true, Some(&done));
	assert_eq!(blocked, Some((osc::State::Blocked, Some(osc::Kind::Permission), Some("npm test"))));
	assert_eq!(run_status(None, true, Some(&done)), Some((osc::State::Working, None, None)));
	assert_eq!(run_status(None, false, Some(&done)), Some((osc::State::Done, None, None)));
	assert_eq!(
		run_status(None, false, Some(&failed)),
		Some((osc::State::Error, None, Some("quota")))
	);
}

#[test]
fn sessions_from_elsewhere_open_in_their_own_folder() {
	let here = Path::new("/work/app");
	let launch = vec![PathBuf::from("/work/shared")];
	let theirs = vec![PathBuf::from("/work/lib-extra")];
	assert_eq!(place_of(here, &launch, Some(Path::new("/work/lib")), &theirs), Place {
		cwd:      PathBuf::from("/work/lib"),
		add_dirs: theirs.clone(),
	});
	assert_eq!(place_of(here, &launch, Some(here), &theirs), Place {
		cwd:      here.to_path_buf(),
		add_dirs: vec![PathBuf::from("/work/shared"), PathBuf::from("/work/lib-extra")],
	});
	assert_eq!(place_of(here, &launch, None, &launch), Place {
		cwd:      here.to_path_buf(),
		add_dirs: launch.clone(),
	});
}

#[test]
fn the_folder_chip_reopens_the_session_there_and_the_chat_follows_once_it_opens() {
	let load = |p: &Pending| matches!(p, Pending::Load(_));
	let mut chat =
		Chat::with(json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}));
	let here = chat.app.launch.cwd.clone();
	let (there, elsewhere) = (here.join("there"), here.join("elsewhere"));
	chat.submit("hello", Delivery::Interrupt);
	chat.answer(Some("hello"), Ok(json!({"stopReason": "end_turn"})));
	chat.pick_folder(&there);
	let sent = chat.wire(2);
	assert_eq!(sent[1]["method"], "session/load");
	assert_eq!(sent[1]["params"]["sessionId"], "s1");
	assert_eq!(sent[1]["params"]["cwd"], json!(there));
	assert_eq!(chat.app.launch.cwd, here);
	// Refused: the conversation comes back and the chat stays.
	chat.reply(load, Err(RpcError::new(-32603, "no such folder")));
	assert_eq!(chat.app.launch.cwd, here);
	assert_eq!(chat.cards(), 1);
	// Another pick waits for the session opening, which decides the folder.
	chat.pick_folder(&there);
	chat.pick_folder(&elsewhere);
	chat.reply(load, Ok(json!({})));
	assert_eq!(chat.app.launch.cwd, there);
	assert_eq!(chat.wire(3)[2]["params"]["cwd"], json!(there));
}

#[test]
fn a_malformed_load_discards_the_partial_replay_and_keeps_the_original_chat() {
	let mut chat =
		Chat::with(json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}));
	chat.submit("hello", Delivery::Interrupt);
	chat.stream("original");
	chat.answer(Some("hello"), Ok(json!({"stopReason": "end_turn"})));
	chat.app.reopen(acp::SessionId::new("s2"));
	chat.stream_in("s2", "partial replay");
	assert!(chat.says("partial replay"));
	chat.reply(|p| matches!(p, Pending::Load(_)), Ok(json!(true)));
	chat.stream_in("s2", "late chunk");
	assert!(chat.says("original"));
	assert!(!chat.says("partial replay") && !chat.says("late chunk"));
	chat.submit("continue", Delivery::Interrupt);
	assert_eq!(chat.wire(3)[2]["params"]["sessionId"], "s1");
}

#[test]
fn a_malformed_resume_at_startup_falls_back_to_a_new_session() {
	let mut chat = Chat::with(json!({
		"protocolVersion": 1, "agentCapabilities": {"sessionCapabilities": {"resume": {}}}
	}));
	chat.app.session.id = None;
	chat.app.reopen(acp::SessionId::new("saved"));
	chat.reply(|p| matches!(p, Pending::Resume(_)), Ok(json!(true)));
	assert_eq!(chat.sent(2), ["session/resume", "session/new"]);
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "fresh"})));
	chat.submit("hello", Delivery::Interrupt);
	assert_eq!(chat.wire(3)[2]["params"]["sessionId"], "fresh");
}

#[test]
fn a_superseded_load_cannot_steal_the_next_prompt_or_undo_a_newer_replay() {
	for cancelled in [false, true] {
		let mut chat =
			Chat::with(json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}));
		chat.app.reopen(acp::SessionId::new("s2"));
		let id = chat.wire(1)[0]["id"].as_u64().expect("load id");
		if cancelled {
			// Esc already withdrew this load; switching must not cancel it twice.
			chat.app.abandon(|p| matches!(p, Pending::Load(_)));
		}
		chat.app.reopen(acp::SessionId::new("s3"));
		chat.stream_in("s3", "latest replay");
		if cancelled {
			let result = Err(RpcError::new(-32800, "cancelled"));
			chat.app.event(&mut chat.ui, Event::Answer { id, result });
		}
		let latest = acp::SessionId::new("s3");
		chat.reply(|p| matches!(p, Pending::Load(s) if *s == latest), Ok(Value::Null));
		if !cancelled {
			chat
				.app
				.event(&mut chat.ui, Event::Answer { id, result: Ok(json!({})) });
		}
		assert!(chat.says("latest replay"));
		chat.submit("continue", Delivery::Interrupt);
		let sent = chat.wire_until(|sent| sent.iter().any(|m| m["method"] == "session/prompt"));
		let cancelled_ids: Vec<_> = sent
			.iter()
			.filter(|m| m["method"] == "$/cancel_request")
			.map(|m| &m["params"]["requestId"])
			.collect();
		assert_eq!(cancelled_ids, [&json!(id)]);
		let prompt = sent
			.iter()
			.find(|m| m["method"] == "session/prompt")
			.unwrap();
		assert_eq!(prompt["params"]["sessionId"], "s3");
	}
}

#[test]
fn a_new_session_stands_in_for_one_the_agent_cant_reopen_once_it_opens() {
	let new = |p: &Pending| matches!(p, Pending::New(..));
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	let here = chat.app.launch.cwd.clone();
	let there = here.join("there");
	chat.pick_folder(&there);
	let sent = chat.wire(1);
	assert_eq!(sent[0]["method"], "session/new");
	assert_eq!(sent[0]["params"]["cwd"], json!(there));
	// Refused: the chat and its session stay.
	chat.reply(new, Err(RpcError::new(-32603, "no such folder")));
	assert_eq!(chat.app.launch.cwd, here);
	assert_eq!(chat.app.session.id, Some(acp::SessionId::new("s1")));
	// Opened: the chat follows it and says why the conversation stayed.
	chat.pick_folder(&there);
	chat.reply(new, Ok(json!({"sessionId": "s2"})));
	assert_eq!(chat.app.launch.cwd, there);
	assert_eq!(chat.app.session.id, Some(acp::SessionId::new("s2")));
	let warned = chat
		.app
		.transcript
		.items()
		.iter()
		.any(|item| matches!(item.entry, Entry::Notice { tone: Tone::Warning, .. }));
	assert!(warned);
}

/// A plan quota snapshot with the 5-hour and weekly windows used at
/// `five_hour` and `seven_day` percent.
fn quota_snapshot(five_hour: u64, seven_day: u64) -> Value {
	json!({ "pools": [
		{ "poolId": "plan", "label": "Plan usage", "meters": [
			{ "meterId": "five_hour", "label": "5-hour limit", "usedPercent": five_hour,
				"window": "PT5H", "status": "ok", "resetsAt": "2035-01-15T14:00:00Z" },
			{ "meterId": "seven_day", "label": "Weekly limit", "usedPercent": seven_day,
				"window": "P7D", "status": "ok", "resetsAt": "2035-01-20T14:00:00Z" },
		] },
	] })
}

/// The reset tooltip `dock` shows for the RFC 3339 time `at`.
fn reset_title(at: &str) -> String {
	let at = at
		.parse::<jiff::Timestamp>()
		.expect("a timestamp")
		.as_second();
	let time = jiff::Timestamp::from_second(at)
		.expect("a timestamp")
		.to_zoned(jiff::tz::TimeZone::system())
		.strftime("%a %H:%M")
		.to_string();
	stencil_i18n::tr!("view_dock.resets_at", time = time)
}

#[test]
fn a_quota_capable_session_open_shows_plan_usage_before_the_first_prompt() {
	let mut chat = Chat::opened(json!({
		"protocolVersion": 1,
		"agentCapabilities": {"quota": {}},
	}));
	assert_eq!(chat.sent(2), ["session/new", "quota/status"]);
	chat.reply(|p| matches!(p, Pending::QuotaStatus), Ok(quota_snapshot(41, 12)));
	let facts = chat.limit_facts();
	assert_eq!(facts.len(), 1, "the window nearest its limit");
	assert_eq!(facts[0].0, "5h 41%");
	let [day, week] = ["2035-01-15T14:00:00Z", "2035-01-20T14:00:00Z"].map(reset_title);
	let all = format!("5h 41% · {day}\n7d 12% · {week}");
	assert_eq!(facts[0].1.as_deref(), Some(all.as_str()));
	assert_eq!(chat.cards(), 0, "before the first prompt");

	// A legacy rate-limit event no longer replaces the snapshot's figures.
	let update: acp::SessionUpdate = serde_json::from_value(json!({
		"sessionUpdate": "usage_update", "used": 1, "size": 2,
		"_meta": {"_claude/rateLimit": {
			"status": "allowed", "rateLimitType": "five_hour", "utilization": 0.9
		}},
	}))
	.expect("valid update");
	let note = acp::SessionNotification::new(acp::SessionId::new("s1"), update);
	chat.app.event(&mut chat.ui, Event::Update(note));
	assert_eq!(
		chat
			.app
			.transcript
			.session
			.limits
			.five_hour
			.as_ref()
			.and_then(|l| l.utilization),
		Some(0.9)
	);
	assert_eq!(chat.limit_facts()[0].0, "5h 41%");
}

#[test]
fn a_session_open_without_quota_capability_keeps_rate_limits() {
	let mut chat = Chat::opened(json!({"protocolVersion": 1}));
	assert!(
		chat
			.app
			.requests
			.ids(|p| matches!(p, Pending::QuotaStatus))
			.is_empty()
	);
	assert_eq!(chat.sent(1), ["session/new"]);
	assert!(chat.limit_facts().is_empty());

	let update: acp::SessionUpdate = serde_json::from_value(json!({
		"sessionUpdate": "usage_update", "used": 1, "size": 2,
		"_meta": {"_claude/rateLimit": {
			"status": "allowed", "rateLimitType": "five_hour", "utilization": 0.5
		}},
	}))
	.expect("valid update");
	let note = acp::SessionNotification::new(acp::SessionId::new("s1"), update);
	chat.app.event(&mut chat.ui, Event::Update(note));
	let facts = chat.limit_facts();
	assert_eq!(facts.len(), 1);
	assert_eq!(facts[0].0, "5h 50%");
	assert_eq!(facts[0].1.as_deref(), Some("5h 50%\n7d N/A"));
}

#[test]
fn a_refused_session_load_keeps_the_quota_snapshot_until_the_connection_ends() {
	let mut chat = Chat::opened(json!({
		"protocolVersion": 1,
		"agentCapabilities": {"quota": {}, "loadSession": true},
	}));
	assert_eq!(chat.sent(2), ["session/new", "quota/status"]);
	chat.reply(|p| matches!(p, Pending::QuotaStatus), Ok(quota_snapshot(41, 12)));
	let there = chat.app.launch.cwd.join("there");
	chat.pick_folder(&there);
	assert_eq!(chat.wire(3)[2]["method"], "session/load");

	let pushed = QuotaStatus::parse(&quota_snapshot(55, 20)).expect("a snapshot");
	chat.app.event(&mut chat.ui, Event::QuotaStatus(pushed));
	chat.reply(|p| matches!(p, Pending::Load(_)), Err(RpcError::new(-32603, "no such folder")));
	assert_eq!(chat.limit_facts()[0].0, "5h 55%");

	chat
		.app
		.event(&mut chat.ui, Event::Closed { status: None, stderr: Vec::new() });
	assert!(chat.app.agent.quota.limits.is_none());
	assert!(chat.limit_facts().is_empty());
}

#[test]
fn all_folders_lists_without_the_cwd_filter() {
	let here = Path::new("/work/app");
	let mine = params(&list_request(here, overlay::Scope::Here, None));
	assert_eq!(mine, json!({"cwd": "/work/app"}));
	let all = params(&list_request(here, overlay::Scope::All, Some("c2".to_owned())));
	assert_eq!(all, json!({"cursor": "c2"}));
}

#[test]
fn an_exported_log_has_each_message_then_stderr_and_initialize() {
	let at = Timestamp::from_second(1_791_892_800).expect("a timestamp");
	assert_eq!(log_name("claude", at), "claude-20261013-120000.jsonl");
	let message = |direction, json: &str| traffic::Message {
		at,
		direction,
		method: Some("session/new".to_owned()),
		id: Some(json!(1)),
		error: false,
		bytes: json.len(),
		json: json.to_owned(),
	};
	let messages = vec![
		message(traffic::Direction::Out, r#"{"jsonrpc":"2.0","id":1,"method":"session/new"}"#),
		message(traffic::Direction::In, r#"{"jsonrpc":"2.0","id":1,"res … [truncated: 99 bytes]"#),
	];
	let init: acp::InitializeResponse = serde_json::from_value(json!({
		"protocolVersion": 1,
		"agentInfo": {"name": "claude-agent-acp", "version": "1.2.3"},
		"authMethods": [{"id": "claude-login", "name": "Log in"}]
	}))
	.expect("an initialize answer");
	let text = log_text(&messages, &["boom".to_owned()], Some(&init));
	let lines: Vec<Value> = text
		.lines()
		.map(|l| serde_json::from_str(l).expect("a JSON line"))
		.collect();
	assert_eq!(lines.len(), 3);
	assert_eq!(lines[0]["dir"], json!("out"));
	assert_eq!(lines[0]["json"]["method"], json!("session/new"));
	assert_eq!(lines[1]["dir"], json!("in"));
	assert!(lines[1]["json"].is_string(), "a cut message stays text");
	assert_eq!(lines[2]["stderr"], json!(["boom"]));
	assert_eq!(lines[2]["initialize"]["agentInfo"]["version"], json!("1.2.3"));
	assert_eq!(lines[2]["initialize"]["authMethods"], json!(["claude-login"]));
	let empty: Value = serde_json::from_str(&log_text(&[], &[], None)).expect("one JSON line");
	assert_eq!(empty, json!({"stderr": [], "initialize": null}));
}

#[test]
fn preempted_turns_quiet_cancellations_without_hiding_failures() {
	let cancelled = json!({"stopReason": "cancelled", "usage": {"totalTokens": 42}});
	assert!(matches!(
		preempted_end(End::Response(cancelled.clone())),
		End::Preempted(Some(v)) if v == cancelled
	));
	assert!(matches!(preempted_end(End::Interrupted), End::Preempted(None)));
	assert!(matches!(
		preempted_end(End::Response(json!({"stopReason": "end_turn"}))),
		End::Response(_)
	));
	assert!(matches!(
		preempted_end(End::Failed { code: -32603, message: "boom".to_owned() }),
		End::Failed { .. }
	));
	assert_eq!(settled_of(&End::Preempted(None)), (osc::State::Idle, None));
}

#[test]
fn composer_placeholder_uses_session_title_once_named() {
	assert_eq!(
		serde_json::to_value(placeholder(Some("Frame queue"), "Antigravity", false)).unwrap(),
		json!([{"t": "“Frame queue”", "s": "em"}])
	);
	assert_eq!(
		serde_json::to_value(placeholder(Some("   "), "Antigravity", false)).unwrap(),
		json!("Ask Antigravity — / commands · @ files")
	);
	assert_eq!(
		serde_json::to_value(placeholder(None, "Antigravity", false)).unwrap(),
		json!("Ask Antigravity — / commands · @ files")
	);
}

/// An agent that resumes sessions, as `initialize` answers.
fn resuming() -> Value {
	json!({"protocolVersion": 1, "agentCapabilities": {"sessionCapabilities": {"resume": {}}}})
}

#[test]
fn prompts_after_the_agent_exited_wait_for_the_restarted_one() {
	let initialize = |p: &Pending| matches!(p, Pending::Initialize);
	let mut chat = Chat::with(resuming());
	chat.exit();
	chat.submit("A", Delivery::Interrupt);
	chat.submit("B", Delivery::Interrupt);
	assert!(chat.app.prompts.turn.is_none(), "nothing works on them");
	assert_eq!(texts(&chat.app.prompts.queue), ["A", "B"]);

	chat.app.restart();
	chat.submit("C", Delivery::Interrupt);
	chat.reply(initialize, Ok(resuming()));
	chat.reply(|p| matches!(p, Pending::Resume(_)), Ok(json!({})));
	assert_eq!(texts(&chat.app.prompts.queue), ["B", "C"], "A went out");
	chat.answer(Some("A"), Ok(json!({"stopReason": "end_turn"})));
	assert_eq!(texts(&chat.app.prompts.queue), ["C"]);
}

#[test]
fn new_after_the_agent_exited_opens_a_session_in_a_new_run() {
	let mut chat = Chat::with(resuming());
	chat.submit("hello", Delivery::Interrupt);
	chat.exit();
	chat.submit("/new", Delivery::Interrupt);
	assert_eq!(chat.cards(), 1, "the conversation stays until the new session opens");
	chat.submit("again", Delivery::Interrupt);
	chat.reply(|p| matches!(p, Pending::Initialize), Ok(resuming()));
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s2"})));
	assert_eq!(chat.app.session.id, Some(acp::SessionId::new("s2")));
	assert!(chat.app.prompts.queue.is_empty(), "the prompt went to the new session");
	assert_eq!(chat.cards(), 1);
}

#[test]
fn a_refused_mode_or_option_shows_what_the_agent_runs_with() {
	let mode = |id: &'static str| move |p: &Pending| matches!(p, Pending::SetMode(m) if &*m.0 == id);
	let refused = || Err(RpcError::new(-32603, "refused"));
	let level = |chat: &Chat| {
		crate::config::select_of(
			&chat.app.transcript.session.config,
			&acp::SessionConfigOptionCategory::ThoughtLevel,
		)
		.map(|(_, s)| s.current_value.0.to_string())
	};
	let mut chat = Chat::agy();
	chat.app.transcript.session.set_mode("default".to_owned());
	chat.app.transcript.session.set_config(
		serde_json::from_value(json!([
			{"id": "effort", "name": "Thinking", "category": "thought_level", "type": "select",
				"currentValue": "high", "options": [{"value": "low", "name": "Low"}, {"value": "high", "name": "High"}]},
		]))
		.expect("config"),
	);
	let shown = |chat: &Chat| chat.app.transcript.session.mode.clone();

	chat.app.set_mode(acp::SessionModeId::new("plan"));
	assert_eq!(shown(&chat).as_deref(), Some("plan"));
	// A later pick is still out: it shows until it is refused too.
	chat.app.set_mode(acp::SessionModeId::new("acceptEdits"));
	chat.reply(mode("plan"), refused());
	assert_eq!(shown(&chat).as_deref(), Some("acceptEdits"));
	chat.reply(mode("acceptEdits"), refused());
	assert_eq!(shown(&chat).as_deref(), Some("default"));

	chat.app.set_mode(acp::SessionModeId::new("plan"));
	chat.reply(mode("plan"), Ok(json!({})));
	chat.app.set_mode(acp::SessionModeId::new("acceptEdits"));
	chat.reply(mode("acceptEdits"), refused());
	assert_eq!(shown(&chat).as_deref(), Some("plan"), "the one it agreed to");

	chat.app.apply_effort("low");
	assert_eq!(level(&chat).as_deref(), Some("low"));
	chat.reply(|p| matches!(p, Pending::SetConfig { .. }), refused());
	assert_eq!(level(&chat).as_deref(), Some("high"));

	// No agent to ask: the pick never shows.
	chat.exit();
	chat.app.set_mode(acp::SessionModeId::new("acceptEdits"));
	assert_eq!(shown(&chat).as_deref(), Some("plan"));
}

/// A chat of a user who is not there, whose agent (told to ask in mode
/// `asks`) opened a session in mode `starts` of `modes`.
fn by_itself(asks: Option<&str>, starts: &str, modes: &[&str]) -> Chat {
	let mut chat = Chat::opening();
	chat.app.launch.alone = Some(alone::Alone::default());
	chat.app.launch.host_tools = true;
	chat.app.launch.mode = asks.map(str::to_owned);
	chat.app.launch.prompt = Some("go".to_owned());
	chat.app.agent.init = Some(serde_json::from_value(json!({"protocolVersion": 1})).expect("init"));
	let modes: Vec<Value> = modes
		.iter()
		.map(|id| json!({"id": id, "name": id}))
		.collect();
	let modes = json!({"currentModeId": starts, "availableModes": modes});
	let modes = serde_json::from_value(modes).expect("modes");
	let id = acp::SessionId::new("s1");
	chat.app.adopt(&mut chat.ui, id, Some(modes), None, None);
	chat.app.sync_status(&mut chat.ui);
	chat
}

/// Whether the chat ends so that its team notices.
fn gave_up(chat: &Chat) -> bool {
	matches!(chat.app.leave.exit, Some(crate::Exit::Quit(1)))
}

#[test]
fn a_chat_nobody_watches_works_only_in_the_mode_that_asks() {
	let set = |p: &Pending| matches!(p, Pending::SetMode(_));
	let refused = || Err(RpcError::new(-32603, "refused"));

	// The agent agrees: only then the work goes out.
	let mut chat = by_itself(Some("ask"), "yolo", &["yolo", "ask"]);
	assert!(chat.app.prompts.turn.is_none() && chat.app.leave.exit.is_none(), "not settled yet");
	chat.reply(set, Ok(json!({})));
	chat.app.sync_status(&mut chat.ui);
	assert!(chat.app.prompts.turn.is_some() && chat.app.leave.exit.is_none());

	// It changes its mode while it works.
	chat.app.event(
		&mut chat.ui,
		Event::Update(acp::SessionNotification::new(
			acp::SessionId::new("s1"),
			serde_json::from_value(
				json!({"sessionUpdate": "current_mode_update", "currentModeId": "yolo"}),
			)
			.expect("an update"),
		)),
	);
	chat.app.sync_status(&mut chat.ui);
	assert!(gave_up(&chat));
	let cancelled = |sent: &[Value]| sent.iter().any(|m| m["method"] == "session/cancel");
	chat.wire_until(cancelled);

	// It refuses, has no such mode, or nobody knows which one asks.
	let mut chat = by_itself(Some("ask"), "yolo", &["yolo", "ask"]);
	chat.reply(set, refused());
	chat.app.sync_status(&mut chat.ui);
	assert!(gave_up(&chat) && chat.app.prompts.turn.is_none());
	for asks in [Some("ask"), None] {
		let chat = by_itself(asks, "yolo", &["yolo"]);
		assert!(gave_up(&chat) && chat.app.prompts.turn.is_none(), "{asks:?}");
	}

	// The next session starts in a mode of the agent's choice again.
	let mut chat = by_itself(Some("ask"), "ask", &["yolo", "ask"]);
	assert!(chat.app.prompts.turn.is_some(), "it is in that mode already");
	let modes = json!({"currentModeId": "yolo", "availableModes": [
		{"id": "yolo", "name": "yolo"}, {"id": "ask", "name": "ask"},
	]});
	let modes = serde_json::from_value(modes).expect("modes");
	chat
		.app
		.adopt(&mut chat.ui, acp::SessionId::new("s2"), Some(modes), None, None);
	chat.app.sync_status(&mut chat.ui);
	assert!(chat.app.leave.exit.is_none());
	chat.reply(set, Ok(json!({})));
	chat.app.sync_status(&mut chat.ui);
	assert!(chat.app.leave.exit.is_none());
}

#[test]
fn claude_is_held_to_its_asking_mode_by_its_mode_option() {
	let option = |current: &str| -> Vec<acp::SessionConfigOption> {
		serde_json::from_value(json!([
			{"id": "mode", "name": "Mode", "category": "mode", "type": "select",
				"currentValue": current, "options": [
					{"value": "auto", "name": "Auto"}, {"value": "default", "name": "Manual"}]},
		]))
		.expect("config")
	};
	let mut chat = Chat::opening();
	chat.app.launch.alone = Some(alone::Alone::default());
	chat.app.launch.agent.id = "claude".to_owned();
	chat.app.launch.prompt = Some("go".to_owned());
	chat.app.agent.init = Some(serde_json::from_value(json!({"protocolVersion": 1})).expect("init"));
	let id = acp::SessionId::new("s1");
	chat
		.app
		.adopt(&mut chat.ui, id, None, Some(option("auto")), None);
	assert!(chat.app.prompts.turn.is_none(), "it would work without asking");
	let set = |p: &Pending| matches!(p, Pending::SetConfig { .. });
	chat.reply(set, Ok(json!({"configOptions": option("default")})));
	chat.app.sync_status(&mut chat.ui);
	assert!(chat.app.prompts.turn.is_some() && chat.app.leave.exit.is_none());
	chat.app.transcript.session.set_config(option("auto"));
	chat.app.sync_status(&mut chat.ui);
	assert!(gave_up(&chat));
}

#[test]
fn an_agent_nobody_watches_reads_the_rules_with_its_prompt() {
	let mut chat = by_itself(Some("ask"), "ask", &["ask"]);
	chat.app.prompts.colab = Some(true);
	chat.answer(Some("go"), Ok(json!({"stopReason": "end_turn"})));
	chat.submit("more", Delivery::Interrupt);
	let prompts = |sent: &[Value]| -> Vec<String> {
		let prompts = sent.iter().filter(|m| m["method"] == "session/prompt");
		prompts.map(|m| m["params"]["prompt"].to_string()).collect()
	};
	let sent = prompts(&chat.wire_until(|sent| prompts(sent).len() == 2));
	for prompt in &sent {
		assert!(prompt.contains("<tern-alone-mode>"), "{prompt}");
		assert!(!prompt.contains("<tern-colab-mode>"), "its team decides on that: {prompt}");
	}
}

#[test]
fn what_cursor_asks_a_user_who_is_not_there_is_answered_at_once() {
	use stencil_acp::ext::cursor;
	let mut chat = by_itself(Some("ask"), "ask", &["ask"]);
	let asks = [
		(
			cursor::ASK_QUESTION,
			"skipped",
			json!({
				"toolCallId": "q1",
				"questions": [{"id": "a", "prompt": "Which?", "options": [{"id": "x", "label": "X"}]}],
			}),
		),
		(cursor::CREATE_PLAN, "rejected", json!({"toolCallId": "p1", "plan": "Do it"})),
	];
	for (at, (method, _, params)) in asks.iter().enumerate() {
		chat.app.event(&mut chat.ui, Event::Request {
			id:     json!(format!("r{at}")),
			method: (*method).to_owned(),
			params: params.clone(),
		});
	}
	assert!(chat.app.requests.blocker().is_none(), "nothing waits for the user");
	let answers = |sent: &[Value]| -> Vec<Value> {
		let answers = sent
			.iter()
			.filter(|m| m["id"].is_string() && m.get("result").is_some());
		answers.cloned().collect()
	};
	let sent = answers(&chat.wire_until(|sent| answers(sent).len() == asks.len()));
	for ((method, outcome, _), answer) in asks.iter().zip(&sent) {
		assert_eq!(answer["result"]["outcome"]["outcome"], *outcome, "{method}: {answer}");
	}
}

#[test]
fn an_agent_nobody_watches_gets_none_of_terns_own_tools() {
	for alone in [None, Some(alone::Alone::default())] {
		let offered = alone.is_none();
		let mut chat = Chat::opening();
		chat.app.launch.host_tools = true;
		chat.app.launch.alone = alone;
		chat.app.restart();
		let sent = chat.wire_until(|sent| sent.iter().any(|m| m["method"] == "initialize"));
		let caps = &sent[0]["params"]["clientCapabilities"];
		assert_eq!(caps["terminal"] == true, offered, "{caps}");
		assert_eq!(caps["fs"]["writeTextFile"] == true, offered, "{caps}");
	}
}

#[test]
fn enter_meant_for_the_draft_never_allows_a_command() {
	use crate::overlays::permission;
	let mut chat = Chat::agy();
	chat.submit("go", Delivery::Interrupt);
	chat.press("h");
	chat.press("i");
	let request = serde_json::from_value(json!({
		"sessionId": "s1",
		"toolCall": {"toolCallId": "t1", "title": "rm -rf build"},
		"options": [{"optionId": "allow", "name": "Allow", "kind": "allow_once"}],
	}))
	.expect("a permission request");
	chat
		.app
		.event(&mut chat.ui, Event::Permission { id: json!(9), request });
	chat.app.show_waiting();
	chat.press("1");
	chat.press("enter");
	assert!(chat.app.overlays.contains(permission::KEY), "still asking");
	assert_eq!(chat.prompted(2), ["go", "hi1"]);
	// Esc hands the question the keys.
	chat.press("escape");
	chat.press("enter");
	assert!(!chat.app.overlays.contains(permission::KEY));
}

#[test]
fn a_pasted_api_key_never_lands_in_the_draft() {
	let mut chat = Chat::agy();
	let methods = serde_json::from_value::<Vec<acp::AuthMethod>>(json!([
		{"id": "key", "name": "API key", "_meta": {"api-key": {"provider": "google"}}},
	]))
	.expect("auth methods");
	let sheet = auth::Auth::new("Antigravity", auth::entries(&methods, None));
	chat.app.overlays.open(sheet);
	chat.press("enter");
	// Tern offers text/plain, the chat reads it, "FAKE-KEY" comes.
	for packet in [
		"type=read:status=OK",
		"type=read:status=DATA:mime=Lg==;dGV4dC9wbGFpbg==",
		"type=read:status=DONE",
		"type=read:status=DATA:mime=dGV4dC9wbGFpbg==;RkFLRS1LRVk=",
		"type=read:status=DONE",
	] {
		let input = tern_sdk::Input::Clipboard(packet.as_bytes().to_vec());
		chat.app.input(&mut chat.ui, input);
	}
	assert_eq!(chat.app.draft.composer.text, "");
	// The field took it: an empty one signs in with nothing.
	chat.press("enter");
	assert_eq!(chat.sent(1), ["authenticate"]);
}

#[test]
fn the_window_hears_when_the_agent_ended_and_when_it_runs_again() {
	let mut chat = Chat::with(resuming());
	let told = |chat: &mut Chat| {
		chat.app.render(&mut chat.ui);
		chat.app.agent.told
	};
	assert_eq!(told(&mut chat), Some(false));
	chat.exit();
	assert_eq!(told(&mut chat), Some(true));
	chat.app.restart();
	assert_eq!(told(&mut chat), Some(false));
}

/// The form `elicitation/create` that request `id` asks in `session`.
fn form(id: u64, session: &str) -> Event {
	let request = serde_json::from_value(json!({
		"mode": "form", "sessionId": session, "message": "Which one?",
		"requestedSchema": {"type": "object", "properties": {"name": {"type": "string"}}},
	}))
	.expect("an elicitation");
	Event::Elicitation { id: json!(id), request, order: vec!["name".to_owned()] }
}

#[test]
fn a_question_for_a_turn_being_stopped_is_answered_cancelled() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.submit("work", Delivery::Interrupt);
	chat.app.event(&mut chat.ui, form(1, "s1"));
	chat.app.show_waiting();
	assert!(chat.app.overlays.modal(), "asked while the turn runs");
	chat.app.cancel_turn(&mut chat.ui);
	assert!(!chat.app.overlays.modal());

	chat.app.event(&mut chat.ui, form(2, "s1"));
	chat.app.show_waiting();
	assert!(!chat.app.overlays.modal(), "the stop crossed it");
	let answered = |wire: &[Value], id: u64| {
		wire
			.iter()
			.any(|m| m["id"] == id && m["result"]["action"] == "cancel")
	};
	let wire = chat.wire_until(|wire| answered(wire, 2));
	assert!(answered(&wire, 1) && answered(&wire, 2), "{wire:?}");

	// Another session's question isn't the turn's.
	chat.app.event(&mut chat.ui, form(3, "other"));
	chat.app.show_waiting();
	assert!(chat.app.overlays.modal());
}

#[test]
fn prompts_queued_for_a_session_left_or_never_opened_go_back_to_the_composer() {
	let new = |p: &Pending| matches!(p, Pending::New(..));
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.submit("work", Delivery::Interrupt);
	chat.submit("one", Delivery::FollowUp);
	chat.submit("two", Delivery::FollowUp);
	chat.submit("/new", Delivery::Interrupt);
	assert!(chat.app.prompts.queue.is_empty());
	assert_eq!(chat.app.draft.composer.text, "one\ntwo");

	// Written for the new session: it goes there, or back if there is none.
	chat.app.draft.composer.set("", None);
	chat.submit("three", Delivery::Interrupt);
	chat.reply(new, Err(RpcError::new(-32603, "no")));
	assert!(chat.app.prompts.queue.is_empty());
	assert_eq!(chat.app.draft.composer.text, "three");
	assert_eq!(chat.prompted(1), ["work"]);

	chat.app.draft.composer.set("", None);
	chat.submit("/new", Delivery::Interrupt);
	chat.submit("four", Delivery::Interrupt);
	chat.reply(new, Ok(json!({"sessionId": "s2"})));
	assert_eq!(chat.prompted(2), ["work", "four"]);
	assert_eq!(chat.app.draft.composer.text, "");
}

#[test]
fn a_command_after_a_rewind_still_leads_its_prompt() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.submit("first", Delivery::Interrupt);
	chat.stream("an answer");
	chat.answer(Some("first"), Ok(json!({"stopReason": "end_turn"})));
	chat.submit("second", Delivery::Interrupt);
	chat.answer(Some("second"), Ok(json!({"stopReason": "end_turn"})));
	let entry = chat
		.app
		.transcript
		.items()
		.iter()
		.rposition(|item| matches!(item.entry, Entry::User(_)))
		.expect("a prompt");
	chat.app.rewind(entry);
	assert_eq!(chat.app.draft.composer.text, "second");
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s2"})));
	chat.submit("/compact now", Delivery::Interrupt);
	assert_eq!(chat.prompted(3)[2], "/compact now");
	let wire = chat.wire(4);
	let prompt = wire.last().expect("the prompt")["params"]["prompt"].to_string();
	assert!(prompt.contains("Prior conversation"), "{prompt}");
}

#[test]
fn a_prompt_queued_before_a_rewind_follows_the_text_it_brings_back() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.submit("first", Delivery::Interrupt);
	chat.answer(Some("first"), Ok(json!({"stopReason": "end_turn"})));
	let entry = chat
		.app
		.transcript
		.items()
		.iter()
		.position(|item| matches!(item.entry, Entry::User(_)))
		.expect("a prompt");
	chat.submit("/new", Delivery::Interrupt);
	chat.submit("later", Delivery::Interrupt);
	assert_eq!(chat.app.prompts.queue.len(), 1, "it waits for the session to open");
	chat.app.rewind(entry);
	assert!(chat.app.prompts.queue.is_empty());
	assert_eq!(chat.app.draft.composer.text, "first\nlater");
}
