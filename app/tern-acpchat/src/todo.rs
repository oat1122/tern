//! The to-do list tool Tern gives agents (`tern acp --todo-tool`): telling its
//! calls from others and reading the list off them. The chat keeps the list as
//! the turn's plan, like the plans agents send themselves, in place of a card
//! for each call.

use serde_json::Value;
use stencil_acp::acp;

/// The MCP server's name.
pub const SERVER: &str = "tern";
/// The tool's name.
pub const TOOL: &str = "todo_write";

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

/// Whether a call named `given` and titled `title` is the tool's. The title
/// counts only when the name doesn't tell: a shell call's is its command, which
/// may mention the tool.
pub(crate) fn is_ours(given: Option<&str>, title: Option<&str>) -> bool {
	match given {
		Some(name) if name != TOOL => names_it(name),
		_ => title.is_some_and(names_it),
	}
}

/// Whether `name` is the server's and the tool's name and nothing else. Agents
/// join them each their own way: `mcp__tern__todo_write`, `tern-todo_write`,
/// `todo_write (tern MCP Server)`.
fn names_it(name: &str) -> bool {
	let mut words = name
		.split(|c: char| !c.is_ascii_alphanumeric())
		.filter(|word| !word.is_empty());
	name.contains(TOOL)
		&& words.clone().any(|word| word == SERVER)
		&& words.all(|word| {
			matches!(word, SERVER | "todo" | "write")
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
	use super::is_ours;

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
}
