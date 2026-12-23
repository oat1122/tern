//! Completions for the composer (← Hermes `completion.tsx`): `/` at the
//! start of the draft lists local and agent commands, a `/name` further on the
//! agent's (its skills); an `@token` lists the other chats open in Tern
//! ([`crate::chats`]), then the working directory's files. A
//! caret-anchored list (`omp.autocomplete`): ↑/↓ move, Tab accepts, Enter
//! accepts a row that changes the token (else the draft is sent), Esc closes.
//! Once the draft reads `/command ` and the agent's command takes input, its
//! `input.hint` shows as ghost text until an argument is typed.

use std::{borrow::Cow, path::Path};

use stencil_acp::acp;
use stencil_textbuf::trigger::{self, Start};
use tern_sdk::{Key, Node, ui};

use crate::{
	chats::{self, ChatState, OpenChat},
	composer::Composer,
	files::Files,
	mentions,
	msg::Msg,
	overlay::{Action, item_key},
};

/// The completion list's key in `layer` (its events arrive as
/// `Msg::Overlay(KEY, …)`).
pub const KEY: &str = "complete";
/// The most rows offered.
const LIMIT: usize = 50;

/// One row.
struct Row {
	/// What replaces the token.
	text:   String,
	/// What the row shows.
	label:  String,
	/// A dim second column.
	detail: Option<String>,
	/// What it says at its end.
	value:  Option<String>,
	/// Its icon.
	icon:   Cow<'static, str>,
	/// The chat it stands for (`<agent>:<session>`).
	chat:   Option<String>,
}

impl Row {
	/// The row of `chat`: by its sign, then what it said last, its name
	/// (`placed`: and its folder) and what it is at.
	fn of(chat: &OpenChat, placed: bool) -> Self {
		let name = mentions::short(&chat.name);
		let detail = if placed && !chat.place.is_empty() {
			format!("{name} · {}", chat.place)
		} else {
			name.clone()
		};
		let state = match chat.state {
			ChatState::Idle => stencil_i18n::tr!("overlays_completion.chat_idle"),
			ChatState::Working => stencil_i18n::tr!("overlays_completion.chat_working"),
			ChatState::Waiting => stencil_i18n::tr!("overlays_completion.chat_waiting"),
		};
		let last = chats::last_line(&chat.last);
		Self {
			text:   format!("{} ", mentions::token(&chat.name, chat.block, &chat.sign)),
			detail: (last.is_some() || placed).then_some(detail),
			label:  last.unwrap_or(name),
			value:  Some(state.into_owned()),
			icon:   chat.sign.clone().into(),
			chat:   Some(chat.chat.clone()),
		}
	}
}

/// Whether typing `query` looks for `chat`: by its name, what it said last or
/// its sign.
fn finds(chat: &OpenChat, query: &str) -> bool {
	let query = query.to_lowercase();
	[&chat.name, &chat.sign_name]
		.into_iter()
		.map(|text| text.to_lowercase())
		.chain(chats::last_line(&chat.last).map(|text| text.to_lowercase()))
		.any(|text| text.contains(&query))
}

/// The `@` before the caret at the end of `before`, and whether only a chat can
/// follow it: a file's needs a space before it, while Thai and Chinese are
/// written without.
fn mention(before: &str) -> Option<(trigger::Match<'_>, bool)> {
	let find = |start| trigger::find(before, before.len(), "@", start, None);
	if let Some(found) = find(Start::Token) {
		return Some((found, false));
	}
	let found = find(Start::Anywhere)?;
	let prior = before[..found.range.start].chars().next_back()?;
	(!prior.is_ascii()).then_some((found, true))
}

/// The composer's completion list.
#[derive(Default)]
pub struct Completion {
	/// The rows; empty while closed.
	rows:     Vec<Row>,
	/// The highlighted row.
	selected: usize,
	/// The user moved the highlight since the rows' text was typed.
	moved:    bool,
	/// The text before the caret the rows answer.
	before:   String,
	/// Where an accepted row replaces the text before the caret (bytes).
	from:     usize,
	/// The query marked in the labels.
	query:    String,
	/// The text before the caret last looked at; `None` before the first.
	asked:    Option<String>,
	/// The input hint of the command the draft names, while no argument is
	/// typed.
	hint:     Option<String>,
}

/// The byte index of UTF-16 offset `at` in `text`.
fn byte_at(text: &str, at: usize) -> usize {
	let mut units = 0;
	for (i, c) in text.char_indices() {
		if units >= at {
			return i;
		}
		units += c.len_utf16();
	}
	text.len()
}

/// The UTF-16 length of `text`.
fn len16(text: &str) -> usize {
	text.encode_utf16().count()
}

/// The `input.hint` of the agent command `before` reads as `/name ` (one
/// space, no argument yet).
fn input_hint(before: &str, agent: &[acp::AvailableCommand]) -> Option<String> {
	let name = before.strip_circumfix('/', ' ')?;
	if name.is_empty() || name.contains(char::is_whitespace) {
		return None;
	}
	let command = agent.iter().find(|c| c.name == name)?;
	match command.input.as_ref()? {
		acp::AvailableCommandInput::Unstructured(input) => Some(input.hint.trim())
			.filter(|h| !h.is_empty())
			.map(str::to_owned),
		_ => None,
	}
}

impl Completion {
	/// Whether the list shows.
	pub const fn is_open(&self) -> bool {
		!self.rows.is_empty()
	}

	/// Looks again when the text before `composer`'s caret changed:
	/// `commands` (`(name, description)`) for a leading `/`, the open `chats`
	/// and the files of `cwd` for an `@token`. `agent` is the agent's command
	/// list: a `/name` after other text lists it, as only the agent reads that
	/// one, and a draft reading `/name ` for one with `input.hint` ghosts the
	/// hint.
	pub fn update(
		&mut self,
		composer: &Composer,
		commands: &[(String, String)],
		agent: &[acp::AvailableCommand],
		chats: &[OpenChat],
		files: &mut Files,
		cwd: &Path,
	) {
		let before = &composer.text[..byte_at(&composer.text, composer.cursor)];
		if self.asked.as_deref() == Some(before) {
			return;
		}
		self.asked = Some(before.to_owned());
		// The chats came in while the list was open: what the user stands on
		// stays under Enter.
		let kept = (self.moved && self.before == before)
			.then(|| self.rows.get(self.selected).map(|row| row.text.clone()))
			.flatten();
		self.moved = kept.is_some();
		self.rows.clear();
		self.selected = 0;
		self.hint = input_hint(before, agent);
		let theirs: Vec<(String, String)>;
		if let Some(found) = trigger::find(before, before.len(), "/", Start::Token, None) {
			let mut query = found.query;
			let start = found.range.start;
			let commands = if start == 0 {
				commands
			} else if query.is_empty() {
				// A slash between words.
				return;
			} else {
				theirs = agent
					.iter()
					.map(|c| (c.name.clone(), c.description.clone()))
					.collect();
				&theirs
			};
			let canonical;
			if let Some(skill) = query.strip_prefix("ck-")
				&& !commands.iter().any(|(name, _)| name.starts_with(query))
				&& commands.iter().any(|(name, _)| {
					name
						.strip_prefix("ck:")
						.is_some_and(|s| s.starts_with(skill))
				}) {
				canonical = format!("ck:{skill}");
				query = &canonical;
			}
			let ranked =
				stencil_textbuf::fuzzy::rank(commands.iter(), query, |(name, _)| name.as_str());
			self.rows = ranked
				.into_iter()
				.take(LIMIT)
				.map(|hit| Row {
					text:   format!("/{} ", hit.item.0),
					label:  hit.item.0.clone(),
					detail: (!hit.item.1.is_empty()).then(|| hit.item.1.clone()),
					value:  None,
					icon:   "slash".into(),
					chat:   None,
				})
				.collect();
			self.from = start;
			query.clone_into(&mut self.query);
		} else {
			let Some((found, only_chats)) = mention(before) else {
				return;
			};
			let start = found.range.start;
			let query = found.query;
			let twice = |chat: &OpenChat| chats.iter().filter(|c| c.name == chat.name).count() > 1;
			self.rows = chats
				.iter()
				.filter(|chat| finds(chat, query))
				.map(|chat| Row::of(chat, twice(chat)))
				.collect();
			let ranked = if only_chats {
				Vec::new()
			} else {
				stencil_textbuf::fuzzy::rank(files.list(cwd).iter(), query, |path| path.as_str())
			};
			self
				.rows
				.extend(ranked.into_iter().take(LIMIT).map(|hit| Row {
					text:   if hit.item.contains(char::is_whitespace)
						|| hit.item.contains(['\\', '\'', '"'])
					{
						format!("@'{}' ", hit.item.replace('\'', "'\\''"))
					} else {
						format!("@{} ", hit.item)
					},
					label:  hit.item.clone(),
					detail: None,
					value:  None,
					icon:   if hit.item.ends_with('/') {
						"folder".into()
					} else {
						"file".into()
					},
					chat:   None,
				}));
			self.from = start;
			query
				.rsplit('/')
				.next()
				.unwrap_or(query)
				.clone_into(&mut self.query);
		}
		before.clone_into(&mut self.before);
		let kept = kept.and_then(|text| self.rows.iter().position(|row| row.text == text));
		self.selected = kept.unwrap_or(0);
	}

	/// Whether the caret stands in an `@token`, which lists the open chats.
	pub fn wants_chats(composer: &Composer) -> bool {
		mention(&composer.text[..byte_at(&composer.text, composer.cursor)]).is_some()
	}

	/// The open chats changed: an open `@` list looks again.
	pub fn chats_changed(&mut self) {
		if self.asked.as_deref().is_some_and(|s| s.contains('@')) {
			self.asked = None;
		}
	}

	/// The chat the highlight stands on.
	pub fn pointed(&self) -> Option<&str> {
		self.rows.get(self.selected)?.chat.as_deref()
	}

	/// Agents may advertise commands after the user has already typed `/`.
	pub fn commands_changed(&mut self) {
		if self.asked.as_deref().is_some_and(|s| s.contains('/')) {
			self.asked = None;
		}
	}

	/// Hides the list until the text before the caret changes.
	pub fn dismiss(&mut self) {
		self.rows.clear();
	}

	/// The text before the caret with row `i` accepted.
	fn applied(&self, i: usize) -> Option<String> {
		let row = self.rows.get(i)?;
		Some(format!("{}{}", &self.before[..self.from], row.text))
	}

	/// The dim suffix the highlighted row would add at the caret, or the
	/// command's input hint while its argument is still empty.
	pub fn ghost(&self, composer: &Composer) -> String {
		if composer.cursor != len16(&composer.text) {
			return String::new();
		}
		if !self.is_open()
			&& let Some(hint) = &self.hint
			&& self.asked.as_deref() == Some(composer.text.as_str())
		{
			return hint.clone();
		}
		self
			.applied(self.selected)
			.and_then(|next| next.strip_prefix(composer.text.as_str()).map(str::to_owned))
			.unwrap_or_default()
	}

	/// Keys while the list is open; whether the key was used.
	pub fn key_press(&mut self, key: &Key, composer: &mut Composer) -> bool {
		if !self.is_open() {
			return false;
		}
		let count = self.rows.len();
		self.moved |= key.is("up") || key.is("down");
		if key.is("up") {
			self.selected = (self.selected + count - 1) % count;
			true
		} else if key.is("down") {
			self.selected = (self.selected + 1) % count;
			true
		} else if key.is("escape") {
			self.dismiss();
			true
		} else if key.is("tab") {
			self.accept(self.selected, composer)
		} else if key.is("enter") {
			// Enter on a row the draft already reads sends it.
			let changes = self
				.applied(self.selected)
				.is_some_and(|next| next.trim_end() != self.before.trim_end());
			if changes {
				self.accept(self.selected, composer)
			} else {
				self.dismiss();
				false
			}
		} else {
			false
		}
	}

	/// A click on the list: `Select` highlights a row, `Activate` accepts it.
	pub fn action(&mut self, action: &Action, composer: &mut Composer) {
		match action {
			Action::Select(item) => {
				if let Ok(i) = item_key(item).parse::<usize>() {
					self.selected = i;
					self.moved = true;
				}
			},
			Action::Activate(item) => {
				if let Ok(i) = item_key(item).parse::<usize>() {
					self.accept(i, composer);
				}
			},
			_ => {},
		}
	}

	/// Replaces the text before the caret with row `i` accepted; false when
	/// the rows answer older text than the draft's.
	fn accept(&mut self, i: usize, composer: &mut Composer) -> bool {
		let before = &composer.text[..byte_at(&composer.text, composer.cursor)];
		if before != self.before {
			return false;
		}
		let Some(row) = self.rows.get(i) else {
			return false;
		};
		let from = len16(&self.before[..self.from]);
		composer.splice(from, composer.cursor, &row.text);
		self.dismiss();
		true
	}

	/// The list's overlay for `layer`, anchored at `input`'s caret (none
	/// while closed).
	pub fn node(&self, input: &str) -> Option<Node<Msg>> {
		if !self.is_open() {
			return None;
		}
		let list_id = format!("layer.{KEY}.select.list");
		let msg = |action: Action| Msg::Overlay(KEY.to_owned(), action);
		let rows = self.rows.iter().enumerate().map(|(i, r)| {
			let mut item = ui::item(r.label.as_str()).key(i).icon(r.icon.as_ref());
			if let Some(detail) = &r.detail {
				item = item.detail(ui::span(detail.as_str()).style("dim"));
			}
			if let Some(value) = &r.value {
				item = item.value(value.as_str());
			}
			item
		});
		Some(
			ui::overlay()
				.anchor(ui::Anchor::Caret(input.to_owned()))
				.key(KEY)
				.role("omp.autocomplete")
				.child(
					ui::col().key("select").role("omp.select").child(
						ui::list()
							.key("list")
							.max_lines(8)
							.filter(self.query.as_str())
							.empty(if self.from > 0 {
								stencil_i18n::tr!("overlays_completion.no_files").into_owned()
							} else {
								stencil_i18n::tr!("overlays_completion.no_commands").into_owned()
							})
							.selected(format!("{list_id}.{}", self.selected))
							.on_select(move |item| msg(Action::Select(item.to_owned())))
							.on_activate(move |item| msg(Action::Activate(item.to_owned())))
							.children(rows),
					),
				)
				.into(),
		)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::history::History;

	/// A composer reading `text`, the caret at its end.
	fn composer(text: &str) -> Composer {
		let mut composer = Composer::new(History::default());
		composer.set(text, None);
		composer
	}

	/// The agent's `/review <file>` and plain `/compact`.
	fn agent() -> Vec<acp::AvailableCommand> {
		vec![
			acp::AvailableCommand::new("review", "Review a file").input(
				acp::AvailableCommandInput::Unstructured(acp::UnstructuredCommandInput::new(
					"file to review",
				)),
			),
			acp::AvailableCommand::new("compact", "Compact the context"),
		]
	}

	/// The ghost text after `text` is looked at.
	fn ghost(text: &str) -> String {
		let mut completion = Completion::default();
		let composer = composer(text);
		let commands = [("review".to_owned(), "Review a file".to_owned())];
		completion.update(&composer, &commands, &agent(), &[], &mut Files::default(), Path::new("/"));
		completion.ghost(&composer)
	}

	#[test]
	fn a_chosen_command_ghosts_its_input_hint_until_an_argument_is_typed() {
		assert_eq!(ghost("/review "), "file to review");
		assert_eq!(ghost("/review a"), "");
		assert_eq!(ghost("/compact "), "", "no input, no hint");
		assert_eq!(ghost("/review"), " ", "the list's own ghost while typing the name");
	}

	#[test]
	fn a_dashed_skill_name_finds_its_namespaced_command_and_late_commands_reopen_the_list() {
		let mut completion = Completion::default();
		let composer = composer("/ck-co");
		completion.update(&composer, &[], &[], &[], &mut Files::default(), Path::new("/"));
		assert!(!completion.is_open(), "the agent listed nothing yet");
		let commands =
			[("ck:cook".to_owned(), "Cook".to_owned()), ("cost".to_owned(), String::new())];
		completion.commands_changed();
		completion.update(&composer, &commands, &[], &[], &mut Files::default(), Path::new("/"));
		assert_eq!(completion.rows.first().map(|r| r.label.as_str()), Some("ck:cook"));
	}

	#[test]
	fn a_skill_is_offered_after_a_dropped_path_and_other_text() {
		let offered = |text: &str| {
			let mut completion = Completion::default();
			let mut composer = composer(text);
			let own = [("model".to_owned(), String::new())];
			completion.update(&composer, &own, &agent(), &[], &mut Files::default(), Path::new("/"));
			completion
				.key_press(&Key::named("tab"), &mut composer)
				.then_some(composer.text)
		};
		assert_eq!(
			offered("/tmp/T/Shot\\ 1.png\n\nplease use /reviw").as_deref(),
			Some("/tmp/T/Shot\\ 1.png\n\nplease use /review ")
		);
		assert_eq!(offered("this and /"), None);
		assert_eq!(offered("see /tmp/T/a.png"), None);
		assert_eq!(offered("use /model"), None, "the chat's own only run at the start");
	}

	#[test]
	fn accepting_a_file_with_spaces_mentions_only_the_selected_file() {
		let dir = tempfile::tempdir().unwrap();
		let root = dir.path();
		std::fs::write(root.join("a.mp3"), b"audio").unwrap();
		std::fs::write(root.join("a.mp3 notes.pdf"), b"%PDF").unwrap();
		let mut composer = composer("see @notes");
		let mut completion = Completion::default();
		completion.update(&composer, &[], &[], &[], &mut Files::default(), root);
		assert!(completion.key_press(&Key::named("tab"), &mut composer));
		let prompt =
			crate::prompt::build(&composer.text, root, Vec::new(), &acp::PromptCapabilities::new());
		assert!(matches!(prompt.media.as_slice(), [file] if file.name == "a.mp3 notes.pdf"));
	}

	/// Chats named after `names`, the first in block 5000000001.
	fn open(names: &[&str]) -> Vec<OpenChat> {
		let chat = |(i, name): (usize, &&str)| OpenChat {
			block:     5_000_000_001 + i as u64,
			chat:      format!("claude:{i}"),
			name:      (*name).to_owned(),
			sign:      "sign-teal-anchor".to_owned(),
			sign_name: "Teal anchor".to_owned(),
			state:     ChatState::Idle,
			last:      format!("Done with {i}."),
			place:     format!("folder{i}"),
		};
		names.iter().enumerate().map(chat).collect()
	}

	#[test]
	fn at_lists_the_open_chats_before_the_files_and_names_the_one_accepted() {
		let dir = tempfile::tempdir().unwrap();
		std::fs::write(dir.path().join("docs.md"), b"x").unwrap();
		let chats = open(&["Fix", "Docs"]);
		let mut completion = Completion::default();
		let mut look = |text: &str| {
			let composer = composer(text);
			completion.update(&composer, &[], &[], &chats, &mut Files::default(), dir.path());
			let labels: Vec<_> = completion.rows.iter().map(|r| r.label.clone()).collect();
			(labels, completion.pointed().map(str::to_owned))
		};
		let (labels, pointed) = look("tell @");
		assert_eq!(labels, ["Done with 0.", "Done with 1.", "docs.md"]);
		assert_eq!(pointed.as_deref(), Some("claude:0"));
		assert_eq!(look("tell @docs").0, ["Done with 1.", "docs.md"]);
		assert_eq!(look("tell @anchor").0, ["Done with 0.", "Done with 1."]);
		assert_eq!(look("ส่งให้@").0, ["Done with 0.", "Done with 1."], "Thai has no spaces");
		assert!(look("me@example").0.is_empty());

		let mut composer = composer("tell @docs");
		completion.update(&composer, &[], &[], &chats, &mut Files::default(), dir.path());
		assert!(completion.key_press(&Key::named("enter"), &mut composer));
		assert_eq!(composer.text, "tell [Docs](chat://5000000002/sign-teal-anchor) ");
	}

	#[test]
	fn chats_that_come_in_late_leave_the_highlight_where_the_user_moved_it() {
		let composer = composer("@");
		let mut completion = Completion::default();
		let mut chats = open(&["One", "Two"]);
		let nowhere = Path::new("/nowhere");
		completion.update(&composer, &[], &[], &[], &mut Files::default(), nowhere);
		completion.chats_changed();
		completion.update(&composer, &[], &[], &chats, &mut Files::default(), nowhere);
		assert_eq!(completion.pointed(), Some("claude:0"));
		completion.key_press(&Key::named("down"), &mut Composer::new(History::default()));
		chats.remove(0);
		completion.chats_changed();
		completion.update(&composer, &[], &[], &chats, &mut Files::default(), nowhere);
		assert_eq!(completion.pointed(), Some("claude:1"));
	}

	#[test]
	fn two_chats_of_one_name_show_their_folders() {
		let rows: Vec<_> = {
			let mut completion = Completion::default();
			let chats = open(&["Docs", "Docs", "Fix"]);
			let nowhere = Path::new("/nowhere");
			completion.update(&composer("@"), &[], &[], &chats, &mut Files::default(), nowhere);
			completion
				.rows
				.into_iter()
				.filter_map(|r| r.detail)
				.collect()
		};
		assert_eq!(rows, ["Docs · folder0", "Docs · folder1", "Fix"]);
	}

	#[test]
	fn accepting_the_row_leads_to_the_hint() {
		let mut completion = Completion::default();
		let mut composer = composer("/rev");
		let commands = [("review".to_owned(), "Review a file".to_owned())];
		let agent = agent();
		completion.update(&composer, &commands, &agent, &[], &mut Files::default(), Path::new("/"));
		assert!(completion.key_press(&Key::named("tab"), &mut composer));
		assert_eq!(composer.text, "/review ");
		completion.update(&composer, &commands, &agent, &[], &mut Files::default(), Path::new("/"));
		assert_eq!(completion.ghost(&composer), "file to review");
	}
}
