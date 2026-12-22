//! `tern acp --todo-tool`: the to-do list agents without one of their own get
//! in Tern's chat, as an MCP server over stdio (one JSON-RPC message a line).
//!
//! It keeps nothing: the chat reads the list off the tool's calls
//! ([`tern_acpchat::todo`]) and shows it over the composer, so the answer only
//! tells the agent its list was taken.

use std::{
	io::{BufRead as _, Write as _},
	process::ExitCode,
};

use serde_json::{Value, json};
use stencil_acp::acp;
use tern_acpchat::todo::{SERVER, TOOL};

/// The argument `tern acp` serves the tool with.
pub(super) const ARG: &str = "--todo-tool";

/// Agents whose own lists reach the chat as ACP plans.
const HAVE_ONE: &[&str] = &["claude", "codex", "agy"];

/// The server for agent `id`, unless it has a list of its own or the user gave
/// it a server of the same name.
pub(super) fn server(id: &str, given: &[acp::McpServer]) -> Option<acp::McpServer> {
	let taken = given.iter().any(|server| match server {
		acp::McpServer::Stdio(s) => s.name == SERVER,
		acp::McpServer::Http(s) => s.name == SERVER,
		acp::McpServer::Sse(s) => s.name == SERVER,
		_ => false,
	});
	if taken || HAVE_ONE.contains(&id) {
		return None;
	}
	let args = vec!["acp".to_owned(), ARG.to_owned()];
	Some(acp::McpServer::Stdio(acp::McpServerStdio::new(SERVER, crate::exe()?).args(args)))
}

/// Serves the tool until standard input ends.
pub(super) fn serve() -> ExitCode {
	let mut out = std::io::stdout().lock();
	for line in std::io::stdin().lock().lines() {
		let Ok(line) = line else {
			break;
		};
		if line.trim().is_empty() {
			continue;
		}
		if let Some(answer) = answer(&line)
			&& writeln!(out, "{answer}")
				.and_then(|()| out.flush())
				.is_err()
		{
			break;
		}
	}
	ExitCode::SUCCESS
}

/// The answer to one message; `None` for a notification.
fn answer(line: &str) -> Option<Value> {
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
		"tools/list" => json!({ "tools": [tool()] }),
		"tools/call" => {
			let name = params.and_then(|p| p.get("name")).and_then(Value::as_str);
			if name != Some(TOOL) {
				return Some(failed(id, -32602, "unknown tool"));
			}
			let entries = params
				.and_then(|p| p.get("arguments"))
				.and_then(tern_acpchat::todo::entries);
			let (text, error) = match entries {
				Some(entries) => (format!("The user sees the list ({} items).", entries.len()), false),
				None => ("`todos` must be a list of {content, status}.".to_owned(), true),
			};
			json!({ "content": [{ "type": "text", "text": text }], "isError": error })
		},
		_ => return Some(failed(id, -32601, "unknown method")),
	};
	Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn failed(id: &Value, code: i32, message: &str) -> Value {
	json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn tool() -> Value {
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

#[cfg(test)]
mod tests {
	use super::*;

	fn ask(message: &Value) -> Value {
		answer(&message.to_string()).expect("an answer")
	}

	#[test]
	fn an_mcp_client_can_list_and_call_the_tool() {
		let hello = ask(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
			"params": {"protocolVersion": "2025-03-26"}}));
		assert_eq!(hello["result"]["protocolVersion"], "2025-03-26");
		assert!(answer(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none());
		let list = ask(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
		let name = &list["result"]["tools"][0]["name"];
		let call = |arguments: Value| {
			ask(&json!({"jsonrpc": "2.0", "id": "c", "method": "tools/call",
				"params": {"name": name, "arguments": arguments}}))
		};
		let taken = call(json!({"todos": [{"content": "Build", "status": "in_progress"}]}));
		assert_eq!((&taken["id"], &taken["result"]["isError"]), (&json!("c"), &json!(false)));
		assert_eq!(call(json!({"todos": "Build"}))["result"]["isError"], true);
		assert_eq!(ask(&json!({"id": 3, "method": "resources/list"}))["error"]["code"], -32601);
	}

	#[test]
	fn agents_with_a_list_or_a_server_of_that_name_get_none() {
		let own = acp::McpServer::Stdio(acp::McpServerStdio::new(SERVER, "/bin/mine"));
		assert!(server("claude", &[]).is_none());
		assert!(server("gemini", &[own]).is_none());
		assert!(server("gemini", &[]).is_some());
	}
}
