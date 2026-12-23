//! What changed in a folder since a round began, for [`super::guard`] to read.
//!
//! Git is asked on an index of its own: files nobody added yet count, and the
//! user's index stays as it is.

use std::{ffi::OsStr, fs, path::Path, process::Stdio};

use tempfile::TempDir;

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

#[cfg(test)]
mod tests {
	use super::*;
	use crate::auto::guard::{Stop, read};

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
