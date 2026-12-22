//! Which Claude Code session a message to another one goes to. Every running
//! session keeps `<config>/sessions/<pid>.json` with its name, its id and the
//! socket it hears on; `SendMessage` addresses it by any of them.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// The session id behind address `to` (a session's name, optionally with the
/// `[ref]` after it, its id, or `uds:<socket>`); `None` for anyone else, such
/// as a subagent.
pub fn session(to: &str) -> Option<String> {
	let config = std::env::var_os("CLAUDE_CONFIG_DIR").map_or_else(
		|| std::env::home_dir().map(|home| home.join(".claude")),
		|dir| Some(PathBuf::from(dir)),
	)?;
	session_in(&config.join("sessions"), to)
}

fn session_in(dir: &Path, to: &str) -> Option<String> {
	let to = to.trim();
	let name = to.rsplit_once(" [").map_or(to, |(name, _)| name);
	let socket = to.strip_prefix("uds:");
	let mut found = std::fs::read_dir(dir)
		.ok()?
		.flatten()
		.map(|entry| entry.path())
		.filter(|path| path.extension().is_some_and(|ext| ext == "json"))
		.filter_map(|path| serde_json::from_slice::<Value>(&std::fs::read(path).ok()?).ok())
		.filter_map(|session| {
			let field = |key: &str| session.get(key).and_then(Value::as_str);
			let id = field("sessionId")?;
			let hit = id == to
				|| field("name").is_some_and(|n| n == to || n == name)
				|| (socket.is_some() && field("messagingSocketPath") == socket);
			hit.then(|| id.to_owned())
		});
	let id = found.next()?;
	// A name two sessions share says nothing.
	found.all(|other| other == id).then_some(id)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_session_is_found_by_its_name_id_or_socket_unless_two_share_the_name() {
		let dir = tempfile::tempdir().unwrap();
		let add = |pid: u32, id: &str, name: &str| {
			let session = serde_json::json!({"pid": pid, "sessionId": id, "name": name,
				"messagingSocketPath": format!("/tmp/cc-socks/{pid}.sock")});
			std::fs::write(dir.path().join(format!("{pid}.json")), session.to_string()).unwrap();
		};
		add(1, "s-1", "Fix the build");
		add(2, "s-2", "Docs");
		add(3, "s-3", "Docs");
		std::fs::write(dir.path().join("1.key"), "secret").unwrap();
		let find = |to: &str| session_in(dir.path(), to);
		assert_eq!(find("Fix the build").as_deref(), Some("s-1"));
		assert_eq!(find("Fix the build [a1b2]").as_deref(), Some("s-1"));
		assert_eq!(find("uds:/tmp/cc-socks/2.sock").as_deref(), Some("s-2"));
		assert_eq!(find("s-3").as_deref(), Some("s-3"));
		assert_eq!(find("Docs"), None);
		assert_eq!(find("researcher"), None);
	}
}
