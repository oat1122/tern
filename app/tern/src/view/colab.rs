//! The Colab panel under the tab bar's button (`styles/colab.css`): the
//! machines the user's Google Colab account runs, what they are and do, the
//! compute units left, and a terminal, the output and Shut down for each.
//!
//! Everything goes through Google's `colab` command line tool, which holds the
//! sign-in: Tern never sees a token. A thread asks it while the panel is open
//! ([`work`]) and ends with it; a start or a shutdown runs to its end either
//! way ([`ask`]). Machines cost units until they are shut down, so shutting one
//! down asks first: what is on it is lost.
//!
//! What a job writes to `/content/*.log` is what Output follows; the chat's
//! Colab tick tells agents to log there ([`tern_acpchat`]).

use std::{
	ffi::OsString,
	path::Path,
	process::{Command as Process, Stdio},
	time::{Duration, Instant},
};

use stencil_i18n::tr;
use stencil_kit::{Popover, PopoverAnchor, PopoverDismiss, PopoverFocus, PopoverHandle};
use stencil_ui::{NodeId, Sheet, placement::Side, sheet, ui};
use tern_icons::Icon;

use super::Tern;
use crate::session::Launch;

const SHEET: Sheet = sheet!("../../styles/colab.css");
/// The panel's sheet host.
const HOST: &str = "tn-colab";
/// How often the open panel asks again.
const EVERY: Duration = Duration::from_secs(5);
/// How long `colab` may take to answer; one that waits for a sign-in never
/// does.
const PATIENCE: Duration = Duration::from_secs(20);
/// How long starting or shutting down a machine may take.
const SLOW: Duration = Duration::from_secs(180);

/// The panel's state.
#[derive(Default)]
pub struct Panel {
	/// The tab bar's button.
	button:  Option<NodeId>,
	popover: Option<PopoverHandle>,
	/// Tells the worker to look again, for this [`Panel::round`], while the
	/// panel is open.
	looks:   Option<flume::Sender<u32>>,
	/// What the worker last found.
	seen:    Seen,
	/// A machine is starting or shutting down.
	doing:   bool,
	/// How many starts and shutdowns ended, and how many had when the worker
	/// began the look `seen` is from.
	round:   u32,
	looked:  u32,
	/// Why the last start or shutdown failed.
	error:   Option<String>,
	/// The names given to machines so far. `colab` would start a second one
	/// under a name it knows and forget the first, which goes on costing.
	given:   Vec<String>,
	/// The endpoint of the machine Shut down was clicked on, until that is
	/// confirmed.
	ending:  Option<String>,
}

impl Panel {
	/// No start or shutdown can be asked for: one runs, or the machines shown
	/// are from before it ended.
	const fn busy(&self) -> bool {
		self.doing || self.looked != self.round
	}
}

/// What the worker found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Seen {
	/// Nothing yet.
	#[default]
	Nothing,
	/// There is no `colab` on the `PATH`.
	Missing,
	/// `colab` failed or didn't answer; its last words, if any.
	Failed(String),
	Account(Account),
}

/// The account's machines and units.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Account {
	machines: Vec<Machine>,
	/// Compute units left, and used an hour.
	units:    Option<(String, String)>,
}

/// One machine, as `colab sessions` tells of it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Machine {
	/// The server's id for it.
	endpoint: String,
	/// What `colab` calls it by. One started elsewhere, or by a start that
	/// timed out, has none: it costs units too, but can only be shut down from
	/// here.
	name:     Option<String>,
	/// `CPU`, `T4`, …
	hardware: String,
	high_ram: bool,
	/// Its notebook kernel runs code.
	running:  bool,
}

impl Machine {
	/// What `colab stop` knows it by.
	fn id(&self) -> &str {
		self.name.as_deref().unwrap_or(&self.endpoint)
	}

	/// Its name, if it can go into a command line as it is.
	fn plain_name(&self) -> Option<&str> {
		let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
		self
			.name
			.as_deref()
			.filter(|name| !name.starts_with('-') && name.chars().all(plain))
	}
}

/// The kinds of machine the panel starts: their names and `colab new`'s flags.
const KINDS: [(&str, &[&str]); 6] = [
	("CPU", &[]),
	("CPU · High RAM", &["--high-mem"]),
	("GPU T4", &["--gpu", "T4"]),
	("GPU L4", &["--gpu", "L4"]),
	("GPU A100", &["--gpu", "A100"]),
	("GPU H100", &["--gpu", "H100"]),
];

/// What the panel's controls do.
#[derive(Clone)]
enum Action {
	Start(usize),
	/// Asks whether to shut the machine at this endpoint down, or takes that
	/// back.
	End(Option<String>),
	/// Shuts down what [`Machine::id`] names.
	Stop(String),
	/// Opens a tab running this command line.
	Tab(String),
}

/// Takes the tab bar's `button`.
pub(super) fn install(app: &mut Tern, button: NodeId) {
	app.desktop.colab.button = Some(button);
}

/// Opens the panel, or closes it.
pub fn toggle(app: &mut Tern) {
	if let Some(popover) = app.desktop.colab.popover.take() {
		popover.close(&mut app.ui);
		closed(app);
		return;
	}
	super::menus::close(app);
	super::palette::close(app);
	// Layouts without the bar's tools and narrow windows draw no button.
	let button = app
		.desktop
		.colab
		.button
		.filter(|&button| app.ui.box_size(button).w > 0.0);
	let popover = Popover::new()
		.prefer(Side::Below)
		.dismiss(PopoverDismiss::Light { invoker: button })
		.focus(PopoverFocus::Restore)
		.role("dialog", "Colab")
		.anchor(PopoverAnchor::Node(button.unwrap_or(app.tabbar.tabs)));
	let handle = popover.open_window_with(&mut app.ui, |doc| {
		super::defer(doc, |app| {
			app.desktop.colab.popover = None;
			closed(app);
		});
	});
	let ui = &mut app.ui;
	ui.add_class(handle.root, "tn-colab");
	ui.attach_component_sheets(handle.root, HOST, &[SHEET]);
	ui.on_action::<Action>(handle.root, |doc, action| {
		let action = action.clone();
		super::defer(doc, move |app| act(app, action));
		true
	});
	if let Some(button) = button {
		ui.set_attr(button, "aria-expanded", "true");
	}
	app.desktop.colab.popover = Some(handle);
	if here(app) {
		watch(app, handle.root);
	}
	sync(app);
}

/// Whether the panel's tabs would open on this machine, where `colab` is signed
/// in.
fn here(app: &Tern) -> bool {
	crate::session::hosts::on_this_machine(app.session.current_host())
}

/// Starts the worker, which ends with the panel's `root`.
fn watch(app: &mut Tern, root: NodeId) {
	let (tx, rx) = flume::bounded::<(u32, Seen)>(4);
	let wake = app.ui.receive(root, rx, |doc, (round, seen)| {
		super::defer(doc, move |app| {
			app.desktop.colab.seen = seen;
			app.desktop.colab.looked = round;
			sync(app);
		});
	});
	let (looks, asked) = flume::unbounded();
	let round = app.desktop.colab.round;
	let spawned =
		stencil_thread::Builder::new("colab", stencil_thread::Qos::User).spawn(move || {
			work(round, &asked, |round, seen| {
				let heard = tx.send((round, seen)).is_ok();
				wake.wake();
				heard
			});
		});
	if let Err(error) = spawned {
		tracing::warn!(%error, "cannot ask colab");
	}
	app.desktop.colab.looks = Some(looks);
}

/// Runs `colab` with `args`, a start or a shutdown, to its end even if the
/// panel closes meanwhile: it is about money.
fn ask(app: &mut Tern, args: Vec<String>) {
	if app.desktop.colab.busy() {
		return;
	}
	let (tx, rx) = flume::bounded::<Result<(), String>>(1);
	let owner = app.ui.body();
	let wake = app.ui.receive(owner, rx, |doc, done| {
		super::defer(doc, move |app| {
			let panel = &mut app.desktop.colab;
			panel.doing = false;
			panel.round += 1;
			panel.error = done.err();
			if let Some(looks) = &panel.looks {
				let _ = looks.send(panel.round);
			}
			sync(app);
		});
	});
	let spawned =
		stencil_thread::Builder::new("colab-ask", stencil_thread::Qos::User).spawn(move || {
			let path = crate::agents::login_path();
			let done = match stencil_os::path::which("colab", &path, None) {
				Some(colab) => {
					let args: Vec<&str> = args.iter().map(String::as_str).collect();
					run(&colab, &path, &args, SLOW)
						.map(drop)
						.map_err(|said| trouble(&said))
				},
				None => Err(tr!("stage.colab.missing").into_owned()),
			};
			drop(tx.send(done));
			wake.wake();
		});
	let panel = &mut app.desktop.colab;
	panel.doing = spawned.is_ok();
	panel.error = spawned.err().map(|error| error.to_string());
}

fn closed(app: &mut Tern) {
	let panel = &mut app.desktop.colab;
	// The worker ends with its sender.
	panel.looks = None;
	panel.ending = None;
	if let Some(button) = panel.button {
		app.ui.set_attr(button, "aria-expanded", "false");
	}
}

fn act(app: &mut Tern, action: Action) {
	let panel = &mut app.desktop.colab;
	match action {
		Action::End(endpoint) => panel.ending = endpoint,
		Action::Start(kind) if !panel.busy() => {
			let name = free_name(&panel.seen, &panel.given);
			let mut args = vec!["new".to_owned(), format!("--session={name}")];
			args.extend(KINDS[kind].1.iter().map(|&flag| flag.to_owned()));
			panel.given.push(name);
			ask(app, args);
		},
		Action::Start(_) => {},
		Action::Stop(id) => {
			panel.ending = None;
			ask(app, vec!["stop".to_owned(), format!("--session={id}")]);
		},
		Action::Tab(command) => {
			toggle(app);
			// Its session may have moved to another host since.
			if !here(app) {
				return;
			}
			let launch = Launch { command: Some(command), ..Launch::default() };
			app.session.new_tab_with(launch);
			app.render();
			return;
		},
	}
	sync(app);
}

/// The first of `tern-1`, `tern-2`, … that no machine has and that was not
/// `given` to one before.
fn free_name(seen: &Seen, given: &[String]) -> String {
	let machines = match seen {
		Seen::Account(account) => &account.machines[..],
		_ => &[],
	};
	(1..)
		.map(|n| format!("tern-{n}"))
		.find(|name| !given.contains(name) && machines.iter().all(|m| m.id() != name))
		.expect("a number is free")
}

/// The worker: tells what it finds every [`EVERY`] and whenever `asked` says a
/// new round began, with the round it looked in, until the panel is gone.
fn work(mut round: u32, asked: &flume::Receiver<u32>, tell: impl Fn(u32, Seen) -> bool) {
	let path = crate::agents::login_path();
	let Some(colab) = stencil_os::path::which("colab", &path, None) else {
		tell(round, Seen::Missing);
		return;
	};
	loop {
		if !tell(round, look(&colab, &path)) {
			return;
		}
		match asked.recv_timeout(EVERY) {
			Ok(next) => round = next,
			Err(flume::RecvTimeoutError::Timeout) => {},
			Err(flume::RecvTimeoutError::Disconnected) => return,
		}
	}
}

fn look(colab: &Path, path: &OsString) -> Seen {
	let sessions = match run(colab, path, &["sessions"], PATIENCE) {
		Ok(sessions) => sessions,
		Err(said) => return Seen::Failed(last_words(&said)),
	};
	// Only the ones this machine started, but with what they do.
	let status = run(colab, path, &["status"], PATIENCE).unwrap_or_default();
	let units = run(colab, path, &["usage"], PATIENCE)
		.ok()
		.and_then(|usage| units(&usage));
	Seen::Account(Account { machines: machines(&sessions, &status), units })
}

/// Runs `colab` with `args`; what it printed, or all it said when it failed,
/// nothing when it took longer than `patience`.
fn run(colab: &Path, path: &OsString, args: &[&str], patience: Duration) -> Result<String, String> {
	let _span = tracing::debug_span!("colab", command = args[0]).entered();
	// Files, not pipes: nobody has to read while this waits.
	let scratch = || tempfile::tempfile().map_err(|e| e.to_string());
	let (mut out, mut err) = (scratch()?, scratch()?);
	let clone = |file: &std::fs::File| file.try_clone().map_err(|e| e.to_string());
	let mut command = Process::new(colab);
	let mut child = stencil_os::console::windowless(&mut command)
		.args(args)
		.env("PATH", path)
		.env("NO_COLOR", "1")
		// Or it wraps its lines.
		.env("COLUMNS", "400")
		// A full Colab stays full for hours: say so at once.
		.env("COLAB_CLI_ASSIGN_RETRIES", "0")
		.stdin(Stdio::null())
		.stdout(clone(&out)?)
		.stderr(clone(&err)?)
		.spawn()
		.map_err(|e| e.to_string())?;
	let until = Instant::now() + patience;
	let status = loop {
		match child.try_wait() {
			Ok(Some(status)) => break Some(status),
			Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
			Ok(None) | Err(_) => {
				drop(child.kill());
				drop(child.wait());
				break None;
			},
		}
	};
	let read = |file: &mut std::fs::File| {
		use std::io::{Read as _, Seek as _};
		let mut bytes = Vec::new();
		drop(file.rewind());
		drop(file.read_to_end(&mut bytes));
		String::from_utf8_lossy(&bytes).into_owned()
	};
	match status {
		Some(status) if status.success() => Ok(read(&mut out)),
		Some(_) => Err(read(&mut out) + &read(&mut err)),
		None => Err(String::new()),
	}
}

/// Why a start or a shutdown failed, from what `colab` said.
fn trouble(said: &str) -> String {
	if said.contains("precondition failed") {
		// One GPU an account, whatever its type.
		tr!("stage.colab.refused").into_owned()
	} else if said.contains("HTTP 503") || said.contains("HTTP 502") {
		tr!("stage.colab.full").into_owned()
	} else if said.is_empty() || said.contains("timed out") {
		// Colab may still start it, without a name.
		tr!("stage.colab.late").into_owned()
	} else {
		last_words(said)
	}
}

fn last_words(text: &str) -> String {
	text
		.lines()
		.rev()
		.map(str::trim)
		.find(|line| line.chars().any(char::is_alphanumeric))
		.unwrap_or_default()
		.to_owned()
}

/// The machines in `colab sessions`' answer, a line each: `[NAME] ENDPOINT |
/// Hardware: CPU | Shape: High-RAM | Variant: DEFAULT`. One the tool has no
/// name for is `[?]`. `colab status` has the same lines without those, and with
/// ` | Status: BUSY (run(train.py))` or `IDLE`.
fn machines(sessions: &str, status: &str) -> Vec<Machine> {
	let running = |endpoint: &str| {
		status.lines().filter_map(parts).any(|(_, at, rest)| {
			at == endpoint && field(rest, "Status").is_some_and(|s| s.starts_with("BUSY"))
		})
	};
	sessions
		.lines()
		.filter_map(parts)
		.filter_map(|(name, endpoint, rest)| {
			Some(Machine {
				endpoint: endpoint.to_owned(),
				name:     (name != "?").then(|| name.to_owned()),
				hardware: field(rest, "Hardware")?.to_owned(),
				high_ram: field(rest, "Shape") == Some("High-RAM"),
				running:  running(endpoint),
			})
		})
		.collect()
}

/// A machine's line: its name, its endpoint and its fields.
fn parts(line: &str) -> Option<(&str, &str, &str)> {
	let (head, rest) = line.strip_prefix('[')?.split_once(" | ")?;
	let (name, endpoint) = head.rsplit_once("] ")?;
	Some((name, endpoint.trim(), rest))
}

/// Field `key` of a machine's line.
fn field<'a>(rest: &'a str, key: &str) -> Option<&'a str> {
	rest
		.split(" | ")
		.find_map(|part| part.trim().strip_prefix(key)?.strip_prefix(':'))
		.map(str::trim)
}

/// The units left and used an hour in `colab usage`'s answer.
fn units(usage: &str) -> Option<(String, String)> {
	let field = |key: &str| {
		usage
			.lines()
			.find_map(|line| line.trim().strip_prefix(key))
			.and_then(|value| value.split_whitespace().next())
	};
	let left = field("Current balance:")?.parse::<f64>().ok()?;
	let rate = field("Usage rate:")?.trim_end_matches("/hr").to_owned();
	Some((format!("{left:.0}"), rate))
}

/// Follows what the jobs on machine `name` write to `/content/*.log`.
fn output_of(name: &str) -> String {
	format!("sh -c '{}' colab-output {name}", include_str!("colab_output.sh"))
}

/// A shell on machine `name`. Asks first whether it is still there: `colab
/// ssh` may start a machine of its own in place of a missing one.
fn terminal_on(name: &str) -> String {
	format!(
		"sh -c 'if colab sessions | grep -Fq \"[$1]\"; then exec colab ssh -s \"$1\"; else echo \
		 \"$1 is shut down\"; fi' colab-terminal {name}"
	)
}

fn sync(app: &mut Tern) {
	let panel = &app.desktop.colab;
	let Some(root) = panel.popover.as_ref().map(|p| p.root) else {
		return;
	};
	let nothing = Seen::Nothing;
	let here = here(app);
	let seen = if here { &panel.seen } else { &nothing };
	let (busy, ending) = (panel.busy(), panel.ending.as_deref());
	let account = match seen {
		Seen::Account(account) => Some(account),
		_ => None,
	};
	let units = account.and_then(|a| a.units.as_ref());
	let note = match seen {
		_ if !here => Some(tr!("stage.colab.elsewhere")),
		Seen::Nothing => Some(tr!("stage.colab.looking")),
		Seen::Missing => Some(tr!("stage.colab.missing")),
		Seen::Failed(_) => Some(tr!("stage.colab.failed")),
		Seen::Account(a) if a.machines.is_empty() && !busy => Some(tr!("stage.colab.none")),
		Seen::Account(_) => None,
	};
	let why = match seen {
		Seen::Failed(why) => Some(why.as_str()),
		Seen::Account(_) => panel.error.as_deref(),
		_ => None,
	}
	.filter(|why| !why.is_empty());
	let fix = match seen {
		Seen::Missing => {
			Some((tr!("stage.colab.install"), "uv tool install google-colab-cli && colab sessions"))
		},
		Seen::Failed(_) => Some((tr!("stage.colab.sign_in"), "colab sessions")),
		_ => None,
	};
	let machines: &[Machine] = match account {
		Some(account) => &account.machines,
		None => &[],
	};
	let ui = &mut app.ui;
	ui!(patch ui, root =>
		<div>
			<div class="tn-colab-h">
				<h2 class="tn-colab-t">"Colab"</h2>
				if let Some((left, rate)) = units {
					<span class="tn-colab-c">{tr!("stage.colab.units", left = left.as_str(), rate = rate.as_str())}</span>
				}
			</div>
			if let Some(note) = note {
				<p class="tn-colab-s" role="status">{note}</p>
			}
			if let Some(why) = why {
				<p class="tn-colab-s">{why}</p>
			}
			if let Some((label, command)) = fix {
				<div class="tn-colab-a">
					<button class="btn accent" on:click={Action::Tab(command.to_owned())}>{label}</button>
				</div>
			}
			<div class="tn-colab-list" role="list">
				for m in machines, key = m.endpoint.clone() {
					<div class="tn-colab-r" role="listitem">
						<span class="tn-colab-x">
							<span class="tn-colab-n">{m.name.clone().unwrap_or_else(|| tr!("stage.colab.unnamed").into_owned())}</span>
							<span class="tn-colab-w">
								{if ending == Some(m.endpoint.as_str()) { tr!("stage.colab.ends").into_owned() } else { about(m) }}
							</span>
						</span>
						if ending == Some(m.endpoint.as_str()) {
							<button class="btn sm quiet" on:click={Action::End(None)}>{tr!("stage.colab.keep")}</button>
							<button class="btn sm bad" class:dis={busy} disabled={busy} on:click={Action::Stop(m.id().to_owned())}>{tr!("stage.colab.shut_down")}</button>
						} else {
							if let Some(name) = m.plain_name() {
								<button class="btn sm" on:click={Action::Tab(output_of(name))}>{tr!("stage.colab.output")}</button>
								<button class="btn sm" on:click={Action::Tab(terminal_on(name))}>{tr!("stage.colab.terminal")}</button>
							}
							<button class="icon-btn" title={tr!("stage.colab.shut_down")} aria-label={tr!("stage.colab.shut_down")}
								disabled={busy} on:click={Action::End(Some(m.endpoint.clone()))}><i:power/></button>
						}
					</div>
				}
			</div>
			if account.is_some() {
				<div class="tn-colab-new" role="group" aria-label={tr!("stage.colab.start")}>
					<span class="tn-colab-q">
						{if busy { tr!("stage.colab.busy") } else { tr!("stage.colab.start") }}
					</span>
					for (i, (kind, _)) in KINDS.iter().enumerate(), key = i {
						<button class="btn sm" class:dis={busy} disabled={busy} on:click={Action::Start(i)}>{*kind}</button>
					}
				</div>
			}
		</div>
	);
}

/// What machine `m` is and does: `CPU · High RAM · Ready`.
fn about(m: &Machine) -> String {
	let mut out = m.hardware.clone();
	if m.high_ram {
		out.push_str(" · High RAM");
	}
	if m.name.is_none() {
		return out;
	}
	out.push_str(" · ");
	out.push_str(&if m.running {
		tr!("stage.colab.running")
	} else {
		tr!("stage.colab.ready")
	});
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	const SESSIONS: &str = "\
[tern-build] m-hm-1 | Hardware: CPU | Shape: High-RAM | Variant: DEFAULT
[train] gpu-t4-s-1 | Hardware: T4 | Shape: Standard | Variant: GPU
[?] m-s-2 | Hardware: CPU | Shape: Standard | Variant: DEFAULT
[a; rm -rf ~] m-s-3 | Hardware: CPU | Shape: Standard | Variant: DEFAULT
";
	const STATUS: &str = "\
[tern-build] m-hm-1 | Hardware: CPU | Shape: High-RAM | Variant: DEFAULT | Status: IDLE
  Last Execution: fin.py at 2026-12-22 16:55:15
[train] gpu-t4-s-1 | Hardware: T4 | Shape: Standard | Variant: GPU | Status: BUSY (run(train.py))
";

	#[test]
	fn every_machine_that_costs_units_is_listed() {
		let machines = machines(SESSIONS, STATUS);
		let told: Vec<_> = machines
			.iter()
			.map(|m| (m.id(), m.plain_name(), m.hardware.as_str(), m.high_ram, m.running))
			.collect();
		assert_eq!(told, [
			("tern-build", Some("tern-build"), "CPU", true, false),
			("train", Some("train"), "T4", false, true),
			// `colab` has no name for it: shut down by its endpoint.
			("m-s-2", None, "CPU", false, false),
			// Not one for a command line.
			("a; rm -rf ~", None, "CPU", false, false),
		]);
		assert!(super::machines("[colab] No active sessions found on server.", "").is_empty());
	}

	#[test]
	fn usage_gives_the_units_left_and_their_rate() {
		let usage =
			"Current balance: 4450.48 compute units\nUsage rate: 0.52/hr\nActive assignments: 2";
		assert_eq!(units(usage), Some(("4450".into(), "0.52".into())));
		assert_eq!(units("nothing of the kind"), None);
	}

	#[test]
	fn a_new_machine_takes_a_name_nothing_had() {
		let machines = machines("[tern-1] m | Hardware: CPU | Shape: Standard", "");
		let seen = Seen::Account(Account { machines, ..Account::default() });
		assert_eq!(free_name(&seen, &[]), "tern-2");
		assert_eq!(free_name(&seen, &["tern-2".into()]), "tern-3", "one may still be starting");
		assert_eq!(free_name(&Seen::Nothing, &[]), "tern-1");
	}

	#[test]
	fn nothing_is_asked_twice_before_the_machines_are_seen_anew() {
		let mut panel = Panel { doing: true, ..Panel::default() };
		assert!(panel.busy());
		(panel.doing, panel.round) = (false, 1);
		assert!(panel.busy(), "a look begun before it ended says nothing");
		panel.looked = 1;
		assert!(!panel.busy());
	}

	#[test]
	fn the_output_script_stays_inside_its_quotes() {
		assert!(!include_str!("colab_output.sh").contains('\''));
	}

	#[test]
	fn a_failed_run_ends_with_its_last_words() {
		assert_eq!(
			last_words("│ trace │\nRuntimeError: no quota\n╰────╯\n"),
			"RuntimeError: no quota"
		);
	}
}
