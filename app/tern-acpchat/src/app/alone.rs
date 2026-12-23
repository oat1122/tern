//! What a chat answers for a user who is not there.
//!
//! A chat started with `--alone` belongs to a team that works by itself, on
//! what the user approved beforehand: some paths in its folder. A request
//! inside that is allowed, once each time; anything else is turned down, so
//! that no prompt keeps the work waiting until the morning. When in doubt it is
//! turned down: the agent can do it another way or leave the task to the user.
//! [`crate::prompt::alone_mode`] tells it these rules beforehand.
//!
//! A shell line is allowed when it is known to be harmless, not when nothing
//! bad is found in it: [`line`] takes it apart, and [`programs`] lists the
//! programs, subcommands and options that may run. Its words are all that is
//! looked at. What a project's own test, build script or commit hook does once
//! it runs is up to whoever wrote it, and the agent may be who did: that is no
//! sandbox. Paths are followed through symlinks as they are when the agent
//! asks.
//!
//! None of it helps with an agent that does not ask, so such a chat works only
//! in the mode in which its agent does ([`asking`]).

use std::{
	io,
	path::{Component, Path, PathBuf},
	process::{Command, Stdio},
};

use serde_json::{Value, json};
use stencil_acp::acp;

use crate::{
	model::{Block, Entry},
	transcript::Transcript,
};

mod line;
mod programs;

use programs::Shell;

/// Nothing if it is allowed, else why not, for the agent.
type Checked = Result<(), String>;

/// Files that decide what an agent or git may do or runs by itself: never
/// changed, whatever was approved.
const KEPT: [&str; 4] = [".git", ".claude", ".codex", ".mcp.json"];

/// What a shell call's input may say; anything else could widen what it does.
const CALL: [&str; 15] = [
	"command",
	"cmd",
	"cwd",
	"workdir",
	"description",
	"title",
	"justification",
	"explanation",
	"timeout",
	"timeout_ms",
	"yield_time_ms",
	"max_output_tokens",
	"run_in_background",
	"dangerouslyDisableSandbox",
	"login",
];

/// The keys under which a call's input names a file.
const NAMES: [&str; 11] = [
	"file_path",
	"filePath",
	"path",
	"file",
	"filename",
	"notebook_path",
	"target_file",
	"source",
	"destination",
	"old_path",
	"new_path",
];

/// What the user approved beforehand.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Alone {
	/// The folder the chat works in.
	pub dir:   PathBuf,
	/// What may change there; empty: all of it.
	pub files: Vec<String>,
}

/// The mode in which `agent` asks before it does what its user did not allow
/// it; for one Tern does not know, the mode its launch names. `None`: nobody
/// can say.
pub(super) fn asking<'a>(agent: &str, named: Option<&'a str>) -> Option<&'a str> {
	match agent {
		"claude" => Some("default"),
		"codex" => Some("read-only"),
		_ => named,
	}
}

/// Has Tern's program `exe` write `text` in the room of the team this chat is
/// in.
pub(super) fn tell_team(exe: &str, text: &str) {
	let told = Command::new(exe)
		.args(["team", "send", "User", text])
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.status();
	match told {
		Ok(status) if status.success() => {},
		Ok(status) => tracing::warn!(%status, text, "the team did not take a message"),
		Err(err) => tracing::warn!(%err, text, "could not write to the team"),
	}
}

impl Alone {
	/// The answer to `request`, whose call the `transcript` may know more of.
	/// Why it is turned down goes along (`_meta.tern.refused`).
	pub fn answer(
		&self,
		transcript: &Transcript,
		request: &acp::RequestPermissionRequest,
	) -> acp::RequestPermissionOutcome {
		let checked = self.allows(transcript, request);
		let kinds = if checked.is_ok() {
			[acp::PermissionOptionKind::AllowOnce].as_slice()
		} else {
			&[acp::PermissionOptionKind::RejectOnce, acp::PermissionOptionKind::RejectAlways]
		};
		let mut options = kinds
			.iter()
			.filter_map(|kind| request.options.iter().find(|option| option.kind == *kind));
		let Some(option) = options.next() else {
			return acp::RequestPermissionOutcome::Cancelled;
		};
		let mut chosen = acp::SelectedPermissionOutcome::new(option.option_id.clone());
		if let Err(why) = checked {
			let mut meta = acp::Meta::new();
			meta.insert("tern".to_owned(), json!({ "refused": why }));
			chosen = chosen.meta(meta);
		}
		acp::RequestPermissionOutcome::Selected(chosen)
	}

	fn allows(&self, transcript: &Transcript, request: &acp::RequestPermissionRequest) -> Checked {
		let call = &request.tool_call;
		let known = transcript.tool(&call.tool_call_id.0);
		let fields = &call.fields;
		let kind = fields
			.kind
			.or_else(|| known.map(|tool| tool.kind))
			.ok_or("it does not say what it does")?;
		let asked = fields.raw_input.as_ref();
		let inputs = [asked, known.and_then(|tool| tool.raw_input.as_ref())];
		let inputs = || inputs.into_iter().flatten();

		// Whatever kind it calls itself, a command is judged as one.
		let mut runs = inputs()
			.filter(|input| commands(input).is_some())
			.peekable();
		if kind == acp::ToolKind::Execute || runs.peek().is_some() {
			if runs.peek().is_none() {
				return Err("it does not say what it runs".into());
			}
			if let Some(input) = asked.or_else(|| inputs().next()) {
				plain_call(input)?;
			}
			let moved = moved(self, transcript, &call.tool_call_id.0);
			return runs.try_for_each(|input| self.may_run(input, moved));
		}

		let contents = [fields.content.as_deref(), known.map(|tool| &tool.content[..])];
		let changed = contents
			.into_iter()
			.flatten()
			.flatten()
			.filter_map(|content| match content {
				acp::ToolCallContent::Diff(diff) => Some(diff.path.clone()),
				_ => None,
			});
		let places = [fields.locations.as_deref(), known.map(|tool| &tool.locations[..])];
		let places = places.into_iter().flatten().flatten();
		let mut paths: Vec<PathBuf> = places.map(|at| at.path.clone()).chain(changed).collect();
		paths.extend(inputs().flat_map(named));
		let mut paths = paths.iter();
		match kind {
			acp::ToolKind::Think => paths.try_for_each(|path| self.inside(&self.dir, path)),
			acp::ToolKind::Read if paths.len() == 0 => Err("it does not say what it reads".into()),
			acp::ToolKind::Read | acp::ToolKind::Search => {
				inputs().try_for_each(|input| self.looks_inside(input))?;
				paths.try_for_each(|path| self.inside(&self.dir, path))
			},
			acp::ToolKind::Edit | acp::ToolKind::Move if paths.len() > 0 => {
				paths.try_for_each(|path| self.may_change(&self.dir, path))
			},
			acp::ToolKind::Delete if paths.len() > 0 => {
				paths.try_for_each(|path| self.may_remove(&self.dir, path))
			},
			acp::ToolKind::Edit | acp::ToolKind::Move | acp::ToolKind::Delete => {
				Err("it does not say which file it changes".into())
			},
			_ => {
				Err("only reading, editing and shell commands are allowed while nobody is there".into())
			},
		}
	}

	/// Whether the pattern of a search in `input` stays in the folder.
	fn looks_inside(&self, input: &Value) -> Checked {
		for key in ["pattern", "glob"] {
			let pattern = input.get(key).and_then(Value::as_str).unwrap_or_default();
			let up = pattern.split('/').any(|part| part == "..");
			if up || pattern.starts_with('~') {
				return Err(format!("`{pattern}` leads out of the folder"));
			}
			if pattern.starts_with('/') {
				self.inside(&self.dir, Path::new(pattern))?;
			}
		}
		Ok(())
	}

	/// Whether the command in a shell call's `input` stays in what was approved
	/// as far as its words say. The shell may have been `moved` to another
	/// folder.
	fn may_run(&self, input: &Value, moved: bool) -> Checked {
		let cwd = ["cwd", "workdir"]
			.iter()
			.find_map(|key| input.get(key)?.as_str());
		let at = match cwd {
			Some(cwd) => self.dir.join(self.within(&self.dir, Path::new(cwd))?),
			None => self.dir.clone(),
		};
		let shell = Shell::new(self, at);
		match commands(input).ok_or("it does not say what it runs")? {
			Commands::Line(line) => {
				if moved && cwd.is_none() && !programs::says_where(line) {
					return Err(format!(
						"an earlier command changed the shell's folder: begin with `cd {} && `",
						self.dir.display()
					));
				}
				shell.line(line, 0)
			},
			Commands::Words(words) => shell.words(&words),
		}
	}

	/// `path`, named from folder `at`, as one in the chat's folder, with every
	/// symlink on the way followed.
	///
	/// # Errors
	/// When it is outside, or may be.
	fn within(&self, at: &Path, path: &Path) -> Result<PathBuf, String> {
		let shown = path.display();
		if path.components().any(|part| part == Component::ParentDir) {
			return Err(format!("`{shown}` has a `..`: name paths from the folder"));
		}
		let found = real(&at.join(path)).zip(real(&self.dir));
		found
			.and_then(|(path, dir)| Some(path.strip_prefix(dir).ok()?.to_path_buf()))
			.ok_or_else(|| format!("`{shown}` is not in the folder {}", self.dir.display()))
	}

	fn inside(&self, at: &Path, path: &Path) -> Checked {
		self.within(at, path).map(drop)
	}

	/// The approved paths, as [`Self::within`] tells them; one that leads
	/// elsewhere approves nothing.
	fn approved(&self) -> impl Iterator<Item = PathBuf> {
		self
			.files
			.iter()
			.filter_map(|file| self.within(&self.dir, Path::new(file)).ok())
	}

	/// Whether `path`, named from folder `at`, may be written.
	fn may_change(&self, at: &Path, path: &Path) -> Checked {
		let found = self.within(at, path)?;
		let shown = path.display();
		if found.as_os_str().is_empty() {
			return Err(format!("`{shown}` is the whole folder: name what to change in it"));
		}
		let named = path.strip_prefix(&self.dir).unwrap_or(path);
		if is_kept(&found) || (named.is_relative() && is_kept(named)) {
			return Err(format!("`{shown}` belongs to git or to an agent's own settings"));
		}
		if self.files.is_empty() || self.approved().any(|file| found.starts_with(file)) {
			return Ok(());
		}
		Err(format!("the user approved changes in {} only, not `{shown}`", self.files.join(", ")))
	}

	/// Whether `path`, named from folder `at`, may be deleted or moved away.
	fn may_remove(&self, at: &Path, path: &Path) -> Checked {
		self.may_change(at, path)?;
		let found = self.within(at, path)?;
		if self.dir.join(&found).is_dir() && self.approved().any(|file| file == found) {
			return Err(format!(
				"`{}` is all of what the user approved: name what to remove in it",
				path.display()
			));
		}
		Ok(())
	}
}

/// Where `path` is once every symlink is followed. What does not exist yet is
/// where it would be made; `None` when that can't be told.
fn real(path: &Path) -> Option<PathBuf> {
	let (mut at, mut rest) = (path, Vec::new());
	loop {
		match at.canonicalize() {
			Ok(found) => return Some(rest.iter().rev().fold(found, |path, part| path.join(part))),
			// A link to nothing: whatever is written there is made elsewhere.
			Err(_) if at.is_symlink() => return None,
			Err(err) if err.kind() == io::ErrorKind::NotFound => {
				rest.push(at.file_name()?);
				at = at.parent()?;
			},
			Err(_) => return None,
		}
	}
}

/// Whether a part of `path` is one of [`KEPT`], in any spelling a file system
/// takes for it: other cases, invisible letters, Windows' short names, and
/// dots, spaces or a stream behind it.
fn is_kept(path: &Path) -> bool {
	path.components().any(|part| {
		let name = part.as_os_str().to_string_lossy();
		let name: String = name.chars().filter(char::is_ascii_graphic).collect();
		let name = name.split(':').next().unwrap_or_default();
		let name = name.trim_end_matches('.').to_ascii_lowercase();
		KEPT.contains(&name.as_str()) || name.starts_with("git~")
	})
}

/// The paths a tool call's `input` names.
fn named(input: &Value) -> impl Iterator<Item = PathBuf> {
	NAMES
		.iter()
		.filter_map(|key| input.get(key)?.as_str())
		.map(PathBuf::from)
}

/// What a shell call runs.
enum Commands<'a> {
	/// A line for a shell.
	Line(&'a str),
	/// A program and its arguments.
	Words(Vec<&'a str>),
}

/// The command in a tool call's `input`, if it has one.
fn commands(input: &Value) -> Option<Commands<'_>> {
	match input.get("command").or_else(|| input.get("cmd"))? {
		Value::String(line) => Some(Commands::Line(line)),
		Value::Array(words) => {
			let words: Option<Vec<&str>> = words.iter().map(Value::as_str).collect();
			words.map(Commands::Words)
		},
		_ => None,
	}
}

/// Whether shell call `input` asks for no more than to run a command.
fn plain_call(input: &Value) -> Checked {
	let fields = input.as_object().ok_or("it does not say what it runs")?;
	for (key, value) in fields {
		let off = matches!(value, Value::Null | Value::Bool(false));
		if !off && key == "dangerouslyDisableSandbox" {
			return Err("commands run in the sandbox while nobody is there".into());
		}
		if !off && !CALL.contains(&key.as_str()) {
			return Err(format!("a command that also asks for `{key}` is not allowed"));
		}
	}
	Ok(())
}

/// Whether a command before call `id` may have left the agent's shell in
/// another folder than its own: some keep one shell for all of them.
fn moved(alone: &Alone, transcript: &Transcript, id: &str) -> bool {
	let mut moved = false;
	for item in transcript.items() {
		let Entry::Turn(turn) = &item.entry else {
			continue;
		};
		for block in &turn.blocks {
			let Block::Tool(tool) = block else {
				continue;
			};
			let input = tool.raw_input.as_ref().filter(|_| tool.id != id);
			if let Some(Commands::Line(line)) = input.and_then(commands) {
				moved = programs::ends_elsewhere(alone, line).unwrap_or(moved);
			}
		}
	}
	moved
}

#[cfg(all(test, unix))]
mod tests;
