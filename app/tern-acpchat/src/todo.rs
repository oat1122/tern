//! The tools Tern gives agents (`tern acp --todo-tool`): telling their calls
//! from others. The chat reads the to-do list off its tool's calls and keeps it
//! as the turn's plan, like the plans agents send themselves, in place of a
//! card for each call. The ones that keep the problems agents found
//! ([`keeps_problems`]) show as any other tool.

use std::path::Path;

use serde_json::Value;
use stencil_acp::acp;

/// The MCP server's name.
pub const SERVER: &str = "tern";
/// The argument `tern acp` serves the tools with. The agent's id, its name and
/// the folder it works in follow it.
pub const ARG: &str = "--todo-tool";
/// The to-do list tool's name.
pub const TOOL: &str = "todo_write";
/// The tool that keeps a problem an agent found and left for later.
pub const REPORT: &str = "report_problem";
/// The tool that lists the project's problems.
pub const PROBLEMS: &str = "list_problems";
/// The tool that marks one fixed.
pub const FIXED: &str = "problem_fixed";

/// The list in the tool's `arguments`; `None` when they don't parse.
pub fn entries(arguments: &Value) -> Option<Vec<acp::PlanEntry>> {
	arguments
		.get("todos")?
		.as_array()?
		.iter()
		.map(|todo| {
			let status = match todo.get("status").and_then(Value::as_str) {
				Some("in_progress") => acp::PlanEntryStatus::InProgress,
				Some("completed") => acp::PlanEntryStatus::Completed,
				_ => acp::PlanEntryStatus::Pending,
			};
			let content = todo.get("content")?.as_str()?;
			Some(acp::PlanEntry::new(content, acp::PlanEntryPriority::Medium, status))
		})
		.collect()
}

/// Has Tern's own server among `servers` work for a session in `cwd`: the
/// problems it keeps are that project's.
pub(crate) fn work_in(servers: &mut [acp::McpServer], cwd: &Path) {
	for server in servers {
		if let acp::McpServer::Stdio(server) = server
			&& server.name == SERVER
			&& server.args.get(1).is_some_and(|arg| arg == ARG)
			&& let Some(dir) = server.args.get_mut(4)
		{
			*dir = cwd.to_string_lossy().into_owned();
		}
	}
}

/// Whether a call named `given` and titled `title` is the to-do list tool's.
pub(crate) fn is_ours(given: Option<&str>, title: Option<&str>) -> bool {
	calls(TOOL, given, title)
}

/// Whether a call named `given` and titled `title` with `input` is one of the
/// tools that keep problems. They only write in Tern's own notes.
pub(crate) fn keeps_problems(
	given: Option<&str>,
	title: Option<&str>,
	input: Option<&Value>,
) -> bool {
	let field = |key: &str| {
		let input = input?;
		input.get(key).or_else(|| {
			["arguments", "Arguments"]
				.iter()
				.find_map(|wrap| input.get(wrap)?.get(key))
		})
	};
	// A shell call's title is its command, whatever that says.
	field("command").is_none()
		&& (calls(REPORT, given, title) && field("title").is_some_and(Value::is_string)
			|| calls(FIXED, given, title) && field("id").is_some_and(Value::is_u64)
			|| calls(PROBLEMS, given, title))
}

/// Whether a call named `given` and titled `title` is `tool`'s. The title
/// counts only when the name doesn't tell: a shell call's is its command, which
/// may mention the tool.
fn calls(tool: &str, given: Option<&str>, title: Option<&str>) -> bool {
	match given {
		Some(name) if name != tool => names_it(name, tool),
		_ => title.is_some_and(|title| names_it(title, tool)),
	}
}

/// Whether `name` is the server's and `tool`'s name and nothing else. Agents
/// join them each their own way: `mcp__tern__todo_write`, `tern-todo_write`,
/// `todo_write (tern MCP Server)`.
fn names_it(name: &str, tool: &str) -> bool {
	let mut words = name
		.split(|c: char| !c.is_ascii_alphanumeric())
		.filter(|word| !word.is_empty());
	name.contains(tool)
		&& words.clone().any(|word| word == SERVER)
		&& words.all(|word| {
			word == SERVER
				|| tool.split('_').any(|part| part == word)
				|| ["mcp", "server", "tool"]
					.iter()
					.any(|w| word.eq_ignore_ascii_case(w))
		})
}

/// The list of a call that [`is_ours`]; some agents wrap the arguments in
/// their own input.
pub(crate) fn of_call(input: Option<&Value>) -> Option<Vec<acp::PlanEntry>> {
	let input = input?;
	entries(input).or_else(|| {
		["arguments", "Arguments"]
			.iter()
			.find_map(|key| entries(input.get(key)?))
	})
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn the_problem_tools_follow_the_session_and_a_users_server_stays() {
		let server = |args: &[&str]| {
			let args = args.iter().map(|&arg| arg.to_owned()).collect();
			acp::McpServer::Stdio(acp::McpServerStdio::new(SERVER, "/bin/tern").args(args))
		};
		let mut servers =
			vec![server(&["acp", ARG, "claude", "Claude", "/work/a"]), server(&["serve", "/work/a"])];
		work_in(&mut servers, Path::new("/work/b"));
		assert_eq!(servers, [
			server(&["acp", ARG, "claude", "Claude", "/work/b"]),
			server(&["serve", "/work/a"]),
		]);
	}

	#[test]
	fn the_tool_is_known_however_an_agent_names_it() {
		for name in [
			"mcp__tern__todo_write",
			"tern-todo_write",
			"tern_todo_write",
			"todo_write (tern MCP Server)",
		] {
			assert!(is_ours(None, Some(name)), "{name}");
			assert!(is_ours(Some(name), None), "{name}");
			assert!(is_ours(Some("todo_write"), Some(name)), "{name}");
		}
		for name in [
			"todo_write",
			"mcp__pattern__todo_write",
			"mcp__tern__read",
			"grep -rn todo_write app/tern/src",
		] {
			assert!(!is_ours(Some(name), None), "{name}");
			assert!(!is_ours(None, Some(name)), "{name}");
		}
		assert!(!is_ours(Some("Bash"), Some("tern todo_write")), "a command is no call of it");
	}

	#[test]
	fn only_calls_of_the_problem_tools_with_what_they_take_pass_for_them() {
		let report = json!({"title": "Login fails", "where": "a.rs:1"});
		let wrapped = json!({"server": "tern", "tool": "report_problem", "arguments": report});
		let named = |name: &str, input: &Value| keeps_problems(Some(name), None, Some(input));
		assert!(named("mcp__tern__report_problem", &report));
		assert!(keeps_problems(None, Some("report_problem (tern MCP Server)"), Some(&wrapped)));
		assert!(named("mcp__tern__problem_fixed", &json!({"id": 3, "how": "a check"})));
		assert!(keeps_problems(Some("tern-list_problems"), None, None));
		assert!(!named("mcp__tern__report_problem", &json!({})));
		assert!(!named("mcp__other__report_problem", &report));
		let shell = json!({"command": "tern list_problems"});
		assert!(!keeps_problems(None, Some("tern list_problems"), Some(&shell)));
		assert!(!keeps_problems(Some("Bash"), Some("tern list_problems"), None));
	}
}
