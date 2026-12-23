//! What a chat answers for a user who is not there.
//!
//! A chat started with `--alone` belongs to a team that works by itself, on
//! what the user approved beforehand: some paths in its folder. A request
//! inside that is allowed, once each time; anything else is turned down, so
//! that no prompt keeps the work waiting until the morning. When in doubt it is
//! turned down: the agent can do it another way or leave the task to the user.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;
use stencil_acp::acp;

use crate::transcript::Transcript;

/// Programs whose work reaches past the folder, can't be taken back, or is to
/// run another.
const FAR: [&str; 47] = [
	"sudo",
	"doas",
	"su",
	"ssh",
	"scp",
	"sftp",
	"rsync",
	"ftp",
	"nc",
	"eval",
	"exec",
	"source",
	".",
	"xargs",
	"env",
	"nohup",
	"timeout",
	"nice",
	"command",
	"builtin",
	"parallel",
	"npx",
	"bunx",
	"pnpx",
	"uvx",
	"brew",
	"apt",
	"apt-get",
	"osascript",
	"launchctl",
	"crontab",
	"at",
	"systemctl",
	"shutdown",
	"reboot",
	"dd",
	"mkfs",
	"diskutil",
	"security",
	"defaults",
	"kill",
	"pkill",
	"killall",
	"kubectl",
	"terraform",
	"vercel",
	"wrangler",
];
/// Programs that take any code as an argument.
const CODE: [&str; 11] =
	["sh", "bash", "zsh", "fish", "dash", "python", "python3", "node", "ruby", "perl", "bun"];
/// Programs that change the files they are given.
const WRITES: [&str; 11] =
	["rm", "rmdir", "mv", "cp", "ln", "tee", "touch", "truncate", "chmod", "mkdir", "install"];
/// Programs that also add and remove a project's libraries, and how.
const PACKAGES: [&str; 11] =
	["npm", "pnpm", "yarn", "bun", "pip", "pip3", "uv", "cargo", "gem", "go", "composer"];
const LIBRARIES: [&str; 9] =
	["install", "i", "add", "remove", "uninstall", "update", "upgrade", "get", "require"];
/// What git does that loses work nobody committed, or reaches past the folder.
const GIT: [&str; 14] = [
	"reset",
	"clean",
	"checkout",
	"restore",
	"stash",
	"rebase",
	"filter-branch",
	"gc",
	"reflog",
	"config",
	"remote",
	"--force",
	"--discard-changes",
	"-D",
];
/// Words that send what was made somewhere, or delete what is found, after any
/// program.
const NEVER: [&str; 11] = [
	"push", "publish", "deploy", "upload", "login", "logout", "-exec", "-execdir", "-ok", "-delete",
	"-f",
];

/// What the user approved beforehand.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Alone {
	/// The folder the chat works in.
	pub dir:   PathBuf,
	/// What may change there; empty: all of it.
	pub files: Vec<String>,
}

impl Alone {
	/// The answer to `request`, whose call the `transcript` may know more of.
	pub fn answer(
		&self,
		transcript: &Transcript,
		request: &acp::RequestPermissionRequest,
	) -> acp::RequestPermissionOutcome {
		let kinds = if self.allows(transcript, request) {
			[acp::PermissionOptionKind::AllowOnce].as_slice()
		} else {
			&[acp::PermissionOptionKind::RejectOnce, acp::PermissionOptionKind::RejectAlways]
		};
		let mut options = kinds
			.iter()
			.filter_map(|kind| request.options.iter().find(|option| option.kind == *kind));
		options
			.next()
			.map_or(acp::RequestPermissionOutcome::Cancelled, |option| {
				acp::RequestPermissionOutcome::Selected(acp::SelectedPermissionOutcome::new(
					option.option_id.clone(),
				))
			})
	}

	fn allows(&self, transcript: &Transcript, request: &acp::RequestPermissionRequest) -> bool {
		let call = &request.tool_call;
		let known = transcript.tool(&call.tool_call_id.0);
		let fields = &call.fields;
		let Some(kind) = fields.kind.or_else(|| known.map(|tool| tool.kind)) else {
			return false;
		};
		let input = fields
			.raw_input
			.as_ref()
			.or_else(|| known.and_then(|tool| tool.raw_input.as_ref()));
		let mut paths: Vec<PathBuf> = fields
			.locations
			.as_ref()
			.or_else(|| known.map(|tool| &tool.locations))
			.into_iter()
			.flatten()
			.map(|at| at.path.clone())
			.collect();
		paths.extend(input.map(named).unwrap_or_default());
		match kind {
			acp::ToolKind::Read | acp::ToolKind::Search | acp::ToolKind::Think => {
				paths.iter().all(|path| self.inside(path))
			},
			acp::ToolKind::Edit | acp::ToolKind::Delete | acp::ToolKind::Move => {
				!paths.is_empty() && paths.iter().all(|path| self.may_change(path))
			},
			acp::ToolKind::Execute => input
				.and_then(command)
				.is_some_and(|command| self.may_run(&command)),
			_ => false,
		}
	}

	/// `path` as one in the folder, without `.` and `..`; `None` outside it.
	fn within(&self, path: &Path) -> Option<PathBuf> {
		let path = if path.is_absolute() {
			path.strip_prefix(&self.dir).ok()?
		} else {
			path
		};
		let mut parts = path
			.components()
			.filter(|part| !matches!(part, Component::CurDir));
		let plain = parts
			.clone()
			.all(|part| matches!(part, Component::Normal(_)));
		plain.then(|| parts.by_ref().collect())
	}

	fn inside(&self, path: &Path) -> bool {
		self.within(path).is_some()
	}

	/// Whether `path` was approved. Git's own files never are.
	fn may_change(&self, path: &Path) -> bool {
		self.within(path).is_some_and(|path| {
			!path.components().any(|part| part.as_os_str() == ".git")
				&& (self.files.is_empty()
					|| self.files.iter().any(|file| {
						self
							.within(Path::new(file.trim_end_matches('/')))
							.is_some_and(|file| path.starts_with(file))
					}))
		})
	}

	/// Whether shell line `command` stays in what was approved as far as its
	/// words say: no path elsewhere, no words or code made while it runs, no
	/// program that reaches further.
	fn may_run(&self, command: &str) -> bool {
		let Some(programs) = split(command) else {
			return false;
		};
		!programs.is_empty()
			&& programs.iter().all(|(words, targets)| {
				self.may_do(words) && targets.iter().all(|to| self.may_write(to))
			})
	}

	fn may_write(&self, target: &str) -> bool {
		target == "/dev/null" || self.may_change(Path::new(target))
	}

	fn may_do(&self, words: &[String]) -> bool {
		// `NAME=value` before a program sets its environment.
		let set = |word: &&String| word.split_once('=').is_some_and(|(name, _)| is_name(name));
		let mut words = words.iter().skip_while(set);
		let Some(path) = words.next() else {
			return false;
		};
		let program = path.rsplit('/').next().unwrap_or(path);
		if FAR.contains(&program) || (path.contains('/') && !self.inside(Path::new(path))) {
			return false;
		}
		let banned = |word: &str| {
			let short = word.starts_with('-') && !word.starts_with("--");
			NEVER.contains(&word)
				|| (program == "git" && GIT.contains(&word))
				|| (program == "sed" && short && word.contains('i'))
				|| (PACKAGES.contains(&program) && LIBRARIES.contains(&word))
				|| (CODE.contains(&program)
					&& (word == "-"
						|| (short && word.contains(['c', 'e', 'p']))
						|| matches!(word, "--eval" | "--print" | "--command")))
		};
		let writes = WRITES.contains(&program);
		words.all(|word| {
			let word = word.as_str();
			!banned(word)
				&& if writes && !word.starts_with('-') {
					self.may_write(word)
				} else {
					self.names_inside(word)
				}
		})
	}

	/// Whether what `word` may name, alone or as an option's value, is in the
	/// folder.
	fn names_inside(&self, word: &str) -> bool {
		!word.contains("://")
			&& word
				.split(['=', ',', ':'])
				.all(|name| matches!(name, "" | "/dev/null") || self.inside(Path::new(name)))
	}
}

/// The programs shell line `command` runs, each as its words and the files its
/// output goes to; `None` when what it does shows only while it runs, or not in
/// its words at all.
fn split(command: &str) -> Option<Vec<(Vec<String>, Vec<String>)>> {
	let mut programs = vec![(Vec::new(), Vec::new())];
	let (mut word, mut quote, mut target) = (None::<String>, None, false);
	let mut chars = command.trim().trim_end_matches(';').chars().peekable();
	loop {
		let c = chars.next();
		if let (Some(q), Some(c)) = (quote, c) {
			if c == q {
				quote = None;
			} else if q == '"' && matches!(c, '$' | '`' | '\\') {
				return None;
			} else {
				word.get_or_insert_default().push(c);
			}
			continue;
		}
		match c {
			Some(c @ ('"' | '\'')) => {
				quote = Some(c);
				word.get_or_insert_default();
				continue;
			},
			// What a shell works out itself; a `~` is a home only at the start.
			Some(
				'$' | '`' | '\\' | '(' | ')' | '{' | '}' | '*' | '?' | '[' | '!' | '#' | '\n' | '<',
			) => {
				return None;
			},
			Some('~') if word.is_none() => return None,
			Some(c) if !matches!(c, ' ' | '\t' | '&' | '|' | ';' | '>') => {
				word.get_or_insert_default().push(c);
				continue;
			},
			_ => {},
		}
		// Here a word ends.
		let descriptor = c == Some('>') && matches!(word.as_deref(), Some("1" | "2"));
		if let Some(word) = word.take().filter(|_| !descriptor) {
			let (words, targets) = programs.last_mut()?;
			if std::mem::take(&mut target) {
				targets.push(word);
			} else {
				words.push(word);
			}
		}
		match c {
			None if quote.is_some() || target => return None,
			None => return Some(programs),
			Some('>') => {
				chars.next_if_eq(&'>');
				if chars.next_if_eq(&'&').is_some() {
					// `2>&1`
					chars.next_if(|c| matches!(c, '1' | '2'))?;
				} else {
					target = true;
				}
			},
			Some(c @ ('&' | '|' | ';')) => {
				chars.next_if_eq(&c);
				programs.push((Vec::new(), Vec::new()));
			},
			_ => {},
		}
	}
}

fn is_name(name: &str) -> bool {
	!name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The paths a tool call's input names.
fn named(input: &Value) -> Vec<PathBuf> {
	["file_path", "path", "notebook_path", "destination", "source"]
		.iter()
		.filter_map(|key| input.get(key)?.as_str())
		.map(PathBuf::from)
		.collect()
}

/// The shell line a tool call's input holds.
fn command(input: &Value) -> Option<String> {
	match input.get("command").or_else(|| input.get("cmd"))? {
		Value::String(line) => Some(line.clone()),
		_ => None,
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn alone(files: &[&str]) -> Alone {
		let files = files.iter().map(|&file| file.to_owned()).collect();
		Alone { dir: "/work/site".into(), files }
	}

	/// Whether a call of `kind` with `input` is allowed.
	fn allowed(alone: &Alone, kind: &str, input: Value) -> bool {
		let request = serde_json::from_value(json!({
			"sessionId": "s",
			"toolCall": {"toolCallId": "c", "title": "t", "kind": kind, "rawInput": input},
			"options": [
				{"optionId": "always", "name": "Always", "kind": "allow_always"},
				{"optionId": "once", "name": "Allow", "kind": "allow_once"},
				{"optionId": "no", "name": "Reject", "kind": "reject_once"},
			],
		}))
		.expect("a request");
		match alone.answer(&Transcript::new(), &request) {
			acp::RequestPermissionOutcome::Selected(chosen) => match &*chosen.option_id.0 {
				"once" => true,
				"no" => false,
				other => panic!("{other} was chosen"),
			},
			_ => panic!("it is answered"),
		}
	}

	#[test]
	fn files_change_only_where_that_was_approved() {
		let alone = alone(&["src/ui/"]);
		let edit = |path: &str| allowed(&alone, "edit", json!({"file_path": path}));
		assert!(edit("/work/site/src/ui/a.ts"));
		assert!(edit("src/ui/a.ts"));
		for path in ["src/uikit/a.ts", "/work/site/package.json", "src/ui/../../x", "/etc/hosts"] {
			assert!(!edit(path), "{path}");
		}
		assert!(!allowed(&alone, "edit", json!({})), "it does not say what");
		assert!(allowed(&alone, "read", json!({"path": "/work/site/README.md"})));
		assert!(!allowed(&alone, "read", json!({"path": "/work/other/.env"})));
		assert!(!allowed(&alone, "fetch", json!({"url": "https://example.com"})));
	}

	#[test]
	fn git_keeps_its_own_files_even_when_all_of_the_folder_is_approved() {
		let alone = alone(&[]);
		assert!(allowed(&alone, "edit", json!({"path": "a/b.rs"})));
		assert!(!allowed(&alone, "edit", json!({"path": ".git/hooks/pre-commit"})));
	}

	#[test]
	fn shell_lines_that_stay_in_the_folder_run() {
		let alone = alone(&["src"]);
		for line in [
			"npm test",
			"cargo test -p app 2>&1 | tail -20",
			"CI=1 npm run build && npm run lint",
			"tern team check 3 -- npm test",
			"tern team done 3 \"the form checks its fields; 12 tests pass\"",
			"./scripts/check.sh > /dev/null",
			"rm -r src/old",
			"echo hi > src/a.txt",
			"git add src/a.ts && git commit -m 'a: b, c' && git switch main && git merge --no-ff x",
			"python3 -m pytest tests/unit",
		] {
			assert!(allowed(&alone, "execute", json!({"command": line})), "{line}");
		}
	}

	#[test]
	fn shell_lines_that_reach_further_do_not() {
		let alone = alone(&["src"]);
		for line in [
			"",
			"sudo rm x",
			"npm test; sudo ls",
			"CI=1 sudo ls",
			"timeout 5 rm -rf /",
			"rm -rf .",
			"rm -r docs",
			"cat ~/.ssh/id_ed25519",
			"cat ../other/.env",
			"cat /etc/passwd",
			"tar -C/etc -xf a.tar --file=/etc/x",
			"curl https://example.com",
			"git push",
			"git push --force",
			"git -C src reset --hard",
			"git checkout -- .",
			"npm install left-pad",
			"bun add left-pad",
			"npm publish",
			"python3 -c 'import os'",
			"bash -lc 'ls'",
			"node --eval 1",
			"find . -name x -delete",
			"echo $(cat x)",
			"echo \"$HOME\"",
			"echo hi > ../x",
			"echo hi >> package.json",
			"cat <<EOF",
			"echo 'open",
			"ls\nsudo ls",
		] {
			assert!(!allowed(&alone, "execute", json!({"command": line})), "{line}");
		}
	}
}
