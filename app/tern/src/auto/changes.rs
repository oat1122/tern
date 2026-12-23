//! What changed in a folder since a round began, for [`super::guard`] to read,
//! and whether what the round finished is in the main branch.
//!
//! Git is asked on an index of its own: files nobody added yet count, and the
//! user's index stays as it is. Paths are as seen from the folder, which may be
//! any in its repository; those outside it begin with `../`.

use std::{
	ffi::OsStr,
	fs,
	path::{Path, PathBuf},
	process::Stdio,
};

use tempfile::TempDir;

use crate::team::alone::Work;

/// A folder as a round finds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Start {
	/// The repository, which all its worktrees share.
	pub repo:    PathBuf,
	/// The branch it is on; `None`: on none.
	pub branch:  Option<String>,
	/// The commit it is at, once there is one.
	pub head:    Option<String>,
	/// Paths with changes nobody committed.
	pub changed: Vec<String>,
	/// All of it, as [`snapshot`] has it.
	pub base:    String,
}

/// An index of its own over the repository `dir` is in.
struct Scratch<'a> {
	dir:  &'a Path,
	home: TempDir,
}

impl<'a> Scratch<'a> {
	/// A copy of the user's index; `None` outside a repository.
	fn of(dir: &'a Path) -> Option<Self> {
		let home = tempfile::tempdir().ok()?;
		let scratch = Self { dir, home };
		let theirs = git(dir, None, &["rev-parse", "--path-format=absolute", "--git-path", "index"])?;
		// A repository nothing was added to has none.
		let _ = fs::copy(theirs.trim_end_matches(['\r', '\n']), scratch.home.path().join("index"));
		Some(scratch)
	}

	fn git(&self, args: &[&str]) -> Option<String> {
		git(self.dir, Some(&self.home.path().join("index")), args)
	}
}

/// What git prints for `args` in `dir`; `None` when it fails.
fn git(dir: &Path, index: Option<&Path>, args: &[&str]) -> Option<String> {
	let program = stencil_vcs::git::program::program()
		.inspect_err(|error| tracing::warn!(%error, "there is no git"))
		.ok()?;
	let mut git = std::process::Command::new(AsRef::<OsStr>::as_ref(&program));
	git.args(["-c", "core.fsmonitor=false", "-c", "core.quotepath=false"])
		.args(args)
		.current_dir(dir)
		.env_remove("GIT_DIR")
		.env_remove("GIT_WORK_TREE")
		.env("GIT_OPTIONAL_LOCKS", "0")
		.env("GIT_TERMINAL_PROMPT", "0")
		.stdin(Stdio::null());
	if let Some(index) = index {
		git.env("GIT_INDEX_FILE", index);
	}
	stencil_os::console::windowless(&mut git);
	let out = git
		.output()
		.inspect_err(|error| tracing::warn!(%error, "git does not run"))
		.ok()?;
	if !out.status.success() {
		let said = String::from_utf8_lossy(&out.stderr);
		tracing::warn!(command = args[0], %said, "git failed");
		return None;
	}
	Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `dir` before a round; `None` outside a repository.
pub fn start(dir: &Path) -> Option<Start> {
	let line = |args: &[&str]| {
		let said = git(dir, None, args)?;
		Some(said.trim_end_matches(['\r', '\n']).to_owned()).filter(|line| !line.is_empty())
	};
	let repo = line(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
	let base = snapshot(dir)?;
	let head = line(&["rev-parse", "--quiet", "--verify", "HEAD"]);
	// Without a commit all there is is new: with nothing to read, git makes a
	// tree of nothing.
	let nothing = || line(&["mktree"]);
	Some(Start {
		repo: repo.into(),
		branch: line(&["symbolic-ref", "--quiet", "--short", "HEAD"]),
		changed: changed(dir, &head.clone().or_else(nothing)?)?,
		head,
		base,
	})
}

/// Puts the tracked files in `dir` on record as they are now, committed or not:
/// the tree that [`since`] compares with. `None` outside a repository.
pub fn snapshot(dir: &Path) -> Option<String> {
	let scratch = Scratch::of(dir)?;
	scratch.git(&["add", "--update"])?;
	let tree = scratch.git(&["write-tree"])?;
	Some(tree.trim().to_owned())
}

/// What `files` in `dir` changed since `base`, as `git diff` has it, new files
/// included. `None` when git cannot tell.
pub fn since(dir: &Path, base: &str, files: &[String]) -> Option<String> {
	let scratch = Scratch::of(dir)?;
	scratch.git(&["add", "--intent-to-add", "--ignore-errors", "--", "."])?;
	let mut args = vec!["diff", "--no-color", "--no-ext-diff", "--no-renames", base, "--"];
	args.extend(files.iter().map(String::as_str));
	if files.is_empty() {
		args.push(".");
	}
	scratch.git(&args)
}

/// Where `dir` is in its repository (`docs/guide/`), empty at its root.
fn place(dir: &Path) -> Option<String> {
	let place = git(dir, None, &["rev-parse", "--show-prefix"])?;
	Some(place.trim_end_matches(['\r', '\n']).to_owned())
}

/// The paths in `names`, which git tells from its root, as the folder at
/// `place` sees them.
fn seen_from(place: &str, names: &str) -> Vec<String> {
	let up = "../".repeat(place.matches('/').count());
	let names = names.split('\0').filter(|name| !name.is_empty());
	names
		.map(|name| {
			let own = name.strip_prefix(place);
			own.map_or_else(|| format!("{up}{name}"), str::to_owned)
		})
		.collect()
}

/// Every path that changed in the repository `dir` is in since `base`, new
/// files included. `None` when git cannot tell.
pub fn changed(dir: &Path, base: &str) -> Option<Vec<String>> {
	let scratch = Scratch::of(dir)?;
	scratch.git(&["add", "--intent-to-add", "--ignore-errors", "--", ":/"])?;
	let names = scratch.git(&[
		"diff",
		"--name-only",
		"-z",
		"--no-ext-diff",
		"--no-renames",
		base,
		"--",
		":/",
	])?;
	Some(seen_from(&place(dir)?, &names))
}

/// Puts `paths`, all of them changed, on record as they are in `dir` now.
pub fn record(dir: &Path, paths: Vec<String>) -> Option<Work> {
	let scratch = Scratch::of(dir)?;
	if !paths.is_empty() {
		// There may be more of them than a command line takes.
		let list = scratch.home.path().join("paths");
		fs::write(&list, paths.join("\0")).ok()?;
		let list = format!("--pathspec-from-file={}", list.to_str()?);
		scratch.git(&["--literal-pathspecs", "add", "--all", &list, "--pathspec-file-nul"])?;
	}
	let tree = scratch.git(&["write-tree"])?;
	Some(Work { paths, tree: tree.trim().to_owned() })
}

/// Whether `branch` of the repository `dir` is in, which was at commit `head`,
/// has `work` in it now.
pub fn merged(dir: &Path, branch: &str, head: &str, work: &Work) -> bool {
	let there = || {
		let tip = git(dir, None, &["rev-parse", "--verify", &format!("refs/heads/{branch}")])?;
		let tip = tip.trim();
		if tip == head {
			return None;
		}
		git(dir, None, &["merge-base", "--is-ancestor", head, tip])?;
		let names = git(dir, None, &["diff", "--name-only", "-z", "--no-renames", &work.tree, tip])?;
		let other = seen_from(&place(dir)?, &names);
		Some(!other.iter().any(|path| work.paths.contains(path)))
	};
	there().unwrap_or_default()
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::auto::guard::{Stop, read};

	/// A repository in `dir` on branch `main` with one commit.
	fn repository(dir: &Path) -> impl Fn(&[&str]) -> String {
		let run = move |args: &[&str]| {
			let who = ["-c", "user.name=a", "-c", "user.email=a@b"];
			git(dir, None, &[&who[..], args].concat()).expect("git runs")
		};
		run(&["init", "-q", "-b", "main"]);
		write(dir, "src/a.rs", "fn a() {}\n");
		write(dir, "docs/a.md", "a\n");
		run(&["add", "."]);
		run(&["commit", "-qm", "one"]);
		run
	}

	#[test]
	fn whatever_changed_anywhere_in_the_repository_is_told_from_the_folder() {
		let home = tempfile::tempdir().expect("a directory");
		let dir = &home.path().join("src");
		assert_eq!(start(home.path()), None, "no repository");
		let run = repository(home.path());
		write(home.path(), "docs/a.md", "b\n");
		write(dir, "own/notes.txt", "mine\n");
		let start = start(dir).expect("a repository");
		assert_eq!(start.branch.as_deref(), Some("main"));
		assert_eq!(start.head.as_deref(), Some(run(&["rev-parse", "HEAD"]).trim()));
		assert_eq!(start.changed, ["../docs/a.md", "own/notes.txt"]);
		assert_eq!(changed(dir, &start.base).expect("told"), ["own/notes.txt"], "it was no part");

		write(home.path(), "package.json", "{}\n");
		fs::remove_file(dir.join("a.rs")).expect("removed");
		let now = changed(dir, &start.base).expect("told");
		assert_eq!(now, ["../package.json", "a.rs", "own/notes.txt"]);
	}

	#[test]
	fn work_counts_as_merged_once_the_branch_has_all_of_it() {
		let home = tempfile::tempdir().expect("a directory");
		let dir = home.path();
		let run = repository(dir);
		let head = run(&["rev-parse", "HEAD"]).trim().to_owned();
		write(dir, "src/[id].rs", "fn b() {}\n");
		fs::remove_file(dir.join("src/a.rs")).expect("removed");
		let work = record(dir, vec!["src/a.rs".into(), "src/[id].rs".into()]).expect("told");
		let there = || merged(dir, "main", &head, &work);
		assert!(!there(), "nobody committed it");
		run(&["switch", "-qc", "work"]);
		run(&["add", "--all"]);
		run(&["commit", "-qm", "two"]);
		assert!(!there(), "it is on a branch of its own");
		run(&["switch", "-q", "main"]);
		run(&["commit", "-qm", "the user's own", "--allow-empty"]);
		assert!(!there(), "main got on without it");
		run(&["merge", "-q", "--no-ff", "-m", "three", "work"]);
		assert!(there());
	}

	fn write(dir: &Path, name: &str, text: &str) {
		let path = dir.join(name);
		fs::create_dir_all(path.parent().expect("a folder")).expect("made");
		fs::write(path, text).expect("written");
	}

	#[test]
	fn new_files_count_what_was_changed_before_does_not_and_the_index_stays() {
		let home = tempfile::tempdir().expect("a directory");
		let dir = home.path();
		assert_eq!(snapshot(dir), None, "no repository");
		let run = |args: &[&str]| git(dir, None, args).expect("git runs");
		run(&["init", "-q"]);
		write(dir, "src/a.rs", "fn a() {}\n");
		write(dir, "Cargo.toml", "[package]\n");
		run(&["add", "."]);
		run(&["-c", "user.name=a", "-c", "user.email=a@b", "commit", "-qm", "one"]);
		// The user was at it before the round began.
		write(dir, "Cargo.toml", "[package]\nname = \"a\"\n");
		let base = snapshot(dir).expect("a repository");
		let before = run(&["status", "--porcelain"]);

		assert_eq!(since(dir, &base, &[]).as_deref(), Some(""), "nothing changed since");
		write(dir, "src/a.rs", "fn a() { b() }\n");
		write(dir, "src/new.rs", "fn b() {}\n");
		write(dir, "db/migrations/1.sql", "create table a;\n");
		let all = since(dir, &base, &[]).expect("a diff");
		assert_eq!(read(&all), [Stop::Schema("db/migrations/1.sql".into())]);
		let own = since(dir, &base, &["src".into(), "not/there".into()]).expect("a diff");
		assert!(own.contains("+fn b() {}") && own.contains("+fn a() { b() }"), "{own}");
		assert_eq!(read(&own), []);
		fs::remove_dir_all(dir.join("db")).expect("removed");
		fs::remove_file(dir.join("src/new.rs")).expect("removed");
		write(dir, "src/a.rs", "fn a() {}\n");
		assert_eq!(run(&["status", "--porcelain"]), before);
	}
}
