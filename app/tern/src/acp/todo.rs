//! `tern acp --todo-tool`: the tools Tern gives the agents of its chats, as an
//! MCP server over stdio (one JSON-RPC message a line).
//!
//! - A to-do list, for agents without one of their own. Nothing is kept: the
//!   chat reads the list off the tool's calls ([`tern_acpchat::todo`]) and
//!   shows it over the composer, so the answer only tells the agent its list
//!   was taken.
//! - The problems found in the project and left for later
//!   ([`crate::problems`]): an agent reports one, lists them, or marks one
//!   fixed.

use std::{
	io::{BufRead as _, Write as _},
	path::{Path, PathBuf},
	process::ExitCode,
};

use serde_json::{Value, json};
use stencil_acp::acp;
pub(super) use tern_acpchat::todo::ARG;
use tern_acpchat::todo::{FIXED, PROBLEMS, REPORT, SERVER, TOOL};

use crate::{
	daemon::identity::{IDENTITY_ENV, Identity, Method, PANE_ENV},
	problems::{self, Found, Severity, Store},
};

/// Agents whose own lists reach the chat as ACP plans.
const HAVE_ONE: &[&str] = &["claude", "codex", "agy"];

/// What the server needs of the chat's environment: which block it runs in,
/// whose that is and where Tern keeps its state. Not every agent hands its own
/// on.
const ENV: [&str; 4] = [PANE_ENV, IDENTITY_ENV, crate::settings::CONFIG_DIR_ENV, "XDG_STATE_HOME"];

/// The server for the agent `id` called `name` at work in `dir`, unless the
/// user gave it a server of the same name.
pub(super) fn server(
	id: &str,
	name: &str,
	dir: &Path,
	given: &[acp::McpServer],
) -> Option<acp::McpServer> {
	let taken = given.iter().any(|server| match server {
		acp::McpServer::Stdio(s) => s.name == SERVER,
		acp::McpServer::Http(s) => s.name == SERVER,
		acp::McpServer::Sse(s) => s.name == SERVER,
		_ => false,
	});
	if taken {
		return None;
	}
	let args = ["acp", ARG, id, name, &dir.to_string_lossy()].map(str::to_owned);
	let env = ENV
		.into_iter()
		.filter_map(|key| Some(acp::EnvVariable::new(key, std::env::var(key).ok()?)))
		.collect();
	let server = acp::McpServerStdio::new(SERVER, crate::exe()?)
		.args(args.into())
		.env(env);
	Some(acp::McpServer::Stdio(server))
}

/// Serves the tools to `agent` (what follows [`ARG`]) until standard input
/// ends.
pub(super) fn serve(agent: &[String]) -> ExitCode {
	let tools = Tools::of(agent);
	let mut out = std::io::stdout().lock();
	for line in std::io::stdin().lock().lines() {
		let Ok(line) = line else {
			break;
		};
		if line.trim().is_empty() {
			continue;
		}
		if let Some(answer) = tools.answer(&line)
			&& writeln!(out, "{answer}")
				.and_then(|()| out.flush())
				.is_err()
		{
			break;
		}
	}
	ExitCode::SUCCESS
}

/// The tools one agent gets.
struct Tools {
	/// It has no to-do list of its own.
	list:  bool,
	/// Its name.
	who:   String,
	/// The block it runs in.
	pane:  Option<u64>,
	/// The user's window is on another computer: it doesn't show what is kept
	/// here.
	away:  bool,
	/// The problems of the project it works in; `None` where Tern keeps no
	/// state.
	store: Option<Store>,
}

impl Tools {
	/// The tools for `agent`: its id, its name and its folder.
	fn of(agent: &[String]) -> Self {
		let [id, who, dir] = [0, 1, 2].map(|at| agent.get(at).cloned().unwrap_or_default());
		let dir = if dir.is_empty() {
			std::env::current_dir().unwrap_or_default()
		} else {
			PathBuf::from(dir)
		};
		Self {
			list: !HAVE_ONE.contains(&id.as_str()),
			who,
			pane: std::env::var(PANE_ENV)
				.ok()
				.and_then(|pane| pane.parse().ok()),
			away: Identity::from_env().is_some_and(|who| who.acting().method != Method::Local),
			store: Store::of(&dir),
		}
	}

	/// The answer to one message; `None` for a notification.
	fn answer(&self, line: &str) -> Option<Value> {
		let Ok(message) = serde_json::from_str::<Value>(line) else {
			return Some(failed(&Value::Null, -32700, "not JSON"));
		};
		let id = message.get("id")?;
		let params = message.get("params");
		let result = match message.get("method").and_then(Value::as_str)? {
			"initialize" => json!({
				"protocolVersion": params
					.and_then(|p| p.get("protocolVersion"))
					.cloned()
					.unwrap_or_else(|| "2025-06-18".into()),
				"capabilities": { "tools": {} },
				"serverInfo": { "name": SERVER, "version": crate::VERSION },
			}),
			"ping" => json!({}),
			"tools/list" => json!({ "tools": self.tools() }),
			"tools/call" => {
				let name = params.and_then(|p| p.get("name")).and_then(Value::as_str);
				let nothing = Value::Null;
				let arguments = params.and_then(|p| p.get("arguments")).unwrap_or(&nothing);
				let done = match name {
					Some(TOOL) if self.list => todo(arguments),
					Some(REPORT) => self.report(arguments),
					Some(PROBLEMS) => self.problems(arguments),
					Some(FIXED) => self.fixed(arguments),
					_ => return Some(failed(id, -32602, "unknown tool")),
				};
				let (text, error) = match done {
					Ok(text) => (text, false),
					Err(why) => (why, true),
				};
				json!({ "content": [{ "type": "text", "text": text }], "isError": error })
			},
			_ => return Some(failed(id, -32601, "unknown method")),
		};
		Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
	}

	fn tools(&self) -> Vec<Value> {
		let list = self.list.then(todo_tool);
		let kept = self.store.is_some().then(problem_tools);
		list.into_iter().chain(kept.into_iter().flatten()).collect()
	}

	fn store(&self) -> Result<&Store, String> {
		self
			.store
			.as_ref()
			.ok_or_else(|| problems::Error::Nowhere.to_string())
	}

	/// Keeps the problem in `arguments`.
	fn report(&self, arguments: &Value) -> Result<String, String> {
		let text = |key: &str| arguments.get(key).and_then(Value::as_str);
		let found = Found {
			title:    text("title").unwrap_or_default().to_owned(),
			note:     text("details").unwrap_or_default().to_owned(),
			place:    text("where").map(str::to_owned),
			severity: if text("severity") == Some("warning") {
				Severity::Warning
			} else {
				Severity::Error
			},
			who:      self.who.clone(),
			pane:     self.pane,
			at:       problems::now(),
		};
		let problem = self
			.store()?
			.report(found)
			.map_err(|error| error.to_string())?;
		if self.away {
			return Ok(format!(
				"It is kept as problem {} on this host, but the user's window is on another computer \
				 and does not show it: tell them about it in your answer. `tern problem` lists it \
				 here.",
				problem.id
			));
		}
		Ok(if problem.seen > 1 {
			format!(
				"It is problem {} on the user's list, now reported {} times.",
				problem.id, problem.seen
			)
		} else {
			format!("It is problem {} on the user's list.", problem.id)
		})
	}

	/// The open problems, the fixed ones too when `arguments` ask for all.
	fn problems(&self, arguments: &Value) -> Result<String, String> {
		let all = arguments.get("all").and_then(Value::as_bool) == Some(true);
		let problems = self.store()?.read().map_err(|error| error.to_string())?;
		let told = problems::told(problems.iter().filter(|p| all || p.fixed.is_none()));
		Ok(if told.is_empty() {
			String::from("No problems are open in this project.")
		} else {
			told
		})
	}

	/// Marks the problem in `arguments` fixed.
	fn fixed(&self, arguments: &Value) -> Result<String, String> {
		let id = arguments
			.get("id")
			.and_then(Value::as_u64)
			.and_then(|id| u32::try_from(id).ok())
			.ok_or("`id` must be a problem's number")?;
		let how = arguments
			.get("how")
			.and_then(Value::as_str)
			.unwrap_or_default();
		let problem = self
			.store()?
			.fixed(id, how, &self.who)
			.map_err(|error| error.to_string())?;
		Ok(format!("Problem {id} is marked fixed: {}", problem.found.title))
	}
}

/// Takes the list in `arguments`.
fn todo(arguments: &Value) -> Result<String, String> {
	tern_acpchat::todo::entries(arguments)
		.map(|entries| format!("The user sees the list ({} items).", entries.len()))
		.ok_or_else(|| "`todos` must be a list of {content, status}.".to_owned())
}

fn failed(id: &Value, code: i32, message: &str) -> Value {
	json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn todo_tool() -> Value {
	json!({
		"name": TOOL,
		"title": "To-do list",
		"description": "Show the user your plan as a checklist that stays over the message box while \
			you work. Use it for work of three steps or more, and skip it for a question or a single \
			small change. Send the whole list every time: it replaces the last one. Write it before \
			you start, in the user's language, with short steps the user can check. Keep exactly one \
			step in_progress, mark a step completed as soon as it is done and not before, and send a \
			new list when the plan changes. If you have another to-do list tool, use only one of them.",
		"inputSchema": {
			"type": "object",
			"properties": {
				"todos": {
					"type": "array",
					"description": "Every step, in order.",
					"items": {
						"type": "object",
						"properties": {
							"content": { "type": "string", "description": "The step, in a few words." },
							"status": { "type": "string", "enum": ["pending", "in_progress", "completed"] },
						},
						"required": ["content", "status"],
					},
				},
			},
			"required": ["todos"],
		},
		"annotations": { "readOnlyHint": true, "openWorldHint": false },
	})
}

fn problem_tools() -> Vec<Value> {
	vec![
		json!({
			"name": REPORT,
			"title": "Report a problem",
			"description": "Keep a problem you found in this project on the user's list, so that they or \
				another agent can fix it later. Use it for an error, a failing test, a bug or a risk you \
				come across but don't fix now: it is outside your task, you could not fix it, or it needs \
				the user. Don't use it for what you fix right away, for your own unfinished steps or for \
				guesses you have not checked. Report each problem once, on its own, in the user's \
				language, and mention it in your answer too. Never put passwords, keys or personal data in \
				it.",
			"inputSchema": {
				"type": "object",
				"properties": {
					"title": { "type": "string", "description": "What is wrong, in one short line." },
					"details": {
						"type": "string",
						"description": "What another agent needs to pick it up: how to make it happen, the \
							error's own words, what you tried and what you think the cause is.",
					},
					"where": {
						"type": "string",
						"description": "The file it is in, from the project's folder, with the line if you \
							know it: src/app.ts:42.",
					},
					"severity": {
						"type": "string",
						"enum": ["error", "warning"],
						"description": "error: something is broken. warning: it works, but not always or \
							not as it should.",
					},
				},
				"required": ["title"],
			},
			"annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false },
		}),
		json!({
			"name": PROBLEMS,
			"title": "List problems",
			"description": "The problems agents found in this project and left for later, with their \
				numbers. Look here when the user asks what is broken or left to fix, and before you \
				report one.",
			"inputSchema": {
				"type": "object",
				"properties": {
					"all": { "type": "boolean", "description": "Also list the fixed ones." },
				},
			},
			"annotations": { "readOnlyHint": true, "openWorldHint": false },
		}),
		json!({
			"name": FIXED,
			"title": "Mark a problem fixed",
			"description": "Mark a problem of the list fixed, once you fixed it and checked that it is \
				gone.",
			"inputSchema": {
				"type": "object",
				"properties": {
					"id": { "type": "integer", "description": "The problem's number." },
					"how": {
						"type": "string",
						"description": "What you changed and how you checked it, in a sentence or two, in \
							the user's language.",
					},
				},
				"required": ["id"],
			},
			"annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false },
		}),
	]
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The tools for an agent with a list of its own or without, at work in a
	/// project of its own.
	fn tools(list: bool) -> (tempfile::TempDir, Tools) {
		let dir = tempfile::tempdir().expect("a directory");
		let store = Some(Store::in_state(&dir.path().join("state"), dir.path()));
		let tools = Tools { list, who: "Codex".into(), pane: Some(7), away: false, store };
		(dir, tools)
	}

	fn ask(tools: &Tools, message: &Value) -> Value {
		tools.answer(&message.to_string()).expect("an answer")
	}

	/// What the tool `name` says to `arguments`, and whether it failed.
	fn call(tools: &Tools, name: &str, arguments: &Value) -> (String, bool) {
		let answer = ask(
			tools,
			&json!({"jsonrpc": "2.0", "id": "c", "method": "tools/call",
			"params": {"name": name, "arguments": arguments}}),
		);
		assert_eq!(answer["id"], "c");
		let result = &answer["result"];
		let text = result["content"][0]["text"].as_str().expect("a text");
		(text.to_owned(), result["isError"] == true)
	}

	fn names(tools: &Tools) -> Vec<String> {
		let list = ask(tools, &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
		list["result"]["tools"]
			.as_array()
			.expect("tools")
			.iter()
			.map(|tool| tool["name"].as_str().expect("a name").to_owned())
			.collect()
	}

	#[test]
	fn an_mcp_client_can_list_and_call_the_tools() {
		let (_dir, tools) = tools(true);
		let hello = ask(
			&tools,
			&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
			"params": {"protocolVersion": "2025-03-26"}}),
		);
		assert_eq!(hello["result"]["protocolVersion"], "2025-03-26");
		assert!(
			tools
				.answer(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
				.is_none()
		);
		assert_eq!(names(&tools), [TOOL, REPORT, PROBLEMS, FIXED]);
		let step = json!({"todos": [{"content": "Build", "status": "in_progress"}]});
		assert!(!call(&tools, TOOL, &step).1);
		assert!(call(&tools, TOOL, &json!({"todos": "Build"})).1);
		assert_eq!(
			ask(&tools, &json!({"id": 3, "method": "resources/list"}))["error"]["code"],
			-32601
		);
	}

	#[test]
	fn an_agent_with_its_own_list_gets_only_the_problems() {
		let (_dir, tools) = tools(false);
		assert_eq!(names(&tools), [REPORT, PROBLEMS, FIXED]);
		let todo = ask(
			&tools,
			&json!({"id": 1, "method": "tools/call",
			"params": {"name": TOOL, "arguments": {"todos": []}}}),
		);
		assert_eq!(todo["error"]["code"], -32602);
	}

	#[test]
	fn a_reported_problem_is_listed_until_it_is_fixed() {
		let (_dir, tools) = tools(false);
		let report = json!({"title": "Login fails", "where": "a.rs:1", "severity": "warning"});
		assert!(!call(&tools, REPORT, &report).1);
		assert!(call(&tools, REPORT, &json!({"details": "no title"})).1);
		let kept = tools.store().unwrap().read().unwrap().remove(0).found;
		assert_eq!(
			(kept.severity, kept.who.as_str(), kept.pane),
			(Severity::Warning, "Codex", Some(7))
		);
		assert!(
			call(&tools, PROBLEMS, &json!({}))
				.0
				.contains("Login fails (a.rs:1)")
		);
		assert!(call(&tools, FIXED, &json!({"id": 9})).1);
		assert!(!call(&tools, FIXED, &json!({"id": 1, "how": "checked the token"})).1);
		assert!(!call(&tools, PROBLEMS, &Value::Null).0.contains("Login"));
		assert!(
			call(&tools, PROBLEMS, &json!({"all": true}))
				.0
				.contains("checked the token")
		);
	}

	#[test]
	fn on_a_remote_host_the_agent_has_to_tell_the_user_itself() {
		let (_dir, mut tools) = tools(false);
		tools.away = true;
		let (said, failed) = call(&tools, REPORT, &json!({"title": "Login fails"}));
		assert!(!failed && said.contains("problem 1") && !said.contains("user's list"), "{said}");
	}

	#[test]
	fn an_agent_with_a_server_of_that_name_gets_none() {
		let own = acp::McpServer::Stdio(acp::McpServerStdio::new(SERVER, "/bin/mine"));
		let dir = Path::new("/work");
		assert!(server("gemini", "Gemini", dir, &[own]).is_none());
		let Some(acp::McpServer::Stdio(ours)) = server("claude", "Claude Code", dir, &[]) else {
			panic!("no server");
		};
		assert_eq!(ours.args, ["acp", ARG, "claude", "Claude Code", "/work"]);
	}
}
