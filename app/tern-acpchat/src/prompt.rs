//! A submitted draft as `session/prompt` content blocks: its text, `@path`
//! mentions, typed image paths and composer attachments.

use std::{
	collections::HashSet,
	fmt::Write as _,
	fs,
	io::Read,
	path::{Path, PathBuf},
};

use stencil_acp::acp::{
	self, AudioContent, BlobResourceContents, ContentBlock, EmbeddedResource,
	EmbeddedResourceResource, ImageContent, ResourceLink, TextContent, TextResourceContents,
};
use stencil_encoding::base64::{Engine as _, STANDARD};
use stencil_filetype::{Class, FileType};
use stencil_image::Format;

use crate::{
	app::alone::Alone,
	composer::{Attachment, media_kind},
	mentions::Mention,
	model,
	peers::Peer,
};

/// The largest `@file` embedded as a text resource; bigger ones are linked.
const EMBED_MAX: u64 = 256 * 1024;
const AUDIO_MAX: u64 = 8 * 1024 * 1024;

/// What opens and closes the text of [`team_mode`] and [`colab_mode`], so a
/// replayed chat can leave it out ([`without_modes`]).
const TEAM: (&str, &str) = ("<tern-team-mode>", "</tern-team-mode>");
const COLAB: (&str, &str) = ("<tern-colab-mode>", "</tern-colab-mode>");
/// The same for [`alone_mode`] and [`blocks`].
const ALONE: (&str, &str) = ("<tern-alone-mode>", "</tern-alone-mode>");
const BLOCKS: (&str, &str) = ("<tern-blocks>", "</tern-blocks>");
/// The same for [`read_up`].
const MEMBER: (&str, &str) = ("<tern-team-member>", "</tern-team-member>");

/// What the agent of a team's member hears once its context was compacted.
pub const READ_UP: &str = "Your context was just compacted, so what you remember of your task may \
                           be incomplete. Before you change a file, run `tern team` to read your \
                           task and what is on record of it, then `git status` and `git diff` to \
                           see what is changed already. Then say in a line or two the goal, what \
                           you must not do and your next step, and go on.";

/// What the agent reads with a prompt sent while the composer's Team is
/// ticked: that it may start and lead a team, and how.
pub fn team_mode() -> ContentBlock {
	told(
		TEAM,
		"The user ticked Team in Tern for this message: you may start other agents and lead them, \
		 without being asked in words. If the message asks for work that splits into parts, don't \
		 do it yourself; make this your first command, before you look into the work, so the user \
		 sees the team open (you explore and plan once it is):\n\n  tern team start \"the goal, \
		 with what you already know\"\n\nTern opens the team's room beside this chat and a builder \
		 and a reviewer in a tab after it, and the command answers with how to lead them. You \
		 choose who does what: `tern team agents` lists the installed agents, what each is good at, \
		 whether it makes images, and its models and efforts. Run it before you start the team when \
		 a part of the work needs something you can't do, such as making images, when another agent \
		 does it better, or to give a member a model or effort that fits its part. Then name one to \
		 three builders, each [NAME=]AGENT[:MODEL[:EFFORT]], with `--with \
		 \"Web=claude:sonnet:medium,Images=codex\"` and the reviewer with `--reviewer \
		 claude:opus:high`. The user approves your plan in that room before anyone starts. If you \
		 are in a team at work already the command says so: go on with it (`tern team` shows it; \
		 the teams of other chats are not yours). If the message is from the team itself (a \
		 teammate, a review, the end of the work), do only what it says. For a question or a small \
		 change just answer or do it, without a team.\n\nThe user ticked Team to watch the agents \
		 work and to approve their plan: don't put your own subagents or workflows in the team's \
		 place, which they can't see. If you don't start a team for work that splits, or the \
		 command fails, tell the user so and why in your next reply, before you go on.",
	)
}

/// What the agent reads with a prompt sent while the composer's Colab is
/// ticked: that it may run heavy work on Google Colab, and how. Tern's Colab
/// panel shows the machines, follows `/content/*.log` and reads the jobs noted
/// in `/content/tern.jobs`.
pub fn colab_mode() -> ContentBlock {
	told(
		COLAB,
		"Colab is on in Tern for this message: you may use Google Colab machines with the `colab` \
		 command and spend the account's compute units, without asking first. Use one for work too \
		 heavy for this computer (big builds, training, long data jobs); do anything small \
		 here.\n\n  colab sessions   list the machines\n  colab new -s NAME [--high-mem | --gpu \
		 T4|L4|A100|H100]   start one\n  colab upload -s NAME FILE /content/FILE   send a file\n  \
		 colab ssh -s NAME -- 'COMMAND' </dev/null   run a command on it\n  colab download -s NAME \
		 /content/FILE FILE   fetch a file\n  colab stop -s NAME   shut it down\n\nAgents and chats \
		 share machines. See with `colab sessions` what runs before you start another, and take one \
		 that is there if it is of the kind you need: its script waits for its turn when the \
		 machine is full. `colab download -s NAME /content/tern.jobs FILE` shows what works and \
		 waits on it, `/proc/loadavg` and `/proc/meminfo` how busy it is. Start a new one only if \
		 none fits or the wait would be long: the cheapest kind that does the job, under a new name \
		 that says what it is for. CPU has 2 cores and 13 GB, `--high-mem` 8 cores and 51 GB. On \
		 any machine keep to a folder of your own, /content/JOB, and don't touch the others'.\n\n- \
		 A machine takes one ssh at a time, so put anything long in a script like this, where JOB \
		 is one word no other job there has:\n\n  J=JOB; cd /content; note() { echo \"$J $* $(date \
		 +%s)\" >> /content/tern.jobs; }\n  trap 'note exit $?' EXIT; trap 'exit 143' TERM INT \
		 HUP\n  note wait; exec 9> tern.lock; flock 9\n  until awk -v n=$(nproc) '{exit ($1 > n * \
		 0.8)}' /proc/loadavg && awk '/^MemTotal/{t=$2} /^MemAvailable/{exit ($2 < t * 0.25)}' \
		 /proc/meminfo; do sleep 10; done\n  note start; sleep 60 & exec 9>&-\n  mkdir -p $J; cd \
		 $J\n  COMMAND > /content/$J.log 2>&1\n\nCOMMAND comes last, or under `set -e`. Upload the \
		 script, start it with `nohup setsid bash /content/SCRIPT </dev/null >/dev/null 2>&1 &` and \
		 let the ssh end. It waits until the machine has room, and Tern's Colab panel shows the \
		 user from those files that it works and for how long, tells them when it ended or failed, \
		 and follows the log. Watch it yourself with `colab download`, which needs no ssh. On HTTP \
		 429 someone else is in: wait and ask again, never `--force`.\n- Don't run long work with \
		 `colab exec`: its connection drops.\n- HTTP 503 or 502 from `colab new` means that kind is \
		 full: take another kind or tell the user. \"Precondition failed\" means the account runs \
		 as many as it may: share one that is there, or tell the user.\n- If `colab new` times out \
		 the machine may start all the same: compare `colab sessions` with before and stop a new \
		 `[?]` of that kind by its id (`colab stop -s ID`).\n- Never upload secrets (.env files, \
		 keys, tokens).\n- A machine costs units until it is shut down. Fetch your results as soon \
		 as they are there: Tern shuts a machine down once nobody has used it for a while (30 \
		 minutes unless the user set another time), and its files are lost. When you are through, \
		 also when the work failed, shut down a machine you started if no job in its tern.jobs \
		 still works or waits, and tell the user. Never shut down one you did not start.",
	)
}

/// What the agent of a user who is not there reads with every prompt: what it
/// may do without asking. An agent is told that it was refused, but not why, so
/// it has to know the rules beforehand.
pub fn alone_mode(alone: &Alone) -> ContentBlock {
	let files = if alone.files.is_empty() {
		"anything in it".to_owned()
	} else {
		format!("only {} in it", alone.files.join(", "))
	};
	let text = format!(
		"Nobody is at this computer, so Tern answers what you ask permission for, by the rules \
		 below. \"User refused\" means that a rule forbids it, not that the user said so: don't \
		 wait and don't try the same again; do it another way within the rules, or leave it and say \
		 so in your report.\n\n- You work in {dir}. Read anything in it and nothing outside it. \
		 Change {files}; never git's own files or an agent's settings.\n- Read, search and edit \
		 with your own tools; use the shell for the rest.\n- A command is one plain line: programs \
		 joined by `&&`, `||`, `;` or `|`, with files named one by one. No `$`, backticks, braces, \
		 heredocs or `&`, no `..` or `~`, and no variables in front except a few such as `CI=1`. To \
		 work in another folder begin with `cd {dir}/FOLDER && `.\n- Programs: the usual ones that \
		 read (ls, cat, rg, grep, find, head, sed -n, jq, diff), mkdir, touch, cp, mv and rm on \
		 files you may change, the project's own scripts (`npm run NAME`, `make NAME`, \
		 `./scripts/NAME.sh`) and its build, test, lint and format tools by their names. No code on \
		 the command line (`python -c`, `node -e`, `bash -c` with more than these rules allow): put \
		 it in a file. Nothing is piped into a shell or an interpreter.\n- Libraries stay as they \
		 are: nothing is installed, added or fetched. Nothing is published, deployed or sent, and \
		 no database is changed.\n- git: status, diff, log, show, `add FILE`, `commit -m '…'`, \
		 `switch NAME`, `switch -c NAME` and `merge --no-ff NAME`, with no option before the \
		 subcommand. No push, pull, reset, stash, clean, rebase, amend or restore of the working \
		 tree.\n- `tern team …` as your team told you. A check is one command: `tern team check \
		 NUMBER -- npm test`.\n- Google Colab only if your task says so, on machines named as it \
		 says: `colab new`, `upload`, `ssh`, `exec -f FILE`, `download` and `stop`, each with `-s \
		 NAME`, and no secrets.",
		dir = alone.dir.display(),
	);
	told(ALONE, &text)
}

/// What Claude reads with a prompt that names other chats by their block's
/// number, which `SendMessage` knows nothing of: who `peers` are, and that the
/// `gone` ones hear nothing.
pub fn blocks(peers: &[(u64, Peer)], gone: &[Mention<'_>]) -> ContentBlock {
	let mut text = "The user names Claude Code sessions by the number of the Tern block they run \
	                in, bare or as [name](chat://NUMBER/sign). SendMessage doesn't take these \
	                numbers; send to the address instead:"
		.to_owned();
	for (block, peer) in peers {
		// A chat names itself after its prompts: keep it from closing the tag.
		let name = peer.name().replace(['<', '>', '\n'], " ");
		let _ = write!(text, "\n- {block}: \"{name}\", send to {}", peer.address());
	}
	for chat in gone {
		let _ = write!(
			text,
			"\n- {}: \"{}\" isn't open any more: tell the user, and don't send to another session in \
			 its place",
			chat.block, chat.name
		);
	}
	told(BLOCKS, &text)
}

/// [`READ_UP`] with a prompt sent after the context was compacted.
pub fn read_up() -> ContentBlock {
	told(MEMBER, READ_UP)
}

/// `text` for the agent alone, between a mode's `tags`.
fn told((open, close): (&str, &str), text: &str) -> ContentBlock {
	ContentBlock::Text(
		TextContent::new(format!("{open}\n{text}\n{close}"))
			.annotations(acp::Annotations::new().audience(vec![acp::Role::Assistant])),
	)
}

/// `text` of a replayed prompt without what the ticked modes told the agent,
/// which some agents replay as the user's own words.
pub fn without_modes(mut text: String) -> String {
	for (open, close) in [TEAM, COLAB, ALONE, BLOCKS, MEMBER] {
		while let Some(from) = text.find(open)
			&& let Some(len) = text[from..].find(close)
		{
			text.replace_range(from..from + len + close.len(), "");
			text.truncate(text.trim_end().len());
		}
	}
	text
}

/// A prompt's blocks and the attachments shown in the transcript.
#[derive(Clone, Debug)]
pub struct Prompt {
	/// The `session/prompt` content: text, resource links, images.
	pub blocks:  Vec<ContentBlock>,
	/// One optional preview blob per image block, in send order.
	pub images:  Vec<Option<String>>,
	/// The images found but left out: the agent doesn't take images.
	pub dropped: usize,
	/// Audio, video and PDF chips in send order.
	pub media:   Vec<model::Attachment>,
}

impl Prompt {
	fn media(
		&mut self,
		path: &Path,
		kind: FileType,
		relative: Option<&Path>,
		caps: &acp::PromptCapabilities,
	) {
		let Some(uri) = stencil_os::path::file_url(path) else {
			return;
		};
		if self.media.iter().any(|item| item.uri == uri) {
			return;
		}
		let mime = kind.mime();
		let name = match relative {
			Some(name) => name.to_string_lossy().replace('\\', "/"),
			None => path
				.file_name()
				.unwrap_or_default()
				.to_string_lossy()
				.into_owned(),
		};
		let audio = caps.audio && kind.class() == Class::Audio;
		let size = file_size(path);
		let limit = if audio { AUDIO_MAX } else { EMBED_MAX };
		let data = (audio || caps.embedded_context)
			.then(|| read_bounded(path, size?, limit))
			.flatten()
			.map(|bytes| STANDARD.encode(bytes));
		let block = match data {
			Some(data) if audio => ContentBlock::Audio(AudioContent::new(data, mime)),
			Some(data) => ContentBlock::Resource(EmbeddedResource::new(
				EmbeddedResourceResource::BlobResourceContents(
					BlobResourceContents::new(data, &uri).mime_type(mime),
				),
			)),
			None => ContentBlock::ResourceLink(ResourceLink::new(&name, &uri).mime_type(mime)),
		};
		self.blocks.push(block);
		self
			.media
			.push(model::Attachment { name, uri, mime: Some(mime.to_owned()), size });
	}
}

/// The blocks for draft `text` typed in `cwd` with pasted `attachments`.
///
/// - The text itself, as typed.
/// - Each `@path` (or `@'quoted path'`) naming something under `cwd`, closing
///   punctuation and Thai words run on to it left out ([`mentioned`]): when
///   `caps.embedded_context` and it is a UTF-8 file of at most 256 KiB, a
///   text `resource` `{uri, text, mimeType}`; else a `resource_link`
///   `{uri: "file://<abs>", name: <rel>}`.
/// - Each existing absolute path to a raster image supported by this build —
///   bare, backslash-escaped as Tern types dropped files, or quoted — and each
///   image attachment: an `image` when `caps.image`, else counted in
///   [`Prompt::dropped`].
/// - Audio, video and PDF attachments and explicit `@path` mentions of them
///   become audio blocks, embedded resources or links according to `caps`.
///
/// Unresolved mentions stay text. Mentions and media attachments fall back
/// to links when their contents can't be embedded.
pub fn build(
	text: &str,
	cwd: &Path,
	attachments: Vec<Attachment>,
	caps: &acp::PromptCapabilities,
) -> Prompt {
	let images_ok = caps.image;
	let mut prompt =
		Prompt { blocks: Vec::new(), images: Vec::new(), dropped: 0, media: Vec::new() };
	if !text.trim().is_empty() {
		prompt
			.blocks
			.push(ContentBlock::Text(TextContent::new(text)));
	}
	let root = fs::canonicalize(cwd).ok();
	let mut links = HashSet::new();
	let mut paths = Vec::new();
	for (mention, word) in words(text) {
		if mention {
			let Some(root) = &root else {
				continue;
			};
			let Some(abs) = mentioned(root, &word) else {
				continue;
			};
			let Ok(name) = abs.strip_prefix(root) else {
				continue;
			};
			if !links.insert(abs.clone()) {
				continue;
			}
			if let Some(kind) = FileType::from_path(&abs)
				&& media_kind(kind).is_some()
				&& abs.is_file()
			{
				prompt.media(&abs, kind, Some(name), caps);
				continue;
			}
			let Some(uri) = stencil_os::path::file_url(&abs) else {
				continue;
			};
			let block = if let Some(text) = caps.embedded_context.then(|| embeddable(&abs)).flatten() {
				let contents = TextResourceContents::new(text, uri).mime_type(text_mime(&abs));
				ContentBlock::Resource(EmbeddedResource::new(
					EmbeddedResourceResource::TextResourceContents(contents),
				))
			} else {
				let name = name.to_string_lossy().replace('\\', "/");
				ContentBlock::ResourceLink(ResourceLink::new(name, uri))
			};
			prompt.blocks.push(block);
		} else if let Some(file) = file_path(&word)
			&& !paths.contains(&file)
		{
			paths.push(file);
		}
	}
	let typed = paths.iter().filter_map(|(path, kind)| {
		let mime = kind.mime();
		if !images_ok {
			return Some(Attachment::new(Vec::new(), mime.to_owned()));
		}
		match fs::read(path) {
			Ok(data) => Some(Attachment::new(data, mime.to_owned())),
			Err(error) => {
				tracing::debug!(%error, path = %path.display(), "a typed image is unreadable");
				None
			},
		}
	});
	for attachment in typed.chain(attachments) {
		match attachment {
			Attachment::Image { data, mime, preview } if images_ok => {
				let image = ImageContent::new(STANDARD.encode(data), mime);
				prompt.blocks.push(ContentBlock::Image(image));
				prompt.images.push(preview.map(|p| p.blob));
			},
			Attachment::Image { .. } => prompt.dropped += 1,
			Attachment::Media { path, kind } => {
				prompt.media(&path, kind, None, caps);
			},
		}
	}
	prompt
}

fn file_size(path: &Path) -> Option<u64> {
	let meta = fs::metadata(path).ok()?;
	meta.is_file().then_some(meta.len())
}

fn read_bounded(path: &Path, size: u64, limit: u64) -> Option<Vec<u8>> {
	if size > limit {
		return None;
	}
	let mut data = Vec::new();
	match fs::File::open(path).and_then(|file| file.take(limit + 1).read_to_end(&mut data)) {
		Ok(n) => (n as u64 <= limit).then_some(data),
		Err(error) => {
			tracing::debug!(%error, path = %path.display(), "a mentioned file is unreadable");
			None
		},
	}
}

/// `path`'s text when it is a regular UTF-8 file of at most [`EMBED_MAX`]
/// bytes.
fn embeddable(path: &Path) -> Option<String> {
	String::from_utf8(read_bounded(path, file_size(path)?, EMBED_MAX)?).ok()
}

/// The MIME type of embedded UTF-8 text; don't advertise a binary format
/// merely because a text file has its extension.
fn text_mime(path: &Path) -> String {
	FileType::from_path(path)
		.filter(|kind| kind.is_text())
		.unwrap_or(FileType::PlainText)
		.mime()
		.to_owned()
}

/// Candidate paths paired with whether the original word began with `@`.
/// Plain words are skipped so an apostrophe in prose never opens a quote.
fn words(text: &str) -> Vec<(bool, String)> {
	let mut out = Vec::new();
	let mut rest = text;
	while let Some(start) = rest.find(|c: char| !c.is_whitespace()) {
		rest = &rest[start..];
		let (mention, body) = match rest.strip_prefix('@') {
			Some(body) => (true, body),
			None => (false, rest),
		};
		let path_like = mention || body.starts_with(['/', '\\', '\'', '"']) || drive(body);
		let parsed = path_like.then(|| word(body, mention)).flatten();
		let end = match parsed {
			Some((word, len)) => {
				out.push((mention, word));
				// Windows paths typed as they are: their backslashes are
				// separators.
				if !mention && body.starts_with(|c: char| c.is_ascii_alphabetic()) {
					out.push((false, body[..len].to_owned()));
				}
				rest.len() - body.len() + len
			},
			None => rest.find(char::is_whitespace).unwrap_or(rest.len()),
		};
		rest = &rest[end..];
	}
	out
}

/// Whether `s` starts with a Windows drive (`C:\`, `C:/`).
const fn drive(s: &str) -> bool {
	let b = s.as_bytes();
	b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/')
}

/// The shell word at the start of `s` (backslash escapes, `'…'` and `"…"`
/// quoting) and its length; `None` when a quote isn't closed.
fn word(s: &str, mention: bool) -> Option<(String, usize)> {
	let mut out = String::new();
	let mut chars = s.char_indices();
	while let Some((i, c)) = chars.next() {
		match c {
			c if c.is_whitespace() => return Some((out, i)),
			'\\' => {
				let (_, c) = chars.next()?;
				if cfg!(windows) && mention && !c.is_whitespace() && !matches!(c, '\\' | '\'' | '"') {
					out.push('\\');
				}
				out.push(c);
			},
			'\'' => loop {
				match chars.next()? {
					(_, '\'') => break,
					(_, c) => out.push(c),
				}
			},
			'"' => loop {
				match chars.next()? {
					(_, '"') => break,
					(_, '\\') => {
						let (_, c) = chars.next()?;
						if !matches!(c, '"' | '\\' | '$' | '`') {
							out.push('\\');
						}
						out.push(c);
					},
					(_, c) => out.push(c),
				}
			},
			c => out.push(c),
		}
	}
	Some((out, s.len()))
}

/// Splits a dropped path list into media attachments and remaining text.
pub fn media_paths(text: &str) -> Option<(Vec<Attachment>, String)> {
	let mut rest = text.trim();
	if !rest.starts_with(['/', '\\', '\'', '"']) && !drive(rest) {
		return None;
	}
	let mut files = Vec::new();
	let mut other = Vec::new();
	while !rest.is_empty() {
		let (path, len) = word(rest, false)?;
		let raw = &rest[..len];
		let path = Path::new(&path);
		if let Some(file) = Attachment::media(path).or_else(|| Attachment::media(Path::new(raw))) {
			files.push(file);
		} else if path.is_absolute() || Path::new(raw).is_absolute() {
			other.push(raw);
		} else {
			return None;
		}
		rest = rest[len..].trim_start();
	}
	(!files.is_empty()).then(|| (files, other.join(" ")))
}

/// What may close the sentence a path ends.
const CLOSING: [char; 7] = ['.', ',', ';', ':', '!', '?', ')'];

/// What `@word` names under `root`, but not `root` itself: the whole word,
/// else what is left without the punctuation and the Thai, written without
/// spaces, that ran on after the path.
fn mentioned(root: &Path, word: &str) -> Option<PathBuf> {
	let find = |path: &str| {
		let abs = fs::canonicalize(root.join(path)).ok()?;
		let inside = abs.strip_prefix(root).is_ok_and(|name| !name.is_empty());
		inside.then_some(abs)
	};
	if let Some(found) = find(word) {
		return Some(found);
	}
	let thai = |c: char| matches!(c, '\u{E00}'..='\u{E7F}');
	let mut rest = word;
	loop {
		let mut cut = rest.trim_end_matches(CLOSING);
		if cut.len() == rest.len() {
			cut = rest.trim_end_matches(thai);
		}
		// A folder isn't meant by the missing file in it.
		if cut.len() == rest.len() || cut.is_empty() || cut.ends_with(['/', '\\']) {
			return None;
		}
		if let Some(found) = find(cut) {
			return Some(found);
		}
		rest = cut;
	}
}

/// `word` as an existing absolute image file, trailing punctuation allowed.
fn file_path(word: &str) -> Option<(PathBuf, FileType)> {
	let trimmed = word.trim_end_matches(CLOSING);
	std::iter::once(word)
		.chain((trimmed != word).then_some(trimmed))
		.map(Path::new)
		.find_map(|path| {
			if !path.is_absolute() {
				return None;
			}
			let kind = FileType::from_path(path)?;
			(Format::from_file_type(kind).is_some() && path.is_file()).then(|| (path.to_owned(), kind))
		})
}

#[cfg(test)]
mod tests {
	use super::*;

	fn image(block: &ContentBlock) -> Option<(&str, &str)> {
		match block {
			ContentBlock::Image(image) => Some((&image.data, &image.mime_type)),
			_ => None,
		}
	}

	#[test]
	fn media_uses_native_audio_then_bounded_blobs_or_links() {
		let dir = tempfile::tempdir().unwrap();
		let root = dir.path();
		let video = root.join("clip 1.mp4");
		fs::write(&video, [0xff, 0]).unwrap();
		fs::write(root.join("voice.mp3"), b"ID3").unwrap();
		fs::write(root.join("brief.pdf"), b"%PDF").unwrap();
		fs::File::create(root.join("large.pdf"))
			.unwrap()
			.set_len(EMBED_MAX + 1)
			.unwrap();
		let text = "@voice.mp3 @brief.pdf @'clip 1.mp4' @large.pdf";
		let caps = acp::PromptCapabilities::new()
			.audio(true)
			.embedded_context(true);
		let prose = format!(
			r"Compare '{}' and {} with \@voice.mp3",
			video.display(),
			root.join("voice.mp3").display()
		);
		let plain = build(&prose, root, Vec::new(), &caps);
		assert!(matches!(plain.blocks.as_slice(), [ContentBlock::Text(t)] if t.text == prose));
		let prompt = build(text, root, Vec::new(), &caps);
		assert!(matches!(&prompt.blocks[1], ContentBlock::Audio(a)
			if a.mime_type == "audio/mpeg" && a.data == "SUQz"));
		for (block, mime, data) in [
			(&prompt.blocks[2], "application/pdf", "JVBERg=="),
			(&prompt.blocks[3], "video/mp4", "/wA="),
		] {
			assert!(matches!(block, ContentBlock::Resource(res)
				if matches!(&res.resource, EmbeddedResourceResource::BlobResourceContents(b)
					if b.mime_type.as_deref() == Some(mime) && b.blob == data)));
		}
		assert!(
			matches!(&prompt.blocks[4], ContentBlock::ResourceLink(link) if link.name == "large.pdf")
		);
		let links = build(text, root, Vec::new(), &acp::PromptCapabilities::new());
		assert_eq!(links.media.len(), 4);
		for (block, chip) in links.blocks[1..].iter().zip(&links.media) {
			let ContentBlock::ResourceLink(link) = block else {
				panic!("expected a link")
			};
			assert_eq!((&link.name, &link.uri, &link.mime_type), (&chip.name, &chip.uri, &chip.mime));
		}
		let blobs = build(
			"@voice.mp3",
			root,
			Vec::new(),
			&acp::PromptCapabilities::new().embedded_context(true),
		);
		assert!(matches!(&blobs.blocks[1], ContentBlock::Resource(res)
			if matches!(&res.resource, EmbeddedResourceResource::BlobResourceContents(b) if b.blob == "SUQz")));
	}

	#[cfg(windows)]
	#[test]
	fn mention_preserves_windows_directory_separators() {
		let dir = tempfile::tempdir().unwrap();
		let root = dir.path();
		fs::create_dir(root.join("dir")).unwrap();
		fs::write(root.join("dir/a.mp3"), b"audio").unwrap();
		fs::write(root.join("dira.mp3"), b"other").unwrap();
		let prompt = build(r"@dir\a.mp3", root, Vec::new(), &acp::PromptCapabilities::new());
		assert!(matches!(prompt.media.as_slice(), [file] if file.name == "dir/a.mp3"));
	}

	#[test]
	fn typed_image_paths_and_mentions_become_blocks() {
		let dir = tempfile::tempdir().unwrap();
		let root = fs::canonicalize(dir.path()).unwrap();
		fs::create_dir(root.join("my shots")).unwrap();
		fs::write(root.join("my shots/a b.png"), b"png").unwrap();
		fs::write(root.join("c.JPG"), b"jpg").unwrap();
		fs::write(root.join("vector.svg"), b"<svg/>").unwrap();
		fs::write(root.join("photo.tiff"), b"tiff").unwrap();
		fs::create_dir(root.join("src")).unwrap();
		fs::write(root.join("src/main.rs"), b"fn main() {}").unwrap();
		let escaped = root
			.join("my shots/a b.png")
			.display()
			.to_string()
			.replace(' ', "\\ ");
		let quoted = format!("'{}'", root.join("c.JPG").display());
		let missing = root.join("gone.png").display().to_string();
		let text = format!(
			"don't look at {escaped} and \"{}\", {quoted}. {missing} '{}' '{}' @src/main.rs @nope.rs \
			 @../outside",
			root.join("c.JPG").display(),
			root.join("vector.svg").display(),
			root.join("photo.tiff").display()
		);
		let pasted = Attachment::new(b"gif".to_vec(), "image/gif".into());
		let caps = acp::PromptCapabilities::new().image(true);
		let prompt = build(&text, &root, vec![pasted.clone()], &caps);

		let ContentBlock::Text(first) = &prompt.blocks[0] else {
			panic!("the text comes first: {:?}", prompt.blocks);
		};
		assert_eq!(first.text, text);
		let links: Vec<_> = prompt
			.blocks
			.iter()
			.filter_map(|b| match b {
				ContentBlock::ResourceLink(link) => Some((link.name.as_str(), link.uri.as_str())),
				_ => None,
			})
			.collect();
		let uri = format!("file://{}", root.join("src/main.rs").display());
		assert_eq!(links, [("src/main.rs", uri.as_str())]);
		let images: Vec<_> = prompt.blocks.iter().filter_map(image).collect();
		assert_eq!(images, [
			(STANDARD.encode(b"png").as_str(), "image/png"),
			(STANDARD.encode(b"jpg").as_str(), "image/jpeg"),
			(STANDARD.encode(b"tiff").as_str(), "image/tiff"),
			(STANDARD.encode(b"gif").as_str(), "image/gif"),
		]);
		assert_eq!((prompt.images.len(), prompt.dropped), (4, 0));

		let without = build(&text, &root, vec![pasted], &acp::PromptCapabilities::new());
		assert_eq!(without.blocks.iter().filter_map(image).count(), 0);
		assert_eq!((without.images.len(), without.dropped), (0, 4));
	}

	#[test]
	fn mentions_end_before_punctuation_and_thai_run_on_to_them() {
		let dir = tempfile::tempdir().unwrap();
		let root = fs::canonicalize(dir.path()).unwrap();
		fs::create_dir(root.join("src")).unwrap();
		for name in ["src/a.rs", "src/b.rs", "src/แผน.md", "src/c.rsครับ"] {
			fs::write(root.join(name), "x").unwrap();
		}
		let names = |text: &str| -> Vec<String> {
			build(text, &root, Vec::new(), &acp::PromptCapabilities::new())
				.blocks
				.into_iter()
				.filter_map(|block| match block {
					ContentBlock::ResourceLink(link) => Some(link.name),
					_ => None,
				})
				.collect()
		};
		assert_eq!(names("แก้ @src/a.rs, (@src/b.rs) @src/b.rs)."), ["src/a.rs", "src/b.rs"]);
		assert_eq!(names("ดู @src/a.rsครับ, แล้ว @src/b.rs)ด้วย"), [
			"src/a.rs", "src/b.rs"
		]);
		assert_eq!(names("@src/แผน.mdครับ"), ["src/แผน.md"]);
		assert_eq!(names("@src/c.rsครับ"), ["src/c.rsครับ"], "a file of that very name");
		assert!(names("@src/ไม่มี @ครับ @. @src/a.rsx").is_empty(), "no folder in its place");
	}

	#[test]
	fn mentions_embed_small_text_files_when_the_agent_takes_them() {
		let dir = tempfile::tempdir().unwrap();
		let root = fs::canonicalize(dir.path()).unwrap();
		fs::create_dir(root.join("src")).unwrap();
		fs::write(root.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
		fs::write(root.join("big.txt"), "x".repeat(300 * 1024)).unwrap();
		fs::write(root.join("blob.bin"), [0xff, 0xfe, 0x00, 0x80]).unwrap();
		let text = "see @src/lib.rs @big.txt @blob.bin @src";
		let url = |rel: &str| format!("file://{}", root.join(rel).display());

		let caps = acp::PromptCapabilities::new().embedded_context(true);
		let prompt = build(text, &root, Vec::new(), &caps);
		assert!(matches!(&prompt.blocks[0], ContentBlock::Text(first) if first.text == text));
		let ContentBlock::Resource(embedded) = &prompt.blocks[1] else {
			panic!("the text file is embedded: {:?}", prompt.blocks);
		};
		let EmbeddedResourceResource::TextResourceContents(contents) = &embedded.resource else {
			panic!("as a text resource: {embedded:?}");
		};
		assert_eq!(
			(contents.uri.as_str(), contents.text.as_str(), contents.mime_type.as_deref()),
			(url("src/lib.rs").as_str(), "pub fn f() {}\n", Some("text/x-rust"))
		);
		let links: Vec<_> = prompt.blocks[2..]
			.iter()
			.map(|block| match block {
				ContentBlock::ResourceLink(link) => link.name.as_str(),
				other => panic!("big, binary and directory mentions stay links: {other:?}"),
			})
			.collect();
		assert_eq!(links, ["big.txt", "blob.bin", "src"]);

		let off = build(text, &root, Vec::new(), &acp::PromptCapabilities::new());
		assert!(
			off.blocks[1..]
				.iter()
				.all(|block| matches!(block, ContentBlock::ResourceLink(_)))
		);
		assert_eq!(off.blocks.len(), 5);
	}
}
