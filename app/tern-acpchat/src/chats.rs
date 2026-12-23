//! The other chats open in this Tern, which the composer's `@` lists. The
//! window knows them; it is asked on another thread, as it may be busy.

use std::{
	sync::Arc,
	time::{Duration, Instant},
};

use flume::Receiver;
use stencil_thread::{Qos, Wake};

/// How long an answer is good for.
const FRESH: Duration = Duration::from_secs(2);

/// What an open chat is at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatState {
	/// Nothing: it takes a message at once.
	Idle,
	/// A turn.
	Working,
	/// A question to the user.
	Waiting,
}

/// A chat open in another block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenChat {
	/// The number of its block.
	pub block:     u64,
	/// The chat, as `<agent>:<session>`.
	pub chat:      String,
	/// What it is called.
	pub name:      String,
	/// The sign it wears: an icon's name.
	pub sign:      String,
	/// That sign in words, to find it by.
	pub sign_name: String,
	/// What it is at.
	pub state:     ChatState,
	/// Its agent's last reply, as Markdown.
	pub last:      String,
	/// Where it is, to tell two of one name apart: its folder.
	pub place:     String,
}

/// Asks the window for the chats open in its other blocks; `None` when it
/// cannot answer.
pub type ChatsHook = Arc<dyn Fn() -> Option<Vec<OpenChat>> + Send + Sync>;

/// The open chats as last answered.
#[derive(Default)]
pub struct Chats {
	list:   Vec<OpenChat>,
	asked:  Option<Instant>,
	answer: Option<Receiver<Option<Vec<OpenChat>>>>,
}

impl Chats {
	/// The chats last heard of.
	pub fn list(&self) -> &[OpenChat] {
		&self.list
	}

	/// Asks `hook` again, unless it was asked just now; `wake` follows the
	/// answer.
	pub fn ask(&mut self, hook: &ChatsHook, wake: Wake) {
		if self.answer.is_some() || self.asked.is_some_and(|at| at.elapsed() < FRESH) {
			return;
		}
		self.asked = Some(Instant::now());
		let (tx, rx) = flume::bounded(1);
		let hook = Arc::clone(hook);
		let asking = stencil_thread::blocking::run(Qos::User, move || {
			let _ = tx.send(hook());
			wake.wake();
		});
		match asking {
			Ok(()) => self.answer = Some(rx),
			Err(error) => tracing::warn!(%error, "cannot ask which chats are open"),
		}
	}

	/// Takes the answer once it is there; whether the chats changed.
	pub fn take(&mut self) -> bool {
		let Some(answer) = self.answer.as_ref().and_then(|rx| rx.try_recv().ok()) else {
			return false;
		};
		self.answer = None;
		// A window too busy to answer leaves what was known.
		let Some(list) = answer.filter(|list| *list != self.list) else {
			return false;
		};
		self.list = list;
		true
	}
}

/// What `reply` (Markdown) ends on: its last line of words, without marks.
pub fn last_line(reply: &str) -> Option<String> {
	reply.lines().rev().find_map(|line| {
		let line = line.trim();
		if line.starts_with("```") || line.starts_with('|') {
			return None;
		}
		let line = line.trim_start_matches(['#', '>', '-', '*', '+', ' ']);
		let plain: String = line
			.chars()
			.filter(|c| !matches!(c, '*' | '`' | '\u{0}'..='\u{1f}'))
			.collect();
		plain
			.chars()
			.any(char::is_alphanumeric)
			.then(|| plain.trim().to_owned())
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_reply_is_told_by_its_last_words() {
		let reply = "## ผล\n\n- **แก้ข้อ 47** ด้วย `main` แล้ว\n\n| a |\n|---|\n```\n";
		assert_eq!(last_line(reply).as_deref(), Some("แก้ข้อ 47 ด้วย main แล้ว"));
		assert_eq!(last_line("---\n"), None);
	}

	#[test]
	fn a_window_that_cannot_answer_leaves_the_chats_known() {
		let chat = OpenChat {
			block:     7,
			chat:      "claude:a".to_owned(),
			name:      "Docs".to_owned(),
			sign:      "sign-teal-anchor".to_owned(),
			sign_name: "Anchor".to_owned(),
			state:     ChatState::Idle,
			last:      String::new(),
			place:     String::new(),
		};
		let mut chats = Chats { list: vec![chat], ..Chats::default() };
		let (tx, rx) = flume::bounded(1);
		tx.send(None).expect("room");
		chats.answer = Some(rx);
		assert!(!chats.take());
		assert_eq!(chats.list().len(), 1);
	}
}
