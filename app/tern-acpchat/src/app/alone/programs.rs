//! The programs a shell line may run while nobody is there to ask, and how.
//!
//! A program, subcommand or option that is not listed here is refused. The
//! lists are space-separated names; an option that takes a value stands in a
//! list of its own, so that its value is not taken for a file or a subcommand.

use std::path::{Path, PathBuf};

use super::{
	Alone, Checked,
	line::{self, Join, Word, is_number},
};

/// How far one command may run another (`tern team check`, `timeout`, `sh -c`).
const DEPTH: u8 = 4;

const SHELLS: &str = "sh bash zsh dash";

/// Programs that say something and touch no file, whatever they are given.
const SAY: &str = "echo printf true false pwd seq expr uname nproc whoami which sw_vers tr";
/// Programs that only read the files they are given, whatever their options.
const READ: &str = "cat wc nl tac rev paste comm cmp ls du stat readlink realpath basename \
                    dirname column strings od md5 md5sum shasum sha1sum sha256sum cksum test [";

const GREP: &str =
	"-r -n -i -l -L -c -v -w -x -o -h -H -E -F -P -G -s -q -a -I -z -Z -b -# --recursive \
	 --line-number --ignore-case --files-with-matches --files-without-match --count --invert-match \
	 --word-regexp --line-regexp --only-matching --no-filename --with-filename --extended-regexp \
	 --fixed-strings --perl-regexp --quiet --silent --no-messages --text --color --null";
const GREP_VALUED: &str = "-A -B -C -m -e --regexp --include --exclude --exclude-dir --max-count \
                           --context --after-context --before-context --binary-files \
                           --directories -d";
const RG: &str =
	"-n -N -i -l -c -v -w -x -o -F -P -U -S -s -H -I -a -q -p -u -uu -uuu -0 --files --hidden \
	 --no-ignore --no-ignore-vcs --json --count --count-matches --files-with-matches \
	 --files-without-match --ignore-case --line-number --no-line-number --no-heading --heading \
	 --no-filename --with-filename --only-matching --fixed-strings --multiline --multiline-dotall \
	 --word-regexp --line-regexp --invert-match --smart-case --case-sensitive --trim --vimgrep \
	 --type-list --stats --no-messages --pcre2 --null --column --quiet --text --pretty";
const RG_VALUED: &str = "-A -B -C -e -g -t -T -m -r -M -d -j --regexp --glob --iglob --type \
                         --type-not --max-count --max-depth --context --after-context \
                         --before-context --color --sort --sortr --replace --max-columns \
                         --max-filesize --context-separator --threads";

/// What git's subcommands that only tell something take.
const GIT_TELLS: &str = "status diff log show blame shortlog rev-parse rev-list merge-base \
                         ls-files ls-tree describe show-ref diff-tree diff-index cat-file \
                         name-rev whatchanged check-ignore for-each-ref count-objects";
const GIT_TOLD: &str =
	"-# -a -b -c -e -h -i -l -m -n -o -p -q -r -s -t -v -vv -w -z -E -F -M -C -D -R -u -uno \
	 -unormal -uall --abbrev --abbrev-commit --abbrev-ref --absolute-git-dir --all --always \
	 --ancestry-path --branch --branches --cached --cc --check --cherry --cherry-mark \
	 --cherry-pick --color --color-words --column --count --cumulative --date-order --decorate \
	 --deleted --dirstat --dirty --email --exact-match --exclude-standard --exit-code \
	 --find-copies --find-renames --first-parent --follow --full-history --full-index --full-name \
	 --full-tree --git-dir --graph --heads --histogram --ignore-all-space --ignore-blank-lines \
	 --ignore-case --ignore-space-change --ignored --independent --is-ancestor \
	 --is-inside-work-tree --left-only --left-right --line-porcelain --log-size --long --merge \
	 --merge-base --merges --minimal --modified --name-only --name-status --no-abbrev --no-color \
	 --no-commit-id --no-decorate --no-ext-diff --no-merges --no-notes --no-patch --no-prefix \
	 --no-renames --no-textconv --numstat --octopus --oneline --others --parents --patch \
	 --patch-with-stat --patience --pickaxe-all --pickaxe-regex --porcelain --quiet --raw \
	 --relative --remotes --reverse --right-only --root --shortstat --short --show-current \
	 --show-prefix --show-signature --show-stash --show-toplevel --simplify-merges --source \
	 --staged --stage --stat --stat-width --summary --symbolic --symbolic-full-name --tags --text \
	 --topo-order --unmerged --untracked-files --verbose --verify --walk-reflogs --word-diff";
const GIT_TOLD_VALUED: &str = "-L -G -S -U --after --anchored --author --before --committer \
                               --contains --date --diff-algorithm --diff-filter --format --grep \
                               --inter-hunk-context --match --max-count --merged --no-merged \
                               --points-at --pretty --since --skip --sort --unified --until \
                               --word-diff-regex";

/// What a package manager takes before the name of a script.
const SCRIPT: &str = "-s --silent -q --quiet --if-present --workspaces -ws \
                      --include-workspace-root -r --recursive --no-color --color --parallel \
                      --no-bail";
const SCRIPT_VALUED: &str = "-w --workspace -F --filter";
/// The same for the options that run it in another folder.
const SCRIPT_IN: &str = "--prefix -C --dir --cwd";
/// Scripts that go by these names alone with yarn, pnpm and bun.
const SCRIPTS: &str = "test build lint format fmt check typecheck type-check tsc unit e2e coverage";

const CARGO: &str = "build b check c test t clippy fmt run r doc bench tree metadata version";
const CARGO_FLAGS: &str = "--all --workspace --all-targets --all-features --no-default-features \
                           --release -r --lib --bins --tests --examples --benches --doc --no-run \
                           --no-fail-fast --locked --offline --frozen --keep-going -q --quiet -v \
                           -vv --verbose --no-deps --check --no-capture --nocapture -d -i";
const CARGO_VALUED: &str =
	"-p --package --exclude --features -F --test --bin --example --bench --target --profile -j \
	 --jobs --manifest-path --target-dir --message-format --color -E --filter-expr --run-ignored \
	 --retries --test-threads --partition --edges --depth --invert --format-version --prune";
/// What test binaries take after `--`.
const TEST_FLAGS: &str =
	"--nocapture --no-capture --ignored --include-ignored --exact --list --show-output -q --quiet";
const TEST_VALUED: &str = "--test-threads --skip --format --color";

/// Words that say a script sends the work somewhere, changes a database or the
/// libraries, or throws something away.
const SENDS: &str = "push release upload ship rollout promote reset drop destroy wipe nuke flush \
                     seed fresh migrate migration migrations rollback truncate purge install \
                     uninstall upgrade";
/// Scripts that go on until somebody stops them.
const ENDLESS: &str = "dev start serve server watch preview";

/// A tool that checks, tests, builds or formats.
struct Tool {
	/// Its name, with the subcommand all of this is about, if it needs one.
	name:   &'static str,
	/// Its options without a value.
	flags:  &'static str,
	/// Those with one.
	valued: &'static str,
	/// Those with the name of a file it writes.
	out:    &'static str,
	/// Those that have it change the files it is given.
	fix:    &'static str,
	/// It changes them unless it is given one of these; empty: it does not.
	dry:    &'static str,
}

const fn tool(name: &'static str, flags: &'static str, valued: &'static str) -> Tool {
	Tool { name, flags, valued, out: "", fix: "", dry: "" }
}

const TSC: Tool = Tool {
	out: "--outDir --outFile --tsBuildInfoFile --declarationDir",
	..tool(
		"tsc",
		"--noEmit -b --build --pretty --strict --skipLibCheck --listFiles --version -v \
		 --incremental --diagnostics --extendedDiagnostics --emitDeclarationOnly --declaration -d",
		"-p --project --target --module --jsx --moduleResolution --lib --types",
	)
};
const PHPUNIT: Tool = tool(
	"phpunit",
	"--testdox --stop-on-failure --no-coverage --parallel --compact --ci --bail --colors",
	"--filter --testsuite --group --exclude-group -c --configuration",
);
const MYPY: Tool = tool(
	"mypy",
	"--strict --ignore-missing-imports --no-incremental --pretty --show-error-codes \
	 --no-error-summary --namespace-packages --explicit-package-bases",
	"--config-file --python-version -p -m --exclude --follow-imports --platform",
);
const PHPSTAN: Tool = tool(
	"phpstan analyse",
	"--no-progress -v --ansi --no-ansi",
	"-l --level -c --configuration --memory-limit --error-format",
);
const PYRIGHT: Tool = tool(
	"pyright",
	"--stats --verbose --warnings --outputjson --version",
	"-p --project --pythonversion --pythonplatform --level",
);

const TOOLS: &[Tool] = &[
	TSC,
	Tool { name: "vue-tsc", ..TSC },
	Tool {
		out: "-o --output-file",
		fix: "--fix",
		..tool(
			"eslint",
			"--quiet --cache --no-cache --version -v --no-error-on-unmatched-pattern \
			 --no-warn-ignored --report-unused-disable-directives",
			"--ext -c --config --max-warnings -f --format --rule --concurrency",
		)
	},
	Tool {
		fix: "--write -w",
		..tool(
			"prettier",
			"--check -c --list-different -l --ignore-unknown -u --no-config",
			"--config --ignore-path --parser --log-level",
		)
	},
	Tool {
		fix: "--write --fix --unsafe",
		..tool(
			"biome check",
			"--error-on-warnings --staged --no-errors-on-unmatched",
			"--reporter --max-diagnostics --config-path",
		)
	},
	Tool {
		fix: "--write --fix --unsafe",
		..tool(
			"biome lint",
			"--error-on-warnings --staged --no-errors-on-unmatched",
			"--reporter --max-diagnostics --config-path",
		)
	},
	Tool {
		fix: "--write --fix",
		..tool(
			"biome format",
			"--staged --no-errors-on-unmatched",
			"--reporter --max-diagnostics --config-path",
		)
	},
	tool(
		"biome ci",
		"--error-on-warnings --no-errors-on-unmatched",
		"--reporter --max-diagnostics --config-path",
	),
	Tool {
		fix: "--fix",
		..tool("oxlint", "--quiet --deny-warnings", "-c --config -D -W -A -f --format --max-warnings")
	},
	Tool {
		fix: "--fix",
		..tool(
			"stylelint",
			"--quiet -q --allow-empty-input",
			"-c --config --max-warnings --mw -f --formatter",
		)
	},
	VITEST_RUN,
	Tool { name: "vitest related", ..VITEST_RUN },
	tool("vitest list", "--json", "-t --testNamePattern --project --config --dir --root"),
	Tool {
		out: "--outputFile",
		fix: "-u --updateSnapshot",
		..tool(
			"jest",
			"--coverage --ci --runInBand -i --passWithNoTests --silent --verbose --no-cache --bail \
			 --onlyChanged --findRelatedTests --detectOpenHandles --forceExit --json --listTests \
			 --watchAll=false",
			"-t --testNamePattern -c --config --testPathPattern --testPathPatterns --maxWorkers -w \
			 --reporters --selectProjects --shard --rootDir --testTimeout --env",
		)
	},
	tool(
		"mocha",
		"--exit --recursive --bail -b --color --check-leaks",
		"--grep -g --timeout -t --config --spec --reporter -R --extension -r --require",
	),
	Tool {
		fix: "-u --update-snapshots",
		..tool(
			"playwright test",
			"--list --quiet --forbid-only --fully-parallel --last-failed --pass-with-no-tests -x",
			"-g --grep --grep-invert --project --config -c --workers -j --reporter --retries \
			 --timeout --max-failures --shard --trace",
		)
	},
	tool("cypress run", "--headless --quiet --e2e --component", "--spec --browser --config-file"),
	Tool {
		out: "--outDir",
		..tool("vite build", "--emptyOutDir", "--mode -m --config -c --logLevel")
	},
	tool("next build", "--no-lint --debug --turbo --turbopack", ""),
	Tool { fix: "--fix", ..tool("next lint", "--quiet --strict", "--dir --file --max-warnings") },
	tool("astro build", "", ""),
	tool("astro check", "", "--root --tsconfig"),
	tool("svelte-kit sync", "", ""),
	tool(
		"svelte-check",
		"--fail-on-warnings --no-tsconfig",
		"--tsconfig --workspace --threshold --output",
	),
	Tool {
		out: "-d --out-dir",
		..tool("tsup", "--dts --minify --clean --sourcemap --silent", "--format --target --config")
	},
	Tool {
		out: "--junitxml --junit-xml",
		..tool(
			"pytest",
			"-q -v -vv -vvv -x -s -l --lf --ff --nf --sw --last-failed --failed-first --co \
			 --collect-only --no-header --no-cov --disable-warnings --strict-markers --strict-config \
			 --cov --quiet --verbose --exitfirst",
			"-k -m -n --tb --maxfail --cov-report --durations --timeout -W -r --rootdir -c -p \
			 --ignore --deselect --cov-config --cov-fail-under --color --log-level --log-cli-level \
			 --import-mode",
		)
	},
	tool("unittest", "-v -q -f -b -c", "-k -s -p -t"),
	MYPY,
	PYRIGHT,
	Tool { name: "basedpyright", ..PYRIGHT },
	Tool {
		fix: "--fix --unsafe-fixes",
		..tool(
			"ruff check",
			"--diff --no-cache --quiet -q --preview --no-fix --statistics --exit-zero",
			"--select --ignore --extend-select --config --line-length --target-version \
			 --output-format --exclude",
		)
	},
	Tool {
		dry: "--check --diff",
		..tool(
			"ruff format",
			"--no-cache --quiet -q --preview",
			"--config --line-length --target-version --exclude",
		)
	},
	Tool {
		dry: "--check --diff",
		..tool(
			"black",
			"-q -v --quiet --verbose --fast --safe --preview -S",
			"-l --line-length -t --target-version --config --exclude --include",
		)
	},
	Tool {
		dry: "--check --check-only -c --diff",
		..tool("isort", "-q --quiet", "--profile -l --line-length --settings-path")
	},
	Tool {
		out: "--output-file",
		..tool(
			"flake8",
			"-q -v --count --statistics --show-source",
			"--select --ignore --extend-ignore --max-line-length --config --exclude --max-complexity",
		)
	},
	tool("pylint", "-E --errors-only", "--rcfile --disable --enable -d -e -j --output-format"),
	tool(
		"coverage report",
		"-m --show-missing --skip-covered --skip-empty",
		"--include --omit --fail-under --precision",
	),
	PHPUNIT,
	Tool { name: "pest", ..PHPUNIT },
	Tool { dry: "--test", ..tool("pint", "-v", "--preset --config") },
	PHPSTAN,
	Tool { name: "phpstan analyze", ..PHPSTAN },
	Tool {
		out: "-o --out",
		..tool(
			"rspec",
			"--fail-fast --only-failures --dry-run --color",
			"-e --example -t --tag -f --format --seed --order -P --pattern",
		)
	},
	Tool {
		fix: "-a -A -x --autocorrect --autocorrect-all --fix-layout",
		..tool(
			"rubocop",
			"-P --parallel -D --lint -l --force-exclusion",
			"--only --except -c --config -f --format --fail-level",
		)
	},
	Tool {
		fix: "--fix",
		..tool(
			"golangci-lint run",
			"-v --new --tests",
			"-c --config --timeout --enable --disable -E -D --new-from-rev --out-format",
		)
	},
	Tool { fix: "-w", ..tool("gofmt", "-l -d -s -e", "") },
	Tool { dry: "--check", ..tool("rustfmt", "-l -v -q", "--edition --config") },
	tool("shellcheck", "-x -a", "-s --shell -e --exclude -S --severity -f --format"),
	Tool { fix: "-w", ..tool("shfmt", "-d -l -s -ci -bn -sr", "-i -ln") },
	tool("actionlint", "-verbose", "-ignore -format"),
	tool("hadolint", "--no-fail", "-c --config --ignore -f --format"),
	tool(
		"swift build",
		"-v --build-tests",
		"-c --configuration --target --product --package-path -j --jobs",
	),
	tool(
		"swift test",
		"-v --parallel --enable-code-coverage --skip-build -l",
		"-c --configuration --filter --skip --package-path -j --jobs",
	),
	tool("dotnet build", "--no-restore", "-c --configuration -f --framework -v --verbosity"),
	tool(
		"dotnet test",
		"--no-restore --no-build",
		"-c --configuration -f --framework -v --verbosity --filter",
	),
	tool("cmake --build", "-v --verbose", "-j --parallel --target -t --config"),
	tool(
		"ctest",
		"--output-on-failure -V -VV -N -Q --rerun-failed",
		"--test-dir -R -E -L -j --parallel --timeout",
	),
];

const VITEST_RUN: Tool = Tool {
	out: "--outputFile",
	fix: "-u --update",
	..tool(
		"vitest run",
		"--coverage --no-coverage --passWithNoTests --no-color --typecheck --silent --globals \
		 --no-file-parallelism --run --changed",
		"-t --testNamePattern --reporter --config -c --dir --root -r --environment --pool \
		 --maxWorkers --bail --project --shard --testTimeout --retry",
	)
};

/// What `gh` tells without changing anything.
const GH: &str = "pr-view pr-list pr-diff pr-checks pr-status issue-view issue-list issue-status \
                  run-view run-list release-view release-list repo-view workflow-list label-list";

/// Whether the space-separated `list` has `name`.
fn has(list: &str, name: &str) -> bool {
	list.split_ascii_whitespace().any(|item| item == name)
}

/// The option `-c` of one of the `lists`.
fn letter(lists: Lists<'_>, c: char) -> Option<&'static str> {
	let mut items = lists.iter().flat_map(|list| list.split_ascii_whitespace());
	items.find(|item| {
		let mut chars = item.chars();
		chars.next() == Some('-') && chars.next() == Some(c) && chars.next().is_none()
	})
}

/// Lists of options.
type Lists<'a> = &'a [&'static str];

/// A program's arguments, told apart.
#[derive(Default)]
struct Args<'w> {
	/// Those that are no options.
	plain:  Vec<&'w Word>,
	/// The options.
	given:  Vec<&'w str>,
	/// The values of options, each with its option.
	values: Vec<(&'w str, &'w str)>,
}

impl<'w> Args<'w> {
	/// The arguments `words` of `program`, which takes the options `flags`, and
	/// `valued` with a value.
	fn of(
		program: &str,
		words: &'w [Word],
		flags: Lists<'_>,
		valued: Lists<'_>,
	) -> Result<Self, String> {
		Self::told_apart(program, words, flags, valued, true)
	}

	/// The same for a program whose long options begin with one `-`, so that
	/// `-xvf` is no `-x -v -f`.
	fn whole(
		program: &str,
		words: &'w [Word],
		flags: &'static str,
		valued: &'static str,
	) -> Result<Self, String> {
		Self::told_apart(program, words, &[flags], &[valued], false)
	}

	fn told_apart(
		program: &str,
		words: &'w [Word],
		flags: Lists<'_>,
		valued: Lists<'_>,
		joined: bool,
	) -> Result<Self, String> {
		let known = |lists: Lists<'_>, name: &str| lists.iter().any(|list| has(list, name));
		let mut args = Self::default();
		let mut words = words.iter();
		while let Some(word) = words.next() {
			let text = word.text.as_str();
			if text == "--" {
				args.plain.extend(words);
				break;
			}
			if text == "-" || !text.starts_with('-') {
				args.plain.push(word);
				continue;
			}
			let unknown = || {
				Err(format!(
					"`{program}` with the option `{text}` is not among what may run unattended"
				))
			};
			let mut next = |option: &str| {
				let word = words
					.next()
					.ok_or_else(|| format!("`{option}` needs a value"))?;
				if word.glob {
					return Err(format!("put the value of `{option}` in quotes"));
				}
				Ok(word.text.as_str())
			};
			if word.glob {
				return Err(format!("put `{text}` in quotes"));
			}
			let (name, value) = match text.split_once('=') {
				Some((name, value)) => (name, Some(value)),
				None => (text, None),
			};
			if known(valued, name) {
				let value = match value {
					Some(value) => value,
					None => next(name)?,
				};
				args.given.push(name);
				args.values.push((name, value));
				continue;
			}
			if known(flags, name) || known(flags, text) {
				args.given.push(name);
				args.values.extend(value.map(|value| (name, value)));
				continue;
			}
			let mut rest = &text[1..];
			if rest.starts_with('-') || !joined {
				return unknown();
			}
			if is_number(rest) && known(flags, "-#") {
				continue;
			}
			// `-xvf FILE`, `-n20`
			while let Some(c) = rest.chars().next() {
				rest = &rest[c.len_utf8()..];
				if let Some(name) = letter(valued, c) {
					let value = if rest.is_empty() { next(name)? } else { rest };
					args.given.push(name);
					args.values.push((name, value));
					break;
				}
				let Some(name) = letter(flags, c) else {
					return unknown();
				};
				args.given.push(name);
				if is_number(rest) {
					break;
				}
			}
		}
		Ok(args)
	}

	/// Whether one of the options `list` is given.
	fn any(&self, list: &str) -> bool {
		self.given.iter().any(|name| has(list, name))
	}

	fn value(&self, list: &str) -> Option<&'w str> {
		let mut values = self.values.iter();
		values
			.find(|(name, _)| has(list, name))
			.map(|(_, value)| *value)
	}
}

/// A line that goes `cd FOLDER && …`.
fn cd_first(line: &str) -> Option<PathBuf> {
	let runs = line::read(line).ok()?;
	match runs.first()?.words.as_slice() {
		[cd, to] if cd.text == "cd" => Some(PathBuf::from(&to.text)),
		_ => None,
	}
}

/// Whether `line` does the same in whatever folder its shell is: it goes to a
/// folder by its whole path first, or only talks to the team.
pub(super) fn says_where(line: &str) -> bool {
	let talks = |words: &[Word]| {
		let word = |at: usize| words.get(at).map(|word| word.text.as_str());
		word(0) == Some("tern") && word(1) == Some("team") && word(2) != Some("check")
	};
	cd_first(line).is_some_and(|to| to.is_absolute())
		|| line::read(line).is_ok_and(|runs| {
			let plain =
				|run: &line::Run| talks(&run.words) && run.writes.is_empty() && run.reads.is_empty();
			runs.iter().all(plain)
		})
}

/// Whether `line` leaves the shell it runs in elsewhere than in the chat's
/// folder; `None` when it leaves it where it was.
pub(super) fn ends_elsewhere(alone: &Alone, line: &str) -> Option<bool> {
	const GO: &str = "cd pushd popd";
	let Ok(runs) = line::read(line) else {
		let mut words = line.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'));
		return words.any(|word| has(GO, word)).then_some(true);
	};
	let mut gone = None;
	for run in &runs {
		let [first, rest @ ..] = run.words.as_slice() else {
			continue;
		};
		if has(GO, &first.text) {
			let home = matches!(rest, [to] if Path::new(&to.text).is_absolute()
				&& alone
					.within(&alone.dir, Path::new(&to.text))
					.is_ok_and(|to| to.as_os_str().is_empty()));
			gone = Some(!home);
		}
	}
	gone
}

/// What a program is.
enum Called<'w> {
	/// One known by this name.
	Name(&'w str),
	/// A script of the project.
	Script,
}

/// A shell in the chat's folder.
#[derive(Clone)]
pub(super) struct Shell<'a> {
	alone: &'a Alone,
	/// The folder it is in, inside the chat's.
	at:    PathBuf,
}

impl<'a> Shell<'a> {
	pub(super) const fn new(alone: &'a Alone, at: PathBuf) -> Self {
		Self { alone, at }
	}

	/// Whether `line` may run in it. `depth` commands run this one.
	pub(super) fn line(&self, line: &str, depth: u8) -> Checked {
		const CD: &str = "`cd` goes at the beginning, followed by `&&`: `cd FOLDER && COMMAND`";
		let runs = line::read(line)?;
		let mut shell = self.clone();
		let mut went = false;
		for (at, run) in runs.iter().enumerate() {
			if went && !matches!(run.after, Join::And | Join::Pipe) {
				return Err(CD.into());
			}
			for word in &run.reads {
				if word.text != "/dev/null" {
					shell.names(&word.text)?;
				}
				if word.glob {
					return Err(format!("name the file `{}` stands for", word.text));
				}
			}
			for word in &run.writes {
				if !has("/dev/null /dev/stdout /dev/stderr", &word.text) {
					shell.changes(word)?;
				}
			}
			let words = settings(&shell, &run.words)?;
			let sent = words.first().is_some_and(|word| word.text == "colab");
			if sent && run.reads.iter().any(|word| word.text != "/dev/null") {
				return Err(
					"nothing but `/dev/null` may be fed to a machine: use `colab upload`".into(),
				);
			}
			if words.first().is_some_and(|word| word.text == "cd") {
				let [_, to] = words else {
					return Err(CD.into());
				};
				let piped = |run: &line::Run| run.after == Join::Pipe;
				let alone = matches!(run.after, Join::Then | Join::And)
					&& !runs.get(at + 1).is_some_and(piped)
					&& !to.glob
					&& !to.text.starts_with('-');
				if !alone {
					return Err(CD.into());
				}
				let to = shell.alone.within(&shell.at, Path::new(&to.text))?;
				shell.at = shell.alone.dir.join(to);
				went = true;
				continue;
			}
			shell.program(words, run.after == Join::Pipe, depth)?;
		}
		Ok(())
	}

	/// Whether the program and arguments `words` may run without a shell.
	pub(super) fn words(&self, words: &[&str]) -> Checked {
		let words: Vec<Word> = words
			.iter()
			.map(|&text| Word { text: text.to_owned(), glob: false })
			.collect();
		self.program(&words, false, 0)
	}

	/// Whether what `text` may name, alone or as parts of it, is in the folder.
	fn names(&self, text: &str) -> Checked {
		if text.contains("://") {
			return Err(format!("`{text}` is not in the folder"));
		}
		if text.contains('{') && text.contains('"') {
			return Err(format!("settings such as `{text}` go in a file of the project"));
		}
		// A link may have any of the signs below in its name.
		let whole = self.at.join(text);
		if whole.symlink_metadata().is_ok() {
			return self.alone.inside(&self.at, &whole);
		}
		for (at, name) in text.split(['=', ',', ':']).enumerate() {
			let option = at == 0 && name.starts_with('-') && name.contains('/');
			if option || name.starts_with('~') {
				return Err(format!("`{text}` may lead out of the folder"));
			}
			// Nothing on disk has so long a name.
			let words = name.len() > 255 && !name.contains('/');
			if !words && !has("/dev/null", name) {
				self.alone.inside(&self.at, Path::new(name))?;
			}
		}
		Ok(())
	}

	/// The same for a word that may be read, whose wildcard may stand for
	/// files.
	fn reads(&self, word: &Word) -> Checked {
		if !word.glob {
			return self.names(&word.text);
		}
		let text = word.text.as_str();
		let (dir, last) = text.rsplit_once('/').unwrap_or(("", text));
		if dir.contains(['*', '?', '[']) || last.starts_with('.') || text.starts_with('-') {
			return Err(format!(
				"a wildcard may stand only in the last part of a path, not as in `{text}`; use `rg \
				 --files -g '…'` to find files"
			));
		}
		self.names(dir)?;
		let Ok(entries) = self.at.join(dir).read_dir() else {
			return Ok(());
		};
		let before = last.split(['*', '?', '[']).next().unwrap_or_default();
		let after = last.rsplit(['*', '?', ']']).next().unwrap_or_default();
		for entry in entries.flatten() {
			if dir.is_empty() && entry.file_name().to_string_lossy().starts_with('-') {
				return Err(format!("name the files `{text}` stands for"));
			}
			let name = entry.file_name();
			let may_match = {
				let name = name.to_string_lossy();
				name.starts_with(before) && name.ends_with(after)
			};
			if may_match && entry.path().is_symlink() {
				self.alone.inside(&self.at, &entry.path())?;
			}
		}
		Ok(())
	}

	fn all_reads<'w>(&self, words: impl IntoIterator<Item = &'w Word>) -> Checked {
		words.into_iter().try_for_each(|word| self.reads(word))
	}

	/// Whether `args` name nothing out of the folder.
	fn stays(&self, args: &Args<'_>) -> Checked {
		self.all_reads(args.plain.iter().copied())?;
		args
			.values
			.iter()
			.try_for_each(|(_, value)| self.names(value))
	}

	/// The same, with a pattern before the files unless option `-e` has it.
	fn searches(&self, args: &Args<'_>) -> Checked {
		let files = if args.any("-e --regexp --files --type-list") {
			&args.plain[..]
		} else {
			let (pattern, files) = args
				.plain
				.split_first()
				.ok_or("it does not say what to look for")?;
			if pattern.glob {
				return Err(format!("put the pattern `{}` in quotes", pattern.text));
			}
			files
		};
		self.all_reads(files.iter().copied())
	}

	/// Whether `word` names a file that may be written.
	fn changes(&self, word: &Word) -> Checked {
		single(word)?;
		self.alone.may_change(&self.at, Path::new(&word.text))
	}

	/// Whether `word` names a file that may be deleted or moved away.
	fn removes(&self, word: &Word) -> Checked {
		single(word)?;
		self.alone.may_remove(&self.at, Path::new(&word.text))
	}

	fn all_change(&self, words: &[&Word]) -> Checked {
		if words.is_empty() {
			return Err("name the files it is to change".into());
		}
		words.iter().try_for_each(|word| self.changes(word))
	}

	/// Whether the files `from` may go to `to`, one of them or a folder.
	fn arrives(&self, from: &[&Word], to: &Word) -> Checked {
		self.changes(to)?;
		let to = Path::new(&to.text);
		if self.at.join(to).is_dir() {
			for file in from {
				let name = Path::new(&file.text)
					.file_name()
					.ok_or("name the file to copy or move")?;
				self.alone.may_change(&self.at, &to.join(name))?;
			}
		}
		Ok(())
	}

	/// What `text`, the first word of a command, runs.
	fn called<'w>(&self, text: &'w str) -> Result<Called<'w>, String> {
		let Some((dir, name)) = text.rsplit_once('/') else {
			return Ok(Called::Name(text));
		};
		if has("/bin /usr/bin", dir) && has(SHELLS, name) {
			return Ok(Called::Name(name));
		}
		let bins = ["node_modules/.bin", "vendor/bin", ".venv/bin", "venv/bin"];
		if bins.iter().any(|bin| Path::new(dir).ends_with(bin)) {
			self.alone.inside(&self.at, Path::new(dir))?;
			return Ok(Called::Name(name));
		}
		self
			.alone
			.inside(&self.at, Path::new(text))
			.map_err(|_| format!("run `{text}` by its name, without a path"))?;
		Ok(match name {
			"gradlew" => Called::Name("gradle"),
			"mvnw" => Called::Name("mvn"),
			_ => Called::Script,
		})
	}

	/// Whether the program and arguments `words` may run. It is `fed` what
	/// another prints; `depth` commands run this one.
	fn program(&self, words: &[Word], fed: bool, depth: u8) -> Checked {
		let [first, rest @ ..] = words else {
			return Err("it names no program".into());
		};
		if (first.glob && first.text != "[") || depth > DEPTH {
			return Err("name the program itself".into());
		}
		let name = match self.called(&first.text)? {
			Called::Name(name) => name,
			Called::Script => {
				harmless(&first.text)?;
				return self.script_args(rest);
			},
		};
		let python = name
			.strip_prefix("python")
			.is_some_and(|version| version.chars().all(|c| c.is_ascii_digit() || c == '.'));
		if fed && (python || has(SHELLS, name) || has("node bun ruby php tsx ts-node", name)) {
			return Err(format!("nothing may be piped into `{name}`: give it a file of the project"));
		}
		let args = |flags, valued| Args::of(name, rest, &[flags], &[valued]);
		match name {
			_ if python => self.python(rest),
			_ if has(SAY, name) => Ok(()),
			_ if has(READ, name) => self.all_reads(rest),
			_ if has(SHELLS, name) => self.shell(name, rest, depth),
			"command" => match rest {
				[v, _] if v.text == "-v" => Ok(()),
				_ => Err("run the program itself, without `command`".into()),
			},
			"set" => {
				let known =
					|word: &Word| has("-e -u -x -o -eu -eo -ex -eux -euo -euxo pipefail", &word.text);
				rest
					.iter()
					.all(known)
					.then_some(())
					.ok_or_else(|| "only `set -euo pipefail` is allowed".into())
			},
			"exit" => match rest {
				[] => Ok(()),
				[code] if is_number(&code.text) => Ok(()),
				_ => Err("`exit` takes a number".into()),
			},
			"sleep" => match rest {
				[time] if time.text.parse::<f32>().is_ok_and(|time| time <= 600.0) => Ok(()),
				_ => Err("sleep for 600 seconds at most".into()),
			},
			"timeout" => match rest {
				[time, command @ ..] if is_number(time.text.trim_end_matches(['s', 'm', 'h'])) => {
					self.program(command, fed, depth + 1)
				},
				_ => Err("`timeout SECONDS COMMAND` is all it may be given".into()),
			},
			"env" => {
				let command = settings(self, rest)?;
				if command.len() == rest.len() {
					return Err("`env` may only set variables for a program".into());
				}
				self.program(command, fed, depth + 1)
			},
			"grep" | "egrep" | "fgrep" => self.searches(&args(GREP, GREP_VALUED)?),
			"rg" => self.searches(&args(RG, RG_VALUED)?),
			"head" => self.stays(&args("-q -v -#", "-n -c --lines --bytes")?),
			"tail" => {
				let args = args("-q -v -#", "-n -c --lines --bytes")
					.map_err(|why| format!("{why}; it must not wait for more"))?;
				self.stays(&args)
			},
			"cut" => {
				let valued = "-d -f -c -b --delimiter --fields --characters --output-delimiter";
				self.all_reads(args("-s --complement", valued)?.plain)
			},
			"sort" => {
				let flags = "-b -d -f -g -h -i -M -n -R -r -V -c -C -s -u -z --numeric-sort --reverse \
				             --unique --human-numeric-sort --version-sort";
				self.all_reads(args(flags, "-k -t --key --field-separator")?.plain)
			},
			"uniq" => {
				let args = args("-c -d -u -i -D --count --repeated --unique", "-f -s -w")?;
				if args.plain.len() > 1 {
					return Err("`uniq` writes the second file it is given: use `>`".into());
				}
				self.stays(&args)
			},
			"diff" => self.stays(&args(
				"-u -r -q -w -b -B -i -y -N -a -c -s --brief --unified --color --side-by-side \
				 --recursive --suppress-common-lines --strip-trailing-cr",
				"-U -C -W -x --exclude --label",
			)?),
			"tree" => self.stays(&args(
				"-a -d -f -i -h -s -C -n --dirsfirst --gitignore --noreport",
				"-L -I -P --filelimit",
			)?),
			"file" => self.stays(&args("-b -i -I --mime-type --brief", "")?),
			"date" => {
				let args = args("-u -I -R --utc --iso-8601", "-d -r --date")?;
				let tells = |word: &&Word| word.text.starts_with('+');
				args
					.plain
					.iter()
					.all(tells)
					.then_some(())
					.ok_or_else(|| "`date` may only tell the time".into())
			},
			"jq" => {
				let args = args(
					"-r -c -s -n -e -S -C -M -a -j --raw-output --compact-output --slurp --null-input \
					 --tab --sort-keys --exit-status",
					"--indent",
				)?;
				let mut filters = args.plain.first().into_iter();
				if filters.any(|word| {
					["import", "include"]
						.iter()
						.any(|load| word.text.contains(load))
				}) {
					return Err("a filter that loads another file is not allowed".into());
				}
				self.searches(&args)
			},
			"find" => self.find(rest),
			"sed" => self.sed(rest),
			"awk" | "gawk" | "mawk" => self.awk(name, rest),
			"rm" => {
				let args = args("-r -R -f -v -d --recursive --force", "")?;
				if args.plain.is_empty() {
					return Err("name what to remove".into());
				}
				args.plain.iter().try_for_each(|word| self.removes(word))
			},
			"rmdir" => {
				let args = args("-v", "")?;
				args.plain.iter().try_for_each(|word| self.removes(word))
			},
			"mkdir" => self.all_change(&args("-p -v --parents", "")?.plain),
			"touch" => self.all_change(&args("-a -m -c", "")?.plain),
			"tee" => self.all_change(&args("-a --append", "")?.plain),
			"chmod" => {
				let args = args("-R -v", "")?;
				let (mode, files) = args.plain.split_first().ok_or("name the files")?;
				if !mode.text.chars().all(|c| "+-=,ugoarwx01234567".contains(c)) {
					return Err(format!("`chmod {}` is not allowed", mode.text));
				}
				self.all_change(files)
			},
			"cp" => {
				let args = args("-r -R -a -p -f -n -v --recursive", "")?;
				let (to, from) = args.plain.split_last().ok_or("name the files")?;
				if from.is_empty() {
					return Err("name the file to copy and where to".into());
				}
				self.all_reads(from.iter().copied())?;
				from.iter().try_for_each(|word| single(word))?;
				self.arrives(from, to)
			},
			"mv" => {
				let args = args("-f -n -v", "")?;
				let (to, from) = args.plain.split_last().ok_or("name the files")?;
				if from.is_empty() {
					return Err("name the file to move and where to".into());
				}
				from.iter().try_for_each(|word| self.removes(word))?;
				self.arrives(from, to)
			},
			"git" => self.git(rest),
			"gh" => gh(rest),
			"tern" => self.tern(rest, depth),
			"colab" => self.colab(rest, fed),
			"npm" | "pnpm" | "yarn" | "bun" => self.scripts(name, rest, fed),
			"npx" | "bunx" => {
				let (_, command) = lead(name, rest, &["--no --no-install --offline"], &[])?;
				self.local_tool(command, fed)
			},
			"node" => self.node(rest),
			"tsx" | "ts-node" => self.script(rest),
			"ruby" => self.script(rest),
			"php" => self.php(rest),
			"composer" => self.composer(rest),
			"bundle" => match rest {
				[exec, command @ ..] if exec.text == "exec" => self.program(command, fed, depth + 1),
				_ => Err("only `bundle exec TOOL` is allowed; libraries stay as they are".into()),
			},
			"uv" => self.uv(rest, fed, depth),
			"poetry" | "pipenv" => match rest {
				[run, command @ ..] if run.text == "run" => self.program(command, fed, depth + 1),
				_ => Err(format!("only `{name} run TOOL` is allowed; libraries stay as they are")),
			},
			"cargo" => self.cargo(rest),
			"go" => self.go(rest),
			"make" => {
				let args =
					args("-k -s -n -B -j --silent --dry-run --keep-going --always-make", "--jobs")?;
				targets(&args.plain)
			},
			"just" => {
				let args =
					args("--list -l --summary --dry-run -n --unsorted --quiet -q --verbose -v", "")?;
				targets(&args.plain)?;
				self.all_reads(args.plain)
			},
			"gradle" => {
				let args = args(
					"--no-daemon -q --quiet --stacktrace --info --offline --continue --parallel \
					 --build-cache --rerun-tasks",
					"-p --tests -x --console --max-workers",
				)?;
				targets(&args.plain)?;
				self.stays(&args)
			},
			"mvn" => {
				let flags = "-q -B -o -e -ntp --no-transfer-progress -DskipTests";
				let args = Args::whole(name, rest, flags, "-pl -Dtest")?;
				let known = |word: &&Word| {
					has(
						"clean validate compile test-compile test package verify checkstyle:check \
						 spotless:check",
						&word.text,
					)
				};
				if args.plain.iter().all(known) {
					self.stays(&args)
				} else {
					Err("only Maven's own steps up to `verify` are allowed".into())
				}
			},
			"turbo" | "nx" => {
				let args = args(
					"--force --continue --only --affected --skip-nx-cache",
					"--filter -F --concurrency --output-logs --log-order -t --target --targets -p \
					 --projects --parallel",
				)?;
				targets(&args.plain)?;
				args
					.values
					.iter()
					.try_for_each(|(_, value)| harmless(value))?;
				self.stays(&args)
			},
			"rake" => targets(&args("-s -q -n", "")?.plain),
			"rails" => match rest {
				[test, ..] if test.text == "test" => {
					self.stays(&Args::of(name, &rest[1..], &["-v -f -b"], &["-n -s --name --seed"])?)
				},
				[routes] if routes.text == "routes" => Ok(()),
				_ => Err("only `rails test` and `rails routes` are allowed".into()),
			},
			_ => self.tool(name, rest),
		}
	}

	/// `sh`, `bash` or `zsh` with a script, or with a line that is one of its
	/// own.
	fn shell(&self, name: &str, words: &[Word], depth: u8) -> Checked {
		match words {
			[c, line] if has("-c -lc", &c.text) && !line.glob => {
				if depth > DEPTH {
					return Err("too many shells in one another".into());
				}
				self.line(&line.text, depth + 1)
			},
			[flags, script @ ..] if has("-e -u -x -n -eu -ex -eux", &flags.text) => {
				self.script(script)
			},
			[] => Err(format!("`{name}` needs a script of the project")),
			_ => self.script(words),
		}
	}

	/// An interpreter's script of the project, with its arguments.
	fn script(&self, words: &[Word]) -> Checked {
		let [file, args @ ..] = words else {
			return Err("name a script of the project".into());
		};
		if file.text.starts_with('-') {
			return Err(format!(
				"code on the command line and the option `{}` are not allowed: put the code in a file \
				 of the project",
				file.text
			));
		}
		single(file)?;
		self.names(&file.text)?;
		harmless(&file.text)?;
		self.script_args(args)
	}

	/// Whether a script of the project may be given `words`.
	fn script_args(&self, words: &[Word]) -> Checked {
		for word in words {
			self.reads(word)?;
			let text = word.text.as_str();
			let bare = !text.contains(['/', '.', ' ']);
			if bare && text.trim_start_matches('-').split(':').any(sends) {
				return Err(format!("`{text}` may send, reset or change what nobody approved"));
			}
			if has("-e --eval --exec --print shell dbshell console tinker repl", text) {
				return Err(format!("`{text}` may run code that is in no file of the project"));
			}
			if has("--watch --watchAll --ui", text) {
				return Err(format!("`{text}` goes on until somebody stops it"));
			}
		}
		Ok(())
	}

	fn tool(&self, name: &str, words: &[Word]) -> Checked {
		let sub = words.first().map_or("", |word| word.text.as_str());
		let named = |tool: &&Tool| match tool.name.split_once(' ') {
			Some((program, needs)) => program == name && needs == sub,
			None => tool.name == name,
		};
		let Some(tool) = TOOLS.iter().find(named) else {
			let subs = TOOLS.iter().filter_map(|tool| tool.name.split_once(' '));
			let subs: Vec<&str> = subs
				.filter(|(program, _)| *program == name)
				.map(|(_, sub)| sub)
				.collect();
			return Err(if subs.is_empty() {
				format!(
					"`{name}` is not among the programs that may run unattended; use the project's own \
					 scripts, your file tools, or leave it to the user"
				)
			} else {
				format!("only `{name} {}` is allowed", subs.join(&format!("`, `{name} ")))
			});
		};
		// `npm exec` takes a `--` for itself: what follows one may be options.
		let words: Vec<Word> = words[usize::from(tool.name.contains(' '))..]
			.iter()
			.filter(|word| word.text != "--")
			.cloned()
			.collect();
		let flags = [tool.flags, tool.fix, tool.dry];
		let args = Args::of(name, &words, &flags, &[tool.valued, tool.out])?;
		for (_, file) in args.values.iter().filter(|(name, _)| has(tool.out, name)) {
			self.alone.may_change(&self.at, Path::new(file))?;
		}
		if args.any(tool.fix) || (!tool.dry.is_empty() && !args.any(tool.dry)) {
			self.all_change(&args.plain)?;
		}
		self.stays(&args)
	}

	/// A tool installed among the project's libraries; any other would be
	/// fetched.
	fn local_tool(&self, words: &[Word], fed: bool) -> Checked {
		let name = words.first().ok_or("name a tool")?.text.as_str();
		let mut dirs = self
			.at
			.ancestors()
			.take_while(|dir| dir.starts_with(&self.alone.dir));
		let here = !name.contains(['/', '@'])
			&& dirs.any(|dir| dir.join("node_modules/.bin").join(name).exists());
		if !here {
			return Err(format!(
				"`{name}` is not installed in the project, and nothing may be fetched while nobody is \
				 there"
			));
		}
		// The package manager takes the first `--` for itself.
		let mut words = words.to_vec();
		if let Some(at) = words.iter().position(|word| word.text == "--") {
			words.remove(at);
		}
		self.program(&words, fed, DEPTH)
	}

	/// `npm`, `pnpm`, `yarn` or `bun`: the project's scripts and installed
	/// tools.
	fn scripts(&self, manager: &str, words: &[Word], fed: bool) -> Checked {
		if matches!(words, [word] if has("--version -v", &word.text)) {
			return Ok(());
		}
		let (args, rest) = lead(manager, words, &[SCRIPT], &[SCRIPT_VALUED, SCRIPT_IN])?;
		self.stays(&args)?;
		let elsewhere = args.value(SCRIPT_IN);
		let mut shell = self.clone();
		if let Some(dir) = elsewhere {
			let dir = self.alone.within(&self.at, Path::new(dir))?;
			shell.at = self.alone.dir.join(dir);
		}
		let [command, rest @ ..] = rest else {
			return Err(format!("name a script: `{manager} run NAME`"));
		};
		let name = command.text.as_str();
		let bun = manager == "bun";
		match name {
			"test" => shell.run_script(manager, command, rest),
			"t" | "tst" if manager == "npm" => shell.run_script(manager, command, rest),
			"run" | "run-script" => match lead(manager, rest, &[SCRIPT], &[SCRIPT_VALUED])?.1 {
				[] => Ok(()),
				[name, rest @ ..] => shell.run_script(manager, name, rest),
			},
			"exec" | "x" if elsewhere.is_none() && !(bun && name == "exec") => {
				let flags = ["--no --no-install --offline --silent -s -c"];
				let (args, command) = lead(manager, rest, &flags, &[])?;
				if args.any("-c") {
					return Err("name the tool instead of `-c`".into());
				}
				shell.local_tool(command, fed)
			},
			"workspace" if manager == "yarn" => match rest {
				[name, rest @ ..] if !rest.is_empty() => {
					single(name)?;
					self.names(&name.text)?;
					self.scripts(manager, rest, fed)
				},
				_ => Err("`yarn workspace NAME SCRIPT` is all it may be given".into()),
			},
			"ls" | "list" | "why" if !bun => shell.all_reads(rest),
			_ if bun && is_code(name) => shell.run_script(manager, command, rest),
			_ if manager != "npm" && (name.contains(':') || (has(SCRIPTS, name) && !bun)) => {
				shell.run_script(manager, command, rest)
			},
			_ => Err(format!(
				"of `{manager}` only `run SCRIPT`, `test` and `exec TOOL` are allowed: the project's \
				 libraries stay as they are"
			)),
		}
	}

	/// Script `name` of the project's `manager` with the arguments `words`.
	fn run_script(&self, manager: &str, name: &Word, words: &[Word]) -> Checked {
		single(name)?;
		if manager == "bun" && is_code(&name.text) {
			self.names(&name.text)?;
		}
		harmless(&name.text)?;
		// npm takes what stands before `--` for itself.
		let own = words
			.iter()
			.position(|word| word.text == "--")
			.unwrap_or(words.len());
		let (own, given) = words.split_at(own);
		if manager == "npm" {
			self.stays(&Args::of(manager, own, &[SCRIPT], &[SCRIPT_VALUED])?)?;
		}
		self.script_args(own)?;
		self.script_args(given.get(1..).unwrap_or_default())
	}

	fn node(&self, words: &[Word]) -> Checked {
		if matches!(words, [word] if has("--version -v", &word.text)) {
			return Ok(());
		}
		let flags = "--test --check -c --no-warnings --enable-source-maps \
		             --experimental-strip-types --experimental-vm-modules \
		             --experimental-test-coverage --test-only --trace-warnings --trace-uncaught \
		             --expose-gc";
		let valued = "--max-old-space-size --test-name-pattern --test-concurrency --test-timeout \
		              --test-reporter --import";
		let (args, rest) = lead("node", words, &[flags], &[valued])?;
		for (name, value) in &args.values {
			let known = match *name {
				"--import" => has("tsx ts-node/esm", value),
				"--test-reporter" => has("spec tap dot junit lcov", value),
				_ => true,
			};
			if !known {
				return Err(format!("`node {name}={value}` is not allowed"));
			}
		}
		if args.any("--test") {
			self.script_args(rest)
		} else {
			self.script(rest)
		}
	}

	fn python(&self, words: &[Word]) -> Checked {
		let plain = words.iter().take_while(|word| has("-u -B -O", &word.text));
		match &words[plain.count()..] {
			[word] if has("--version -V", &word.text) => Ok(()),
			[m, module, rest @ ..] if m.text == "-m" => self.module(&module.text, rest),
			words => self.script(words),
		}
	}

	/// Python's module `name`, run as a program.
	fn module(&self, name: &str, words: &[Word]) -> Checked {
		if has("compileall py_compile", name) {
			return self.stays(&Args::of(name, words, &["-q -f"], &["-j -x"])?);
		}
		if has("pytest unittest mypy black isort flake8 pylint pyright ruff coverage", name) {
			return self.tool(name, words);
		}
		Err(format!("Python's module `{name}` is not among what may run unattended"))
	}

	fn uv(&self, words: &[Word], fed: bool, depth: u8) -> Checked {
		let [run, rest @ ..] = words else {
			return Err("only `uv run` is allowed".into());
		};
		if run.text != "run" {
			return Err("only `uv run TOOL` is allowed; libraries stay as they are".into());
		}
		let flags = "--frozen --locked --no-sync --offline -q --quiet --all-extras --all-groups \
		             --dev --all-packages";
		let valued = "--package --extra --group --project -p --python";
		let (args, rest) = lead("uv run", rest, &[flags], &[valued])?;
		self.stays(&args)?;
		match rest {
			[m, module, rest @ ..] if m.text == "-m" => self.module(&module.text, rest),
			[file, ..] if is_code(&file.text) => self.script(rest),
			_ => self.program(rest, fed, depth + 1),
		}
	}

	fn php(&self, words: &[Word]) -> Checked {
		const TELLS: &str =
			"about list route:list config:show event:list schedule:list migrate:status env";
		match words {
			[l, files @ ..] if l.text == "-l" => self.all_reads(files),
			[word] if has("--version -v", &word.text) => Ok(()),
			[artisan, command, rest @ ..] if artisan.text == "artisan" => {
				match command.text.as_str() {
					"test" => self.tool("phpunit", rest),
					tells if has(TELLS, tells) => self.script_args(rest),
					_ => Err(format!("`artisan {}` is not among what may run unattended", command.text)),
				}
			},
			_ => self.script(words),
		}
	}

	fn composer(&self, words: &[Word]) -> Checked {
		let flags = ["--no-interaction -n -q --quiet --ansi --no-ansi"];
		match lead("composer", words, &flags, &[])?.1 {
			[run, name, rest @ ..] if has("run run-script", &run.text) => {
				self.run_script("composer", name, rest)
			},
			[validate, rest @ ..] if has("validate show", &validate.text) => self.all_reads(rest),
			[name, rest @ ..] if has(SCRIPTS, &name.text) || name.text.contains(':') => {
				self.run_script("composer", name, rest)
			},
			_ => Err("only `composer run SCRIPT` is allowed; libraries stay as they are".into()),
		}
	}

	fn cargo(&self, words: &[Word]) -> Checked {
		let [sub, rest @ ..] = words else {
			return Err("name a subcommand of cargo".into());
		};
		let (sub, rest) = match (sub.text.as_str(), rest) {
			("nextest", [run, rest @ ..]) if has("run list", &run.text) => ("nextest", rest),
			("--version" | "-V", []) => return Ok(()),
			(sub, rest) if has(CARGO, sub) => (sub, rest),
			(sub, _) => {
				return Err(format!(
					"`cargo {sub}` is not among what may run unattended: cargo may build, check, test, \
					 lint, format, document and run the project"
				));
			},
		};
		let own = rest
			.iter()
			.position(|word| word.text == "--")
			.unwrap_or(rest.len());
		let (own, given) = rest.split_at(own);
		let given = given.get(1..).unwrap_or_default();
		let args = Args::of("cargo", own, &[CARGO_FLAGS], &[CARGO_VALUED])?;
		self.stays(&args)?;
		match sub {
			"run" | "r" => {
				for (_, name) in args
					.values
					.iter()
					.filter(|(name, _)| has("--bin --example", name))
				{
					harmless(name)?;
				}
				args
					.plain
					.iter()
					.try_for_each(|word| self.script_args(std::slice::from_ref(*word)))?;
				self.script_args(given)
			},
			"fmt" => {
				let given = Args::of("rustfmt", given, &["--check -l -q -v"], &["--edition --config"])?;
				if args.any("--check") || given.any("--check") || self.whole_folder() {
					return Ok(());
				}
				Err("`cargo fmt` changes files nobody approved: use `rustfmt FILE…`".into())
			},
			"clippy" => {
				let lint = |word: &Word| {
					let name = word
						.text
						.strip_prefix(['-'])
						.map_or(word.text.as_str(), |level| {
							level.strip_prefix(['D', 'W', 'A', 'F']).unwrap_or("-")
						});
					name
						.chars()
						.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
				};
				if given.iter().all(lint) {
					Ok(())
				} else {
					Err("after `--` clippy may only be given lints, as in `-D warnings`".into())
				}
			},
			_ => Args::of("a test", given, &[TEST_FLAGS], &[TEST_VALUED]).map(drop),
		}
	}

	/// Whether the user approved changes in all of the folder.
	fn whole_folder(&self) -> bool {
		self.alone.files.is_empty()
			|| self
				.alone
				.approved()
				.any(|file| file.as_os_str().is_empty())
	}

	fn go(&self, words: &[Word]) -> Checked {
		let [sub, rest @ ..] = words else {
			return Err("name a subcommand of go".into());
		};
		let sub = sub.text.as_str();
		if !has("build test vet list version env doc run fmt", sub) {
			return Err(format!("`go {sub}` is not among what may run unattended"));
		}
		let args = Args::whole(
			"go",
			rest,
			"-v -race -short -cover -json -failfast -benchmem -trimpath -n -x -m",
			"-run -count -timeout -coverprofile -covermode -coverpkg -bench -benchtime -tags -p \
			 -parallel -skip -cpu -shuffle -o -f",
		)?;
		self.stays(&args)?;
		if let Some(word) = args.plain.iter().find(|word| word.text.contains('@')) {
			return Err(format!("`{}` would be fetched", word.text));
		}
		for (name, file) in &args.values {
			if has("-o -coverprofile", name) && *file != "/dev/null" {
				self.alone.may_change(&self.at, Path::new(file))?;
			}
		}
		match sub {
			"run" => {
				let local = |word: &&Word| word.text.starts_with("./") || is_code(&word.text);
				if !args.plain.first().is_some_and(local) {
					return Err("`go run` may only run the project: `go run ./FOLDER`".into());
				}
				args
					.plain
					.iter()
					.try_for_each(|word| self.script_args(std::slice::from_ref(*word)))
			},
			"fmt" if !self.whole_folder() => {
				Err("`go fmt` changes files nobody approved: use `gofmt -w FILE…`".into())
			},
			_ => Ok(()),
		}
	}

	fn find(&self, words: &[Word]) -> Checked {
		let test = |word: &Word| word.text.starts_with(['-', '(', '!']);
		let tests = words.iter().position(test).unwrap_or(words.len());
		let (from, tests) = words.split_at(tests);
		self.all_reads(from)?;
		let args = Args::whole(
			"find",
			tests,
			"-print -print0 -prune -empty -not -a -and -o -or -ls -depth -xdev -mount -true -false",
			"-name -iname -path -ipath -wholename -regex -iregex -type -maxdepth -mindepth -size \
			 -mtime -mmin -ctime -atime -newer -perm",
		)?;
		if let Some(word) = args.plain.iter().find(|word| !has("( ) , !", &word.text)) {
			return Err(format!("`find` can't be given `{}` there", word.text));
		}
		args.value("-newer").map_or(Ok(()), |file| self.names(file))
	}

	/// `sed` that prints lines, or replaces text; in place in approved files.
	fn sed(&self, words: &[Word]) -> Checked {
		let (mut edits, mut files, mut kept) = (Vec::new(), Vec::new(), None);
		let mut words = words.iter();
		while let Some(word) = words.next() {
			match word.text.as_str() {
				"-n" | "-E" | "-r" | "-s" | "-nE" | "-En" | "-nr" => {},
				"-e" | "-ne" | "-Ee" | "-re" => edits.push(words.next().ok_or("`-e` needs a value")?),
				// What follows is a script for one `sed` and a name for another.
				"-i" if words.next().is_some_and(|word| word.text.is_empty()) => kept = Some(""),
				text => match text.strip_prefix("-i") {
					Some(end)
						if end.starts_with('.')
							&& end[1..].bytes().all(|c| c.is_ascii_alphanumeric()) =>
					{
						kept = Some(end);
					},
					None if !text.starts_with('-') => files.push(word),
					_ => {
						return Err(format!(
							"`sed {text}` is not allowed here: change files with your edit tool, or with \
							 `sed -i.bak 's/a/b/' FILE`"
						));
					},
				},
			}
		}
		if edits.is_empty() {
			if files.is_empty() {
				return Err("`sed` needs a script".into());
			}
			edits.push(files.remove(0));
		}
		if let Some(edit) = edits
			.iter()
			.find(|edit| edit.glob || !plain_sed(&edit.text))
		{
			return Err(format!(
				"`sed` may only print or delete lines and replace text, not `{}`",
				edit.text
			));
		}
		let Some(end) = kept else {
			return self.all_reads(files);
		};
		self.all_change(&files)?;
		files.iter().try_for_each(|file| {
			let copy = format!("{}{end}", file.text);
			self.alone.may_change(&self.at, Path::new(&copy))
		})
	}

	/// `awk` whose program neither runs another nor picks files of its own.
	fn awk(&self, name: &str, words: &[Word]) -> Checked {
		let args = Args::of(name, words, &[], &["-F -v"])?;
		let (program, files) = args.plain.split_first().ok_or("`awk` needs a program")?;
		let text = program.text.replace("||", "");
		let reaches = ["system", "getline", "ARG", "@", "|", ">"];
		if let Some(what) = reaches.iter().find(|what| text.contains(**what)) {
			return Err(format!("an `awk` program with `{what}` is not allowed"));
		}
		if program.glob {
			return Err("put the program in quotes".into());
		}
		self.all_reads(files.iter().copied())
	}

	fn git(&self, words: &[Word]) -> Checked {
		let [sub, rest @ ..] = words else {
			return Err("name a subcommand of git".into());
		};
		let sub = sub.text.as_str();
		let args = |flags, valued| Args::of("git", rest, &[flags], &[valued]);
		match sub {
			"--version" if rest.is_empty() => Ok(()),
			_ if sub.starts_with('-') => {
				Err(format!("put git's subcommand first, without `{sub}` before it"))
			},
			_ if has(GIT_TELLS, sub) => self.all_reads(args(GIT_TOLD, GIT_TOLD_VALUED)?.plain),
			"grep" => self.searches(&args(GREP, GREP_VALUED)?),
			"branch" => {
				let flags = "-a -r -l -v -vv -q --all --remotes --list --show-current --merged \
				             --no-merged --no-color --verbose";
				args(flags, "--contains --points-at --format --sort")
					.map(drop)
					.map_err(|why| {
						format!("{why}: branches are listed and made, never moved or deleted")
					})
			},
			"tag" => {
				let args = args("-l --list -n", "--contains --points-at --format --sort")?;
				if args.plain.is_empty() || args.any("-l --list") {
					return Ok(());
				}
				Err("tags are only listed while nobody is there".into())
			},
			"remote" => match rest {
				[] => Ok(()),
				[v] if v.text == "-v" => Ok(()),
				[get, name] if get.text == "get-url" && !name.text.starts_with('-') => Ok(()),
				_ => Err("`git remote -v` is all of it that is allowed".into()),
			},
			"worktree" => match rest {
				[list, ..] if list.text == "list" => Ok(()),
				_ => Err("worktrees are only listed: work in this folder".into()),
			},
			"reflog" => match rest {
				[] => Ok(()),
				[show, ..] if show.text == "show" => args(GIT_TOLD, GIT_TOLD_VALUED).map(drop),
				_ => Err("`git reflog show` is all of it that is allowed".into()),
			},
			"config" => {
				let tells = |word: &Word| has("get list --get --get-all --list -l", &word.text);
				let [first, names @ ..] = rest else {
					return Err("`git config --get NAME` is all of it that is allowed".into());
				};
				if tells(first) && names.iter().all(|name| !name.text.starts_with('-')) {
					return Ok(());
				}
				Err("git's settings stay as they are; `git config --get NAME` reads one".into())
			},
			"add" => {
				let args = args("-v -n -N --verbose --dry-run --intent-to-add", "")
					.map_err(|why| format!("{why}: name the files to add"))?;
				self.all_change(&args.plain)
			},
			"restore" => {
				let args = args("--staged -q", "")?;
				if !args.any("--staged") {
					return Err("`git restore` would throw away work nobody committed".into());
				}
				self.all_change(&args.plain)
			},
			"rm" => {
				let args = args("-r -q -n --cached --quiet --dry-run", "")?;
				if args.plain.is_empty() {
					return Err("name what to remove".into());
				}
				args.plain.iter().try_for_each(|word| self.removes(word))
			},
			"mv" => {
				let args = args("-v -n -k", "")?;
				let (to, from) = args.plain.split_last().ok_or("name the files")?;
				if from.is_empty() {
					return Err("name the file to move and where to".into());
				}
				from.iter().try_for_each(|word| self.removes(word))?;
				self.arrives(from, to)
			},
			"commit" => {
				let flags = "-q -v -s --quiet --verbose --signoff --allow-empty --no-gpg-sign";
				let args = args(flags, "-m -F --message --file --trailer").map_err(|why| {
					format!("{why}: make a new commit of files you added, `git commit -m '…'`")
				})?;
				if let Some(file) = args.value("-F --file") {
					self.names(file)?;
				} else if !args.any("-m --message") {
					return Err("give the commit its message with `-m '…'`".into());
				}
				args.plain.iter().try_for_each(|word| self.changes(word))
			},
			"switch" => {
				let args = args("-q --quiet --no-guess", "-c --create")
					.map_err(|why| format!("{why}: `git switch NAME` and `git switch -c NAME` are"))?;
				if args.plain.len() + args.values.len() == 0 || args.plain.len() > 1 {
					return Err("name one branch".into());
				}
				Ok(())
			},
			"checkout" => {
				let args =
					args("-q --quiet", "-b").map_err(|why| format!("{why}: use `git switch`"))?;
				if !args.any("-b") || args.plain.len() > 1 {
					return Err("`git checkout` may throw work away: use `git switch`".into());
				}
				Ok(())
			},
			"merge" => {
				let flags =
					"--no-ff --ff-only --no-edit -q --quiet --stat --no-stat -v --abort --no-gpg-sign";
				let args = args(flags, "-m --message")?;
				if args.any("--abort") && args.plain.is_empty() {
					return Ok(());
				}
				if !args.any("--no-ff --ff-only") || args.plain.len() != 1 {
					return Err("merge one branch at a time: `git merge --no-ff NAME`".into());
				}
				Ok(())
			},
			"push" | "fetch" | "pull" | "clone" => {
				Err(format!("`git {sub}` reaches other computers: the user does that"))
			},
			_ => Err(format!(
				"`git {sub}` is not allowed while nobody is there: use status, diff, log, show, add, \
				 commit, switch and merge"
			)),
		}
	}

	/// Tern's own command: the team's part of it, and what a check runs.
	fn tern(&self, words: &[Word], depth: u8) -> Checked {
		const ACTS: &str =
			"add ready drop done pass reject block note advise go skip send agents show";
		let [team, rest @ ..] = words else {
			return Err("only `tern team` is allowed".into());
		};
		if team.text != "team" {
			return Err("of `tern` only `tern team` is allowed".into());
		}
		match rest {
			[] => Ok(()),
			[check, id, dashes, command @ ..] if check.text == "check" => {
				if !is_number(&id.text) || dashes.text != "--" {
					return Err("write `tern team check NUMBER -- COMMAND`".into());
				}
				if command
					.first()
					.is_some_and(|first| first.text.ends_with("tern"))
				{
					return Err("a check runs one of the project's programs".into());
				}
				self.program(command, false, depth + 1)
			},
			[act, rest @ ..] if has(ACTS, &act.text) || act.text.starts_with("--") => {
				let mut options = std::iter::once(act).chain(rest).filter(|word| {
					word.text.starts_with("--") && !word.text.contains(char::is_whitespace)
				});
				let known = |word: &Word| {
					let name = word.text.split('=').next().unwrap_or_default();
					has("--to --files --json --help", name)
				};
				options
					.all(known)
					.then_some(())
					.ok_or_else(|| "`tern team` was given an option it does not take".into())
			},
			_ => Err("`tern team` can't do that while nobody is there".into()),
		}
	}

	/// Google Colab's machines of the team.
	fn colab(&self, words: &[Word], fed: bool) -> Checked {
		const NAME: &str = "-s --session";
		if fed {
			return Err("nothing may be piped to a machine: use `colab upload`".into());
		}
		let [sub, rest @ ..] = words else {
			return Err("name a subcommand of colab".into());
		};
		if has("sessions --help", &sub.text) && rest.is_empty()
			|| matches!(rest, [help] if help.text == "--help")
		{
			return Ok(());
		}
		let after = rest.iter().position(|word| word.text == "--");
		let (own, given) = rest.split_at(after.unwrap_or(rest.len()));
		let (flags, valued) = match sub.text.as_str() {
			"new" => ("--high-mem", "--gpu --tpu"),
			"exec" => ("", "-f --file --timeout --output-image"),
			"upload" | "download" | "ssh" | "stop" => ("", ""),
			sub => return Err(format!("`colab {sub}` is not allowed while nobody is there")),
		};
		let args = Args::of("colab", own, &[flags], &[valued, NAME])?;
		let machines: Vec<&str> = args
			.values
			.iter()
			.filter(|(name, _)| has(NAME, name))
			.map(|(_, machine)| *machine)
			.collect();
		if !matches!(machines[..], [machine] if is_team_machine(machine)) {
			return Err(
				"name the machine with one `-s`, by a name that begins as the team's do: `t…-NUMBER-`"
					.into(),
			);
		}
		if sub.text != "ssh" && !given.is_empty() {
			return Err("nothing goes after `--` there".into());
		}
		match (sub.text.as_str(), &args.plain[..]) {
			("new" | "stop", []) => Ok(()),
			("ssh", []) if given.len() > 1 => Ok(()),
			("ssh", _) => Err("write `colab ssh -s NAME -- 'COMMAND' </dev/null`".into()),
			("upload", [file, _]) => self.leaves(&file.text),
			("download", [_, file]) => self.changes(file),
			("exec", []) => {
				if let Some(file) = args.value("--output-image") {
					self.alone.may_change(&self.at, Path::new(file))?;
				}
				self.leaves(
					args
						.value("-f --file")
						.ok_or("name the file to run with `-f`")?,
				)
			},
			_ => Err(format!("`colab {}` was given too much or too little", sub.text)),
		}
	}

	/// Whether `file` may be sent to one of the team's machines.
	fn leaves(&self, file: &str) -> Checked {
		let found = self.alone.within(&self.at, Path::new(file))?;
		if found.as_os_str().is_empty() || self.at.join(file).is_dir() {
			return Err("send one file at a time".into());
		}
		if is_secret(&found) || is_secret(Path::new(file)) {
			return Err(format!("`{file}` may hold a password or a key: it stays here"));
		}
		Ok(())
	}
}

/// The options of `program` before its first other word (or a `-m` it does not
/// know), and what comes from there on.
fn lead<'w>(
	program: &str,
	words: &'w [Word],
	flags: Lists<'_>,
	valued: Lists<'_>,
) -> Result<(Args<'w>, &'w [Word]), String> {
	let takes = |name: &str| valued.iter().any(|list| has(list, name));
	let (mut at, mut skip) = (0, 0);
	while let Some(word) = words.get(at) {
		let text = word.text.as_str();
		if text == "--" {
			skip = 1;
			break;
		}
		if !text.starts_with('-') || (text == "-m" && !takes(text)) {
			break;
		}
		at += if takes(text) { 2 } else { 1 };
	}
	let at = at.min(words.len());
	let args = Args::of(program, &words[..at], flags, valued)?;
	Ok((args, &words[at + skip..]))
}

/// What `gh` may tell.
fn gh(words: &[Word]) -> Checked {
	let [what, act, rest @ ..] = words else {
		return Err("of `gh` only what lists and shows is allowed".into());
	};
	if !has(GH, &format!("{}-{}", what.text, act.text)) {
		return Err(format!(
			"`gh {} {}` is not allowed: of `gh` only what lists and shows is",
			what.text, act.text
		));
	}
	let flags =
		"--log --log-failed --comments -c --name-only --patch --exit-status -v --verbose --draft";
	let valued = "--json -q --jq -t --template -L --limit -s --state -R --repo -l --label -a \
	              --assignee -A --author -b --branch -H --head -B --base -S --search -j --job";
	Args::of("gh", rest, &[flags], &[valued]).map(drop)
}

/// The words after the `NAME=value` in front of a program, which `shell` may
/// set.
fn settings<'w>(shell: &Shell<'_>, words: &'w [Word]) -> Result<&'w [Word], String> {
	const FREE: &str = "CI NODE_ENV FORCE_COLOR NO_COLOR CLICOLOR RUST_BACKTRACE RUST_LOG TZ LANG \
	                    LC_ALL DEBUG COLUMNS CARGO_TERM_COLOR CARGO_INCREMENTAL CARGO_BUILD_JOBS \
	                    PYTHONUNBUFFERED PYTHONDONTWRITEBYTECODE GIT_TERMINAL_PROMPT";
	const NODE: &str =
		"--experimental-vm-modules --experimental-strip-types --no-warnings --enable-source-maps";
	let is_name = |name: &str| {
		!name.starts_with(|c: char| c.is_ascii_digit())
			&& !name.is_empty()
			&& name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
	};
	let mut rest = words;
	while let [word, after @ ..] = rest
		&& let Some((name, value)) = word.text.split_once('=')
		&& is_name(name)
	{
		let allowed = match name {
			_ if has(FREE, name) => true,
			"PAGER" | "GIT_PAGER" | "GIT_EDITOR" => has("cat true", value),
			"APP_ENV" | "RAILS_ENV" | "RACK_ENV" => has("test testing", value),
			"PYTHONPATH" => shell.names(value).is_ok(),
			"NODE_OPTIONS" => value.split_ascii_whitespace().all(|option| {
				let size = option.strip_prefix("--max-old-space-size=");
				has(NODE, option) || size.is_some_and(is_number)
			}),
			_ => false,
		};
		if !allowed {
			return Err(format!("`{}` may not be set in front of a program", word.text));
		}
		rest = after;
	}
	Ok(rest)
}

/// Whether `word` stands for one file.
fn single(word: &Word) -> Checked {
	if word.glob {
		return Err(format!("name each file instead of `{}`", word.text));
	}
	Ok(())
}

/// Whether the targets `words` of a build only build, check and test.
fn targets(words: &[&Word]) -> Checked {
	words.iter().try_for_each(|word| {
		single(word)?;
		if word.text.contains('=') {
			return Err(format!("`{}` would change how the project is built", word.text));
		}
		harmless(&word.text)
	})
}

/// Whether script or target `name` sounds like one that ends by itself and
/// keeps what it makes here.
fn harmless(name: &str) -> Checked {
	let name = name.rsplit('/').next().unwrap_or(name);
	let mut parts = name.split(|c: char| !c.is_alphanumeric());
	if parts.clone().any(sends) {
		return Err(format!("`{name}` may send, reset or change what nobody approved"));
	}
	let first = parts.next().unwrap_or_default();
	if has(ENDLESS, first) || parts.any(|part| part == "watch") {
		return Err(format!("`{name}` goes on until somebody stops it"));
	}
	Ok(())
}

fn sends(word: &str) -> bool {
	let word = word.to_ascii_lowercase();
	word.contains("deploy") || word.contains("publish") || has(SENDS, &word)
}

/// Whether `name` is a file of code.
fn is_code(name: &str) -> bool {
	let end = Path::new(name).extension().and_then(|end| end.to_str());
	end.is_some_and(|end| has("js mjs cjs ts mts cts tsx jsx py go", end))
}

/// Whether `name` begins as the names of an unattended team's machines do.
/// Which team's it is, the chat does not know.
fn is_team_machine(name: &str) -> bool {
	let known = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_');
	name.strip_prefix('t').is_some_and(|name| {
		let (team, rest) = name.split_at_checked(5).unwrap_or_default();
		team.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
			&& rest.len() > 1
			&& rest.starts_with('-')
			&& rest.bytes().all(known)
	})
}

/// Whether the file at `path` is one that keeps passwords or keys.
fn is_secret(path: &Path) -> bool {
	path.components().any(|part| {
		let name = part.as_os_str().to_string_lossy().to_ascii_lowercase();
		let env = name.starts_with(".env") && !name.ends_with(".example");
		let end = Path::new(&name).extension().and_then(|end| end.to_str());
		env || end.is_some_and(|end| has("pem key p12 pfx jks keystore kdbx", end))
			|| has(".npmrc .netrc .pypirc .git .ssh .aws", &name)
			|| ["id_rsa", "id_ed25519", "id_ecdsa", "credential", "secret"]
				.iter()
				.any(|word| name.contains(word))
	})
}

/// Whether `sed` script `text` only prints, deletes and counts lines, and
/// replaces text in them.
fn plain_sed(text: &str) -> bool {
	/// Takes what stands before the next `end`; `None` when that can't be told.
	fn until(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, end: char) -> Option<()> {
		let mut class = false;
		loop {
			match chars.next()? {
				'\n' => return None,
				'\\' => {
					chars.next().filter(|&c| c != '\n')?;
				},
				c if c == end => return (!class).then_some(()),
				'[' => class = true,
				']' => class = false,
				_ => {},
			}
		}
	}
	fn one(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<()> {
		loop {
			while chars
				.next_if(|c| matches!(c, ' ' | ',' | '!' | '$' | '0'..='9'))
				.is_some()
			{}
			if chars.next_if_eq(&'/').is_none() {
				break;
			}
			until(chars, '/')?;
		}
		match chars.next()? {
			'p' | 'd' | 'q' | '=' => {},
			's' => {
				let end = chars
					.next()
					.filter(|c| c.is_ascii_punctuation() && *c != '\\')?;
				until(chars, end)?;
				until(chars, end)?;
				while chars
					.next_if(|c| matches!(c, 'g' | 'p' | 'i' | 'I' | '0'..='9'))
					.is_some()
				{}
			},
			_ => return None,
		}
		while chars.next_if_eq(&' ').is_some() {}
		match chars.next() {
			None | Some(';') => Some(()),
			Some(_) => None,
		}
	}
	let mut chars = text.trim().chars().peekable();
	while chars.peek().is_some() {
		if one(&mut chars).is_none() {
			return false;
		}
	}
	!text.trim().is_empty()
}
