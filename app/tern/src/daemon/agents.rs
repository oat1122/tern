//! `tern agents`: a window's agents as its plugins see them
//! ([`super::cli`] reads the command line and prints).
//!
//! What an agent's conversation shows lives in the window, not in the
//! daemon: whether it waits for input, its model, its last message, its
//! transcript. So every verb asks the window, with the `agents` world
//! commands (`crate::view::sessworld`) over the control relay
//! ([`Script::control`]), and reads the fields of the reply line. The rows
//! are `cx.agents:list()`'s, with the window's key added as `window`.

use std::{
	fmt::{self, Write as _},
	fs::File,
	io::{self, Read as _, Write},
	path::{Path, PathBuf},
	process::{Command, Stdio},
	time::{Duration, Instant},
};

use serde_json::Value;
use stencil_i18n::{Arg, tr};
use stencil_window::grammar::quoted;

use super::script::{Script, spell_window};
use crate::plugins::cx::agents::WaitFacts;

/// How long [`wait`] waits unless told, as `cx.agents:wait` does.
pub const WAIT: Duration = Duration::from_secs(30);

/// How long a list or transcript gives its window to answer.
const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Most that is kept of what a check printed ([`run`]), and of its end.
const MAX_LOG: usize = 5 << 20;
const MAX_TAIL: usize = 2 << 10;

/// How often [`run`] looks whether a check ended that closed its output.
const EXIT_POLL: Duration = Duration::from_millis(50);

/// What the output of a check that ran too long ends with ([`run`]).
const LATE: &[u8] = b"\n[stopped: it ran for too long]\n";

/// How often [`wait`] asks the window again.
const WAIT_POLL: Duration = Duration::from_millis(250);

/// Runs the world command `line` and returns its successful reply.
fn ask(script: &Script, line: &str, timeout: Duration) -> io::Result<Value> {
	let reply = script.control(line, timeout)?;
	let value: Value = serde_json::from_str(&reply)
		.map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
	if value["ok"] != Value::Bool(true) {
		return Err(io::Error::other(value["error"].as_str().unwrap_or(&reply).to_owned()));
	}
	Ok(value)
}

/// The window did not return the payload the command promised.
fn invalid_reply() -> io::Error {
	io::Error::new(io::ErrorKind::InvalidData, tr!("daemon.cli.agents_invalid_reply").into_owned())
}

/// Takes the array of objects in the window's `field`.
fn object_rows(mut reply: Value, field: &str) -> io::Result<Vec<Value>> {
	match reply.get_mut(field).map(Value::take) {
		Some(Value::Array(rows)) if rows.iter().all(Value::is_object) => Ok(rows),
		_ => Err(invalid_reply()),
	}
}

/// A validated object `row` with the key of `script`'s window as its `window`.
fn keyed(script: &Script, mut row: Value) -> Value {
	row["window"] = script.key().into();
	row
}

/// The agents of `script`'s window, a row each.
///
/// # Errors
/// When no window on this machine shows these sessions, or it cannot answer.
pub fn list(script: &Script) -> io::Result<Vec<Value>> {
	let rows = object_rows(ask(script, "agents list", READ_TIMEOUT)?, "agents")?;
	Ok(rows.into_iter().map(|row| keyed(script, row)).collect())
}

/// The agents of every window on `script`'s machine, window by window.
///
/// # Errors
/// When the daemon does not report relay targets or a window cannot answer.
/// A window's error names its key.
pub fn everywhere(script: &Script) -> io::Result<Vec<Value>> {
	let mut rows = Vec::new();
	for key in script.window_keys()? {
		let found = script
			.in_window(&key)
			.and_then(|window| list(&window))
			.map_err(|error| {
				io::Error::new(
					error.kind(),
					tr!(
						"daemon.cli.agents_window_failed",
						window = Arg::display(&spell_window(&key)),
						error = Arg::display(&error),
					),
				)
			})?;
		rows.extend(found);
	}
	Ok(rows)
}

/// The last `last` messages of `agent`'s conversation in `script`'s window
/// (50 unless given, at most 1000).
///
/// # Errors
/// When `agent` names no agent there, or the window cannot answer.
pub fn transcript(script: &Script, agent: &str, last: Option<u16>) -> io::Result<Vec<Value>> {
	let mut line = format!("agents transcript {}", fmt::from_fn(|f| quoted(f, agent)));
	if let Some(last) = last {
		let _ = write!(line, " {last}");
	}
	object_rows(ask(script, &line, READ_TIMEOUT)?, "messages")
}

/// The team of `script`'s window in words, as the agent in block `me` reads
/// it.
///
/// # Errors
/// When the window has no team or cannot answer.
pub fn team(script: &Script, me: Option<u64>) -> io::Result<String> {
	let line = me.map_or_else(|| String::from("team show"), |me| format!("team show \"{me}\""));
	said(ask(script, &line, READ_TIMEOUT)?, "team")
}

/// Has the agent in block `me` do `act` to its team; what it reads back.
///
/// # Errors
/// When the agent may not (the error says why, for it), or the window cannot
/// answer.
pub fn team_act(script: &Script, me: u64, act: &crate::team::Act) -> io::Result<String> {
	let act = serde_json::to_string(act).map_err(io::Error::other)?;
	let line = format!("team act \"{me}\" {}", fmt::from_fn(|f| quoted(f, &act)));
	said(ask(script, &line, READ_TIMEOUT)?, "reply")
}

/// Runs `command`, what it prints going on to `out` and to the file `log`, of a
/// long one only the beginning and the end.
///
/// Answers its exit code, -1 if it was killed, the end of what it printed, and
/// the file, if there is one now. One that runs longer than `most` is killed
/// with all it started, and its output ends with that.
///
/// # Errors
/// When it cannot be run.
pub fn run(
	command: &[String],
	log: &Path,
	out: &mut impl Write,
	most: Option<Duration>,
) -> io::Result<(i32, String, Option<PathBuf>)> {
	let (mut output, both) = io::pipe()?;
	let mut program = Command::new(&command[0]);
	program
		.args(&command[1..])
		.stdin(Stdio::null())
		.stdout(both.try_clone()?)
		.stderr(both);
	#[cfg(unix)]
	if most.is_some() {
		stencil_os::process::in_new_session(&mut program);
	}
	let limit = most.map(|most| Instant::now() + most);
	let mut child = program.spawn()?;
	// The output ends once nobody can write to it any more.
	drop(program);
	let watch = limit
		.map(|limit| Watch::over(child.id(), limit))
		.transpose()?;
	let mut file = logged(log)
		.inspect_err(|error| tracing::warn!(log = %log.display(), %error, "cannot keep a check"))
		.ok();
	let (mut chunk, mut tail, mut len) = ([0; 8 << 10], Vec::new(), 0);
	loop {
		let read = output.read(&mut chunk);
		if read
			.as_ref()
			.is_err_and(|error| error.kind() == io::ErrorKind::Interrupted)
		{
			continue;
		}
		let chunk = &chunk[..read?];
		if chunk.is_empty() {
			break;
		}
		// Whoever reads it may be gone; the check goes on.
		let _ = out.write_all(chunk).and_then(|()| out.flush());
		let fits = chunk.len().min(MAX_LOG.saturating_sub(len));
		file = file.filter(|mut file| file.write_all(&chunk[..fits]).is_ok());
		len += chunk.len();
		tail.extend_from_slice(chunk);
		tail.drain(..tail.len().saturating_sub(MAX_TAIL));
	}
	if len > MAX_LOG {
		file = file.filter(|mut file| {
			let end = [b"\n[...]\n".as_slice(), &tail].concat();
			file.write_all(&end).is_ok()
		});
	}
	let mut late = watch.is_some_and(Watch::end);
	// It may have closed its output and run on.
	while let Some(limit) = limit.filter(|_| !late)
		&& child.try_wait()?.is_none()
	{
		late = Instant::now() >= limit;
		if late {
			end(child.id());
		} else {
			std::thread::sleep(EXIT_POLL);
		}
	}
	let code = child.wait()?.code().unwrap_or(-1);
	if late {
		let _ = out.write_all(LATE).and_then(|()| out.flush());
		file = file.filter(|mut file| file.write_all(LATE).is_ok());
		tail.extend_from_slice(LATE);
	}
	Ok((code, String::from_utf8_lossy(&tail).into_owned(), file.map(|_| log.to_owned())))
}

/// Kills program `pid`, which nobody reaped yet, and on Unix all it started.
fn end(pid: u32) {
	use stencil_os::process::Signal;
	#[cfg(unix)]
	let ended = stencil_os::process::signal_group(pid, Signal::Kill);
	#[cfg(windows)]
	let ended = stencil_os::process::signal(pid, Signal::Kill);
	if let Err(error) = ended {
		tracing::warn!(pid, %error, "cannot stop a check that runs too long");
	}
}

/// Ends a program at a time, while somebody else reads its output.
struct Watch {
	/// Dropped once that is over.
	reads:  flume::Sender<()>,
	/// Whether it had to end the program.
	thread: std::thread::JoinHandle<bool>,
}

impl Watch {
	/// Ends program `pid` at `limit`, unless [`Self::end`] comes first.
	fn over(pid: u32, limit: Instant) -> io::Result<Self> {
		let (reads, over) = flume::bounded::<()>(0);
		let thread =
			stencil_thread::Builder::new("check", stencil_thread::Qos::Utility).spawn(move || {
				let late = matches!(over.recv_deadline(limit), Err(flume::RecvTimeoutError::Timeout));
				if late {
					end(pid);
				}
				late
			})?;
		Ok(Self { reads, thread })
	}

	/// Stops watching; whether it ended the program.
	fn end(self) -> bool {
		drop(self.reads);
		self.thread.join().unwrap_or_default()
	}
}

/// The empty file `log`, in a folder of its own.
fn logged(log: &Path) -> io::Result<File> {
	if let Some(dir) = log.parent() {
		stencil_os::fs::private_dirs().recursive(true).create(dir)?;
	}
	stencil_os::fs::private_files()
		.write(true)
		.create(true)
		.truncate(true)
		.open(log)
}

/// The text in a successful reply's `field`.
fn said(reply: Value, field: &str) -> io::Result<String> {
	reply[field]
		.as_str()
		.map(str::to_owned)
		.ok_or_else(invalid_reply)
}

/// The agent's id, row and queued-turn facts from a successful `agents get`.
fn wait_reply(mut reply: Value) -> io::Result<(i64, Value, WaitFacts<String>)> {
	let row = reply
		.get_mut("agent")
		.map(Value::take)
		.ok_or_else(invalid_reply)?;
	let pane = row["pane"].as_i64().ok_or_else(invalid_reply)?;
	if !matches!(row["state"].as_str(), Some("working" | "waiting_input" | "idle" | "exited")) {
		return Err(invalid_reply());
	}
	let facts = reply
		.get_mut("wait")
		.map(Value::take)
		.ok_or_else(invalid_reply)?;
	let facts = serde_json::from_value(facts).map_err(|_| invalid_reply())?;
	Ok((pane, row, facts))
}

/// Waits until `agent` is idle, at most `timeout`; its row then.
///
/// The agent is found once: a title that changes while it works still
/// names the block it named first.
/// If its prompt was queued, an idle snapshot of the previous reply does
/// not end the wait.
///
/// # Errors
/// When `agent` names no agent, it exits or could not take its prompt, the
/// window cannot answer, or the time runs out ([`io::ErrorKind::TimedOut`]).
pub fn wait(script: &Script, agent: &str, timeout: Duration) -> io::Result<Value> {
	let start = Instant::now();
	let timed_out = || {
		io::Error::new(
			io::ErrorKind::TimedOut,
			tr!("daemon.cli.agents_wait_timed_out", agent = Arg::display(&agent)),
		)
	};
	let remaining = || timeout.saturating_sub(start.elapsed());
	let get = |line: &str| {
		let budget = remaining();
		if budget.is_zero() {
			return Err(timed_out());
		}
		let reply = ask(script, line, budget);
		if remaining().is_zero()
			|| matches!(&reply, Err(error) if error.kind() == io::ErrorKind::TimedOut)
		{
			return Err(timed_out());
		}
		wait_reply(reply?)
	};
	let line = format!("agents get {}", fmt::from_fn(|f| quoted(f, agent)));
	let (pane, mut row, mut facts) = get(&line)?;
	let baseline = facts.baseline();
	let line = format!("agents get \"{pane}\"");
	loop {
		if remaining().is_zero() {
			return Err(timed_out());
		}
		if let Some(error) = row["delivery_error"].as_str() {
			return Err(io::Error::other(error.to_owned()));
		}
		match row["state"].as_str() {
			Some("idle") if facts.accepts_idle(&baseline, row["last_message"].is_string()) => {
				return Ok(keyed(script, row));
			},
			Some("exited") => {
				return Err(io::Error::other(tr!(
					"cli.plugins_cx_agents.agent_exited_before_becoming_idle"
				)));
			},
			_ => {},
		}
		std::thread::sleep(WAIT_POLL.min(remaining()));
		let (found, next, next_facts) = get(&line)?;
		if found != pane {
			return Err(io::Error::other(tr!("cli.plugins_cx_agents.agent_is_gone").into_owned()));
		}
		row = next;
		facts = next_facts;
	}
}

/// The rows as lines: block id, state, model (`-` for none) and title,
/// separated by tabs; with `windows`, each after its window's key.
pub fn text(rows: &[Value], windows: bool) -> String {
	let mut out = String::new();
	for row in rows {
		if windows {
			let key = row["window"].as_str().unwrap_or_default();
			let _ = write!(out, "{}\t", spell_window(key));
		}
		let _ = writeln!(
			out,
			"{}\t{}\t{}\t{}",
			row["pane"],
			row["state"].as_str().unwrap_or_default(),
			row["model"].as_str().unwrap_or("-"),
			row["title"].as_str().unwrap_or_default(),
		);
	}
	out
}

/// The messages as text: each as `role: text`, a blank line between them.
pub fn transcript_text(messages: &[Value]) -> String {
	let mut out = String::new();
	for message in messages {
		if !out.is_empty() {
			out.push('\n');
		}
		let _ = writeln!(
			out,
			"{}: {}",
			message["role"].as_str().unwrap_or_default(),
			message["text"].as_str().unwrap_or_default(),
		);
	}
	out
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[cfg(unix)]
	#[test]
	fn a_check_keeps_its_code_the_end_of_its_output_and_a_file_of_it() {
		let dir = tempfile::tempdir().expect("a directory");
		let log = dir.path().join("out/1-0.log");
		let sh = |code: &str| ["sh", "-c", code].map(String::from);
		let mut out = Vec::new();
		let ran = run(&sh("echo one; echo two >&2; exit 3"), &log, &mut out, None).expect("sh runs");
		assert_eq!(ran, (3, String::from("one\ntwo\n"), Some(log.clone())));
		assert_eq!(out, b"one\ntwo\n");
		assert_eq!(std::fs::read(&log).expect("the file"), out);

		let long = format!("head -c {} /dev/zero; echo; echo last; kill -9 $$", MAX_LOG + 10);
		let (code, tail, _) = run(&sh(&long), &log, &mut io::sink(), None).expect("sh runs");
		assert_eq!(code, -1);
		assert!(tail.len() == MAX_TAIL && tail.ends_with("\nlast\n"));
		let kept = std::fs::read(&log).expect("the file");
		assert!(kept.len() < MAX_LOG + 2 * MAX_TAIL && kept.ends_with(b"last\n"));

		// With nowhere to keep it, it still runs.
		let (code, tail, log) = run(&sh("echo one"), Path::new(""), &mut out, None).expect("sh runs");
		assert_eq!((code, tail.as_str(), log), (0, "one\n", None));
	}

	#[cfg(unix)]
	#[test]
	fn a_check_that_never_ends_is_stopped_with_all_it_started() {
		let sh = |code: &str| ["sh", "-c", code].map(String::from);
		let soon = |code: &str| {
			let most = Some(Duration::from_millis(300));
			run(&sh(code), Path::new(""), &mut io::sink(), most).expect("sh runs")
		};
		// A server in the background keeps the output open.
		let (code, tail, _) = soon("echo up; sleep 60 & sleep 60");
		assert_eq!(code, -1);
		assert!(tail.starts_with("up\n") && tail.contains("too long"), "{tail}");
		let (code, tail, _) = soon("exec >&- 2>&-; sleep 60");
		assert_eq!(code, -1, "{tail}");
		assert_eq!(soon("echo one").0, 0);
	}

	#[test]
	fn malformed_success_payloads_are_invalid_data_not_empty_or_agent_rows() {
		for field in ["agents", "messages"] {
			for reply in [
				json!({ "ok": true }),
				json!({ "ok": true, (field): {} }),
				json!({ "ok": true, (field): [null] }),
			] {
				let error = object_rows(reply, field).expect_err("a missing or malformed array");
				assert_eq!(error.kind(), io::ErrorKind::InvalidData);
			}
		}
		for reply in [
			json!({ "ok": true }),
			json!({ "ok": true, "agent": [] }),
			json!({ "ok": true, "agent": "idle" }),
			json!({ "ok": true, "agent": {"pane": 7, "state": "idle"} }),
		] {
			let error = wait_reply(reply)
				.err()
				.expect("a missing or malformed agent payload");
			assert_eq!(error.kind(), io::ErrorKind::InvalidData);
		}
	}
}
