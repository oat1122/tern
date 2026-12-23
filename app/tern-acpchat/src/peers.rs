//! Which Claude Code session a message to another one goes to. Every running
//! session keeps `<config>/sessions/<pid>.json` with its name, its id and the
//! socket it hears on; `SendMessage` addresses it by any of them.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::mentions;

/// A running session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
	pid:    u32,
	id:     String,
	name:   Option<String>,
	/// The socket it hears on.
	socket: Option<String>,
}

impl Peer {
	pub fn name(&self) -> &str {
		self.name.as_deref().unwrap_or(&self.id)
	}

	/// Whether its socket is still there. One that crashed leaves its file, and
	/// its process id may be another program's by now.
	fn hears(&self) -> bool {
		self
			.socket
			.as_ref()
			.is_none_or(|socket| Path::new(socket).exists())
	}

	/// What `SendMessage` reaches it by, even if another has its name.
	pub fn address(&self) -> String {
		self
			.socket
			.as_ref()
			.map_or_else(|| self.name().to_owned(), |socket| format!("uds:{socket}"))
	}
}

/// The session id behind address `to` (a session's name, optionally with the
/// `[ref]` after it, its id, or `uds:<socket>`); `None` for anyone else, such
/// as a subagent.
pub fn session(to: &str) -> Option<String> {
	session_in(&dir()?, to)
}

/// The sessions in the blocks whose numbers (`Copy pane ID`) are in `text`, or
/// which it names ([`mentions`]), with those numbers. `block_of` says which
/// block a process runs in.
pub fn in_blocks(text: &str, block_of: fn(u32) -> Option<u64>) -> Vec<(u64, Peer)> {
	let mut blocks = block_numbers(text);
	blocks.extend(mentions::find(text).map(|chat| chat.block));
	if blocks.is_empty() {
		return Vec::new();
	}
	let mut found = dir().map_or_else(Vec::new, |dir| in_blocks_of(&dir, &blocks, block_of));
	found.retain(|(_, peer)| peer.hears());
	found
}

fn in_blocks_of(
	dir: &Path,
	blocks: &[u64],
	block_of: impl Fn(u32) -> Option<u64>,
) -> Vec<(u64, Peer)> {
	sessions(dir)
		.filter_map(|peer| {
			let block = block_of(peer.pid).filter(|block| blocks.contains(block))?;
			Some((block, peer))
		})
		.collect()
}

/// The numbers in `text` that can be a block's. Those of a window's first
/// blocks are small and could mean anything, so they are left out.
fn block_numbers(text: &str) -> Vec<u64> {
	text
		.split(|c: char| !c.is_ascii_digit())
		.filter_map(|digits| digits.parse().ok())
		.filter(|&number| number > u64::from(u32::MAX))
		.collect()
}

fn dir() -> Option<PathBuf> {
	let config = std::env::var_os("CLAUDE_CONFIG_DIR").map_or_else(
		|| std::env::home_dir().map(|home| home.join(".claude")),
		|dir| Some(PathBuf::from(dir)),
	)?;
	Some(config.join("sessions"))
}

fn sessions(dir: &Path) -> impl Iterator<Item = Peer> {
	std::fs::read_dir(dir)
		.into_iter()
		.flatten()
		.flatten()
		.map(|entry| entry.path())
		.filter(|path| path.extension().is_some_and(|ext| ext == "json"))
		.filter_map(|path| serde_json::from_slice::<Value>(&std::fs::read(path).ok()?).ok())
		.filter_map(|session| {
			let field = |key: &str| session.get(key).and_then(Value::as_str).map(str::to_owned);
			Some(Peer {
				pid:    u32::try_from(session.get("pid")?.as_u64()?).ok()?,
				id:     field("sessionId")?,
				name:   field("name"),
				socket: field("messagingSocketPath"),
			})
		})
}

fn session_in(dir: &Path, to: &str) -> Option<String> {
	let to = to.trim();
	let name = to.rsplit_once(" [").map_or(to, |(name, _)| name);
	let socket = to.strip_prefix("uds:");
	let mut found = sessions(dir)
		.filter(|peer| {
			peer.id == to
				|| peer.name.as_deref().is_some_and(|n| n == to || n == name)
				|| (socket.is_some() && peer.socket.as_deref() == socket)
		})
		.map(|peer| peer.id);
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

	#[test]
	fn a_block_number_in_a_prompt_finds_the_session_in_that_block() {
		let dir = tempfile::tempdir().unwrap();
		for (pid, name) in [(1, "Fix the build"), (2, "Docs")] {
			let session = serde_json::json!({"pid": pid, "sessionId": format!("s-{pid}"),
				"name": name, "messagingSocketPath": format!("/tmp/cc-socks/{pid}.sock")});
			std::fs::write(dir.path().join(format!("{pid}.json")), session.to_string()).unwrap();
		}
		let block_of = |pid: u32| Some(8_589_934_590 + u64::from(pid));
		let numbers = block_numbers("ส่งไปบอก 8589934592ให้เปิด L4 ก่อน 18:30 ภายใน 2 นาที");
		assert_eq!(numbers, [8_589_934_592]);
		let found = in_blocks_of(dir.path(), &numbers, block_of);
		let told: Vec<_> = found
			.iter()
			.map(|(block, peer)| (*block, peer.name(), peer.address()))
			.collect();
		assert_eq!(told, [(8_589_934_592, "Docs", "uds:/tmp/cc-socks/2.sock".to_owned())]);
	}
}
