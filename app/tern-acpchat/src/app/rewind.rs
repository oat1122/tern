//! Rewinding the chat to a prompt (a user card's Edit, Esc Esc): the chat
//! goes on from right before it, the prompt's text back in the composer to
//! edit and send again.

use super::App;
use crate::{model::Tone, transcript::Rewind};

impl App {
	/// Prefer a native cut. A whole-session fork would leak later turns into
	/// the edited conversation, so otherwise start fresh with the prefix.
	pub(super) fn rewind(&mut self, entry: usize) {
		let Some(text) = self.transcript.user_text(entry).map(str::to_owned) else {
			return;
		};
		if self.prompts.turn.is_some() {
			self
				.transcript
				.notice(Tone::Info, stencil_i18n::tr!("app_rewind.stop_the_turn_first").into_owned());
			return;
		}
		if !self.running() {
			return;
		}
		let can_cut = self.launch.agent.launch.supports_message_cut()
			&& self.agent.can_fork()
			&& self.agent.caps().is_some_and(|c| c.load_session);
		match self.transcript.rewind_point(entry, can_cut) {
			Some(Rewind::Start) => self.new_session(),
			Some(Rewind::WithContext(keep)) => self.new_session_with_prefix(keep),
			Some(Rewind::At(point)) => {
				let Some(id) = self.session.id.clone() else {
					return;
				};
				self.fork_session(id, Some(&point));
			},
			None => return,
		}
		// What was queued to follow the old conversation comes after it.
		let mut draft = text;
		for prompt in std::mem::take(&mut self.prompts.queue) {
			if !prompt.text.is_empty() {
				draft.push('\n');
				draft.push_str(&prompt.text);
			}
			for attachment in prompt.attachments {
				self.draft.composer.attach(attachment);
			}
		}
		self.draft.composer.set(draft, None);
	}
}
