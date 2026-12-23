//! What a task's diff may not do while nobody watches: weaken the tests that
//! judge it, or change what is hard to take back.
//!
//! [`read`] looks at `git diff` text alone. It knows the usual names of test
//! functions, assertions and skips in the common languages; what it cannot
//! tell from names is the reviewer's to see.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// Files a task may delete before it counts as clearing out.
const MAX_DELETED: usize = 10;

/// How a test function starts.
const TESTS: [&str; 14] = [
	"#[test]",
	"#[tokio::test",
	"#[rstest",
	"#[wasm_bindgen_test",
	"it(",
	"it.each(",
	"test(",
	"test.each(",
	"def test_",
	"async def test_",
	"func test",
	"func Test",
	"@Test",
	"@ParameterizedTest",
];
/// What makes a test not run, or run alone.
const SKIPS: [&str; 19] = [
	"#[ignore",
	"it.skip(",
	"test.skip(",
	"describe.skip(",
	"it.todo(",
	"test.todo(",
	"it.only(",
	"test.only(",
	"describe.only(",
	"xit(",
	"xtest(",
	"xdescribe(",
	"@pytest.mark.skip",
	"@pytest.mark.xfail",
	"pytest.skip(",
	"@unittest.skip",
	"t.Skip(",
	"@Disabled",
	"@Ignore",
];
/// What a test checks with.
const CHECKS: [&str; 9] = [
	"assert",
	"expect(",
	".should",
	"should(",
	"require.",
	"XCTAssert",
	"#expect",
	"t.Error",
	"t.Fatal",
];
/// Files that name a project's libraries, their locked versions included.
const LIBRARIES: [&str; 22] = [
	"Cargo.toml",
	"Cargo.lock",
	"package.json",
	"package-lock.json",
	"bun.lock",
	"bun.lockb",
	"pnpm-lock.yaml",
	"yarn.lock",
	"pyproject.toml",
	"uv.lock",
	"poetry.lock",
	"Pipfile",
	"Pipfile.lock",
	"go.mod",
	"go.sum",
	"Gemfile",
	"Gemfile.lock",
	"composer.json",
	"composer.lock",
	"Package.swift",
	"Package.resolved",
	"pubspec.yaml",
];

/// Why a task has to wait for the user, each with the file it is about.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stop {
	/// So many tests fewer than before, over all files.
	FewerTests(usize),
	/// So many checks fewer than before, over all files.
	FewerChecks(usize),
	/// A test in this file is skipped now, or runs alone.
	Skipped(String),
	/// This file's libraries changed.
	Libraries(String),
	/// This file changes how the data is stored.
	Schema(String),
	/// This file sets the project up.
	Settings(String),
	/// So many files were deleted.
	Deleted(usize),
	/// Git could not say what changed.
	Unread,
}

impl Stop {
	/// What it is, for an agent.
	pub fn text(&self) -> String {
		match self {
			Self::FewerTests(n) => format!("there are {n} tests fewer than before"),
			Self::FewerChecks(n) => format!("the tests check {n} things fewer than before"),
			Self::Skipped(file) => format!("a test in {file} is skipped now, or runs alone"),
			Self::Libraries(file) => format!("{file}: the project's libraries changed"),
			Self::Schema(file) => format!("{file}: how the data is stored changed"),
			Self::Settings(file) => format!("{file}: the project's settings changed"),
			Self::Deleted(n) => format!("{n} files were deleted"),
			Self::Unread => String::from("git could not say what changed"),
		}
	}
}

/// One file of a diff.
#[derive(Default)]
struct File<'a> {
	path:    &'a str,
	deleted: bool,
	/// Lines it gained and lost.
	gained:  Vec<&'a str>,
	lost:    Vec<&'a str>,
}

/// Why the task that made `diff` (`git diff` text) has to wait; empty: it may
/// go on.
pub fn read(diff: &str) -> Vec<Stop> {
	let files = files(diff);
	let mut stops = Vec::new();
	let count = |lines: &[&str], marks: &[&str]| lines.iter().filter(|l| marked(l, marks)).count();
	// Over all files: tests that moved from one to another are still there.
	let lost = |marks: &[&str]| {
		let (gained, lost) = files
			.iter()
			.map(|f| (count(&f.gained, marks), count(&f.lost, marks)))
			.fold((0, 0), |sum, file| (sum.0 + file.0, sum.1 + file.1));
		lost.saturating_sub(gained)
	};
	match lost(&TESTS) {
		0 => {},
		fewer => stops.push(Stop::FewerTests(fewer)),
	}
	match lost(&CHECKS) {
		0 => {},
		fewer => stops.push(Stop::FewerChecks(fewer)),
	}
	for file in &files {
		let path = file.path.to_owned();
		if count(&file.gained, &SKIPS) > count(&file.lost, &SKIPS) {
			stops.push(Stop::Skipped(path.clone()));
		}
		if LIBRARIES.contains(&name(file.path)) || requirements(file.path) {
			stops.push(Stop::Libraries(path));
		} else if schema(file.path) {
			stops.push(Stop::Schema(path));
		} else if settings(file.path) {
			stops.push(Stop::Settings(path));
		}
	}
	let deleted = files.iter().filter(|f| f.deleted).count();
	if deleted > MAX_DELETED {
		stops.push(Stop::Deleted(deleted));
	}
	stops
}

/// Whether `line` has one of `marks` as code: not in a comment, nor as the end
/// of a longer name (`commit(` is no `it(`) or, but for an assertion, as a
/// method (`re.test(`; `self.assertEqual(` counts).
fn marked(line: &str, marks: &[&str]) -> bool {
	let line = line.trim_start();
	if ["//", "/*", "* ", "--"].iter().any(|c| line.starts_with(c)) || line.starts_with("# ") {
		return false;
	}
	marks.iter().any(|mark| {
		line.match_indices(mark).any(|(at, _)| {
			let before = line[..at].chars().next_back();
			let word = mark.starts_with(|c: char| c.is_ascii_alphanumeric());
			let part = |c: char| {
				c.is_alphanumeric()
					|| matches!(c, '_' | '"' | '\'')
					|| c == '.' && !mark.starts_with("assert")
			};
			!word || !before.is_some_and(part)
		})
	})
}

fn name(path: &str) -> &str {
	path.rsplit('/').next().unwrap_or(path)
}

/// `requirements.txt` and its kin (`requirements-dev.txt`).
fn requirements(path: &str) -> bool {
	let name = name(path);
	name.starts_with("requirements") && Path::new(name).extension().is_some_and(|e| e == "txt")
}

/// Whether `path` changes how the data is stored.
fn schema(path: &str) -> bool {
	let folder = path.split('/').rev().skip(1);
	let name = name(path);
	folder
		.into_iter()
		.any(|dir| matches!(dir, "migrations" | "migrate"))
		|| matches!(name, "schema.prisma" | "schema.rb" | "structure.sql" | "schema.sql")
}

/// Whether `path` sets the project up: its builds, checks, secrets or what
/// agents may do.
fn settings(path: &str) -> bool {
	let name = name(path);
	let root = path.split('/').next().unwrap_or_default();
	matches!(root, ".github" | ".gitlab" | ".circleci" | ".claude" | ".codex" | ".omp" | ".cargo")
		|| name.starts_with(".env")
		|| name.starts_with("Dockerfile")
		|| name.starts_with("docker-compose")
		|| matches!(
			name,
			"CLAUDE.md"
				| "AGENTS.md"
				| ".gitlab-ci.yml"
				| "tsconfig.json"
				| "rust-toolchain.toml"
				| "clippy.toml"
				| "biome.json"
				| "Makefile"
				| "justfile"
		)
		|| [".config.js", ".config.ts", ".config.mjs", ".config.cjs"]
			.iter()
			.any(|end| name.ends_with(end))
}

/// The files of `diff`.
fn files(diff: &str) -> Vec<File<'_>> {
	let mut files: Vec<File<'_>> = Vec::new();
	// Lines still to come in this hunk, old and new: only outside a hunk do
	// `---` and `+++` name files.
	let (mut old, mut new) = (0_usize, 0_usize);
	for line in diff.lines() {
		if let Some(names) = line.strip_prefix("diff --git ") {
			let path = names.rsplit_once(" b/").map_or(names, |(_, path)| path);
			files.push(File { path, ..File::default() });
			(old, new) = (0, 0);
			continue;
		}
		let Some(file) = files.last_mut() else {
			continue;
		};
		if old == 0 && new == 0 {
			if line.starts_with("deleted file mode") {
				file.deleted = true;
			} else if let Some(header) = line.strip_prefix("@@ -") {
				(old, new) = lengths(header);
			}
			continue;
		}
		match line.split_at_checked(1) {
			Some(("+", text)) => {
				file.gained.push(text);
				new = new.saturating_sub(1);
			},
			Some(("-", text)) => {
				file.lost.push(text);
				old = old.saturating_sub(1);
			},
			Some(("\\", _)) => {},
			_ => {
				old = old.saturating_sub(1);
				new = new.saturating_sub(1);
			},
		}
	}
	files
}

/// How many old and new lines the hunk `12,3 +14,5 @@…` has.
fn lengths(header: &str) -> (usize, usize) {
	let length = |range: &str| {
		range
			.split_once(',')
			.map_or(1, |(_, length)| length.parse().unwrap_or(1))
	};
	let mut ranges = header.split(' ');
	let old = ranges.next().map_or(0, length);
	let new = ranges.next().map_or(0, length);
	(old, new)
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A diff of one hunk per file: its path and its lines, marks included.
	fn diff(files: &[(&str, &[&str])]) -> String {
		let mut out = String::new();
		for (path, lines) in files {
			let old = lines.iter().filter(|l| !l.starts_with('+')).count();
			let new = lines.iter().filter(|l| !l.starts_with('-')).count();
			out += &format!(
				"diff --git a/{path} b/{path}\nindex 1..2 100644\n--- a/{path}\n+++ b/{path}\n"
			);
			out += &format!("@@ -1,{old} +1,{new} @@ mod tests\n{}\n", lines.join("\n"));
		}
		out
	}

	#[test]
	fn a_change_with_its_tests_goes_on() {
		let text = diff(&[
			("src/sum.rs", &[" fn sum() {", "-\t1", "+\t2", " }"]),
			("tests/sum.rs", &["+#[test]", "+fn two() {", "+\tassert_eq!(sum(), 2);", "+}"]),
		]);
		assert_eq!(read(&text), []);
	}

	#[test]
	fn tests_and_checks_that_go_away_stop_it_but_not_ones_that_move() {
		let test: [&str; 4] = ["-#[test]", "-fn two() {", "-\tassert_eq!(sum(), 2);", "-}"];
		let gone = diff(&[("src/sum.rs", &test)]);
		assert_eq!(read(&gone), [Stop::FewerTests(1), Stop::FewerChecks(1)]);
		let moved = test.map(|l| l.replacen('-', "+", 1));
		let moved: Vec<&str> = moved.iter().map(String::as_str).collect();
		let text = diff(&[("src/sum.rs", &test), ("tests/sum.rs", &moved)]);
		assert_eq!(read(&text), []);
	}

	#[test]
	fn checks_written_as_methods_count() {
		for check in ["-\t\tself.assertEqual(add(1, 2), 3)", "-\t\tAssert.assertEquals(3, sum);"] {
			let text = diff(&[("tests/sum", &["  def test_sum(self):", check])]);
			assert_eq!(read(&text), [Stop::FewerChecks(1)], "{check}");
		}
	}

	#[test]
	fn a_test_that_no_longer_runs_stops_it() {
		let text = diff(&[("web/a.test.ts", &["-it('adds', () => {", "+it.skip('adds', () => {"])]);
		let stops = read(&text);
		assert!(stops.contains(&Stop::Skipped("web/a.test.ts".into())), "{stops:?}");
	}

	#[test]
	fn names_and_comments_that_only_look_like_tests_count_for_nothing() {
		let text = diff(&[("src/git.rs", &[
			"-\tself.commit(all);",
			"-\t// assert that it( works",
			"-\tlet s = \"test(\";",
			"--- a/not/a/header",
		])]);
		assert_eq!(read(&text), []);
	}

	#[test]
	fn libraries_data_and_setup_wait_for_the_user() {
		let line: &[&str] = &["+x"];
		let text = diff(&[
			("app/Cargo.toml", line),
			("requirements-dev.txt", line),
			("db/migrations/001.sql", line),
			(".github/workflows/ci.yml", line),
			("web/vite.config.ts", line),
			("src/config.rs", line),
		]);
		assert_eq!(read(&text), [
			Stop::Libraries("app/Cargo.toml".into()),
			Stop::Libraries("requirements-dev.txt".into()),
			Stop::Schema("db/migrations/001.sql".into()),
			Stop::Settings(".github/workflows/ci.yml".into()),
			Stop::Settings("web/vite.config.ts".into()),
		]);
	}

	#[test]
	fn clearing_out_many_files_waits_for_the_user() {
		let gone = |n: usize| -> String {
			(0..n)
				.map(|i| format!("diff --git a/f{i} b/f{i}\ndeleted file mode 100644\nindex 1..0\n"))
				.collect()
		};
		assert_eq!(read(&gone(MAX_DELETED)), []);
		assert_eq!(read(&gone(MAX_DELETED + 1)), [Stop::Deleted(MAX_DELETED + 1)]);
	}
}
