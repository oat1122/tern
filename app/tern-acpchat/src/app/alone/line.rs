//! A shell line, taken apart as far as its words alone say what it does.
//!
//! What a shell works out only while it runs (`$x`, `$(…)`, a here-document, a
//! group) is not guessed at: such a line is refused as a whole.

/// One program of a line.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Run {
	/// What stands between it and the one before.
	pub after:  Join,
	/// Its name and arguments, after the `NAME=value` it is given.
	pub words:  Vec<Word>,
	/// The files its output goes to.
	pub writes: Vec<Word>,
	/// The files it reads as its input.
	pub reads:  Vec<Word>,
}

/// One word, without its quotes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Word {
	pub text: String,
	/// It has a wildcard outside quotes: the shell puts file names in its place.
	pub glob: bool,
}

/// How a program follows the one before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Join {
	/// It is the first, or follows whatever the one before did (`;`).
	#[default]
	Then,
	/// Once the one before succeeded (`&&`).
	And,
	/// Once it failed (`||`).
	Or,
	/// It reads what the one before prints (`|`).
	Pipe,
}

/// Where the next word belongs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
	Word,
	Write,
	Read,
}

const WORKED_OUT: &str = "Tern can't tell what `$`, a backtick, `(` or `{` stands for: write the \
                          value out, and put text in single quotes";
const OPEN: &str = "a quote is not closed";
const HERE: &str = "here-documents are not allowed: write a file with your edit tool, and give \
                    `git commit` one `-m '…'` for each paragraph";
const BEHIND: &str = "nothing may go on in the background (`&`): nobody is there to stop it";
const REDIRECT: &str = "only `> FILE`, `>> FILE`, `2>&1`, `2> /dev/null` and `< FILE` are allowed";
const NOTHING: &str = "a program is missing in it";

/// The programs `line` runs, in order.
///
/// # Errors
/// Why it can't be said what it does, for the agent.
pub(super) fn read(line: &str) -> Result<Vec<Run>, String> {
	let mut chars = line.trim().chars().peekable();
	let (mut runs, mut run) = (Vec::new(), Run::default());
	let (mut word, mut slot) = (None::<Word>, Slot::Word);
	loop {
		let c = chars.next();
		let start = word.is_none();
		match c {
			Some('\'') => {
				let word = word.get_or_insert_default();
				loop {
					match chars.next().ok_or(OPEN)? {
						'\'' => break,
						c => word.text.push(c),
					}
				}
				continue;
			},
			Some('"') => {
				let word = word.get_or_insert_default();
				loop {
					match chars.next().ok_or(OPEN)? {
						'"' => break,
						'`' => return Err(WORKED_OUT.into()),
						// It stands for itself before what is no name.
						'$' if !matches!(chars.peek(), Some('"' | ' ' | '|' | '/' | '.' | ',')) => {
							return Err(WORKED_OUT.into());
						},
						'\\' => match chars.next().ok_or(OPEN)? {
							'\n' => {},
							c @ ('"' | '\\' | '$' | '`') => word.text.push(c),
							c => word.text.extend(['\\', c]),
						},
						c => word.text.push(c),
					}
				}
				continue;
			},
			Some('\\') => {
				match chars.next().ok_or(NOTHING)? {
					'\n' => {},
					c => word.get_or_insert_default().text.push(c),
				}
				continue;
			},
			Some('$' | '`' | '(' | ')' | '{' | '}') => return Err(WORKED_OUT.into()),
			Some('~') if start => {
				return Err("`~` is outside the folder: name paths from the folder".into());
			},
			// `=NAME` is where program NAME is, for zsh.
			Some('=') if start && !matches!(chars.peek(), Some('=' | ' ')) => {
				return Err("a word may not begin with `=` outside quotes".into());
			},
			Some('#') if start => return Err("leave out the comment".into()),
			Some('!') if start => return Err("`!` before a program is not allowed".into()),
			Some(c @ ('*' | '?' | '[')) => {
				let word = word.get_or_insert_default();
				word.glob = true;
				word.text.push(c);
				continue;
			},
			Some(c) if !matches!(c, ' ' | '\t' | '\n' | '&' | '|' | ';' | '>' | '<') => {
				if c.is_control() {
					return Err("it has a control character".into());
				}
				word.get_or_insert_default().text.push(c);
				continue;
			},
			_ => {},
		}

		// Here a word ends. A number right before `>` says which output it is.
		let which = if c == Some('>') {
			word.take_if(|word| !word.glob && !word.text.is_empty() && is_number(&word.text))
		} else {
			None
		};
		if which.is_some_and(|which| !matches!(which.text.as_str(), "1" | "2")) {
			return Err(REDIRECT.into());
		}
		if let Some(word) = word.take() {
			match std::mem::replace(&mut slot, Slot::Word) {
				Slot::Word => run.words.push(word),
				Slot::Write => run.writes.push(word),
				Slot::Read => run.reads.push(word),
			}
		} else if slot != Slot::Word && !matches!(c, Some(' ' | '\t')) {
			return Err(REDIRECT.into());
		}

		let join = match c {
			Some(' ' | '\t') => continue,
			Some('<') => {
				if matches!(chars.peek(), Some('<' | '&' | '>')) {
					return Err(HERE.into());
				}
				slot = Slot::Read;
				continue;
			},
			Some('>') => {
				chars.next_if(|c| matches!(c, '>' | '|'));
				if chars.next_if_eq(&'&').is_some() {
					let known = chars.next_if(|c| matches!(c, '1' | '2')).is_some();
					let ends = |c: &char| matches!(c, ' ' | '\t' | '\n' | '&' | '|' | ';' | '>' | '<');
					if !known || !chars.peek().is_none_or(ends) {
						return Err(REDIRECT.into());
					}
				} else {
					slot = Slot::Write;
				}
				continue;
			},
			Some('&') if chars.next_if_eq(&'>').is_some() => {
				chars.next_if_eq(&'>');
				slot = Slot::Write;
				continue;
			},
			Some('&') if chars.next_if_eq(&'&').is_some() => Join::And,
			Some('&') => return Err(BEHIND.into()),
			Some('|') if chars.next_if_eq(&'|').is_some() => Join::Or,
			Some('|') => {
				chars.next_if_eq(&'&');
				Join::Pipe
			},
			_ => Join::Then,
		};
		if run.words.is_empty() {
			let bare = run.writes.is_empty() && run.reads.is_empty();
			match c {
				// An empty line, or one that goes on with the next.
				Some('\n') if bare => continue,
				None if bare && run.after == Join::Then && !runs.is_empty() => return Ok(runs),
				_ => return Err(NOTHING.into()),
			}
		}
		runs.push(std::mem::replace(&mut run, Run { after: join, ..Run::default() }));
		if c.is_none() {
			return Ok(runs);
		}
	}
}

/// Whether `text` has digits only.
pub(super) fn is_number(text: &str) -> bool {
	text.bytes().all(|c| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The programs of `line`: how each follows, its words, `>` and `<` files.
	fn told(line: &str) -> Vec<(Join, Vec<String>)> {
		let runs = read(line).unwrap_or_else(|why| panic!("{line}: {why}"));
		let marked = |mark: &'static str, words: Vec<Word>| {
			words
				.into_iter()
				.map(move |word| format!("{mark}{}", word.text))
		};
		runs
			.into_iter()
			.map(|run| {
				let words = marked("", run.words)
					.chain(marked(">", run.writes))
					.chain(marked("<", run.reads));
				(run.after, words.collect())
			})
			.collect()
	}

	#[test]
	fn a_line_is_read_as_a_shell_reads_it() {
		for (line, runs) in [
			("a 'b c' \"d \\\"e\\\" 1$\" f\\ g", vec![(Join::Then, vec![
				"a",
				"b c",
				"d \"e\" 1$",
				"f g",
			])]),
			("g\"i\"t p'us'h", vec![(Join::Then, vec!["git", "push"])]),
			("a && b||c;d|e|&f", vec![
				(Join::Then, vec!["a"]),
				(Join::And, vec!["b"]),
				(Join::Or, vec!["c"]),
				(Join::Then, vec!["d"]),
				(Join::Pipe, vec!["e"]),
				(Join::Pipe, vec!["f"]),
			]),
			("a 2>&1 >x 2>/dev/null <y", vec![(Join::Then, vec!["a", ">x", ">/dev/null", "<y"])]),
			("a 2 >>x &>y", vec![(Join::Then, vec!["a", "2", ">x", ">y"])]),
			("a &&\n b\n\nc \\\n d;", vec![
				(Join::Then, vec!["a"]),
				(Join::And, vec!["b"]),
				(Join::Then, vec!["c", "d"]),
			]),
		] {
			let runs: Vec<(Join, Vec<String>)> = runs
				.into_iter()
				.map(|(join, words)| (join, words.into_iter().map(str::to_owned).collect()))
				.collect();
			assert_eq!(told(line), runs, "{line}");
		}
	}

	#[test]
	fn a_wildcard_counts_outside_quotes_only() {
		let globs = |line: &str| read(line).expect("read")[0].words[1].glob;
		assert!(globs("ls *.ts"));
		assert!(globs("ls 'a b'/?"));
		assert!(!globs("ls '*.ts'"));
		assert!(!globs("ls \\*.ts"));
	}

	#[test]
	fn what_shows_only_while_it_runs_is_not_guessed_at() {
		for line in [
			"",
			"a $x",
			"a \"$x\"",
			"a `b`",
			"a \"`b`\"",
			"a $(b)",
			"(a)",
			"{ a; }",
			"a {b,c}",
			"a 'b",
			"a \"b",
			"a <<E",
			"a <<<b",
			"a <(b)",
			"a >(b)",
			"a >&b",
			"a >&1b",
			"a 3>b",
			"a <&3",
			"a &",
			"a & b",
			"a;;b",
			"a |",
			"a &&",
			"| a",
			"a || ; b",
			"> a",
			"a >",
			"a > ; b",
			"~/a",
			"a ~/b",
			"a # b",
			"a =b",
			"! a",
			"a\r\nb",
			"a\0b",
			"a \\",
		] {
			assert!(read(line).is_err(), "{line:?}: {:?}", read(line));
		}
	}
}
