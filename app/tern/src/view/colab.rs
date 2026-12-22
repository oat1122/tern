//! The Colab panel under the tab bar's button (`styles/colab.css`): the
//! machines the user's Google Colab account runs, what they are and do, the
//! compute units left, and a terminal, the output and Shut down for each.
//!
//! Everything goes through Google's `colab` command line tool, which holds the
//! sign-in: Tern never sees a token. A thread asks it while the panel is open
//! ([`work`]) and ends with it. Machines cost units until they are shut down,
//! so shutting one down asks first: what is on it is lost.
//!
//! What a job writes to `/content/*.log` is what Output follows; the chat's
//! Colab tick tells agents to log there ([`tern_acpchat`]).

use std::{
	ffi::OsString,
	path::{Path, PathBuf},
	process::{Command as Process, Stdio},
	time::{Duration, Instant},
};

use stencil_i18n::tr;
use stencil_kit::{Popover, PopoverAnchor, PopoverDismiss, PopoverFocus, PopoverHandle};
use stencil_ui::{NodeId, Sheet, placement::Side, sheet, ui};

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
	/// Asks of the worker, while the panel is open.
	asks:    Option<flume::Sender<Ask>>,
	/// What the worker last found.
	seen:    Seen,
	/// A machine is starting or shutting down.
	busy:    bool,
	/// The machine Shut down was clicked on, until that is confirmed.
	ending:  Option<String>,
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
	/// Why the last start or shutdown failed.
	error:    Option<String>,
}

/// One machine, as `colab status` tells of it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Machine {
	/// What `colab` calls it by: its name, or the server's id for one it has no
	/// name for.
	id:       String,
	/// It has a name. One started elsewhere, or by a start that timed out, has
	/// none: it costs units too, but can only be shut down from here.
	named:    bool,
	/// `CPU`, `T4`, …
	hardware: String,
	high_ram: bool,
	/// Its notebook kernel runs code.
	running:  bool,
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

/// What the panel asks of the worker.
#[derive(Clone, Debug)]
enum Ask {
	/// Starts a machine called `.0`, of kind [`KINDS`]`[.1]`.
	Start(String, usize),
	Stop(String),
}

/// What the panel's controls do.
#[derive(Clone)]
enum Action {
	Start(usize),
	/// Asks whether to shut the machine down, or takes that back.
	End(Option<String>),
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
	let (tx, rx) = flume::bounded::<Seen>(4);
	let wake = ui.receive(handle.root, rx, |doc, seen| {
		super::defer(doc, move |app| {
			app.desktop.colab.seen = seen;
			app.desktop.colab.busy = false;
			sync(app);
		});
	});
	let (asks, asked) = flume::unbounded();
	let spawned =
		stencil_thread::Builder::new("colab", stencil_thread::Qos::User).spawn(move || {
			work(&asked, |seen| {
				let heard = tx.send(seen).is_ok();
				wake.wake();
				heard
			});
		});
	if let Err(error) = spawned {
		tracing::warn!(%error, "cannot ask colab");
	}
	app.desktop.colab.asks = Some(asks);
	app.desktop.colab.popover = Some(handle);
	sync(app);
}

fn closed(app: &mut Tern) {
	let panel = &mut app.desktop.colab;
	// The worker ends with its sender.
	panel.asks = None;
	panel.ending = None;
	panel.busy = false;
	if let Some(button) = panel.button {
		app.ui.set_attr(button, "aria-expanded", "false");
	}
}

fn act(app: &mut Tern, action: Action) {
	let panel = &mut app.desktop.colab;
	let ask = match action {
		Action::End(name) => {
			panel.ending = name;
			None
		},
		Action::Start(kind) => Some(Ask::Start(free_name(&panel.seen), kind)),
		Action::Stop(name) => {
			panel.ending = None;
			Some(Ask::Stop(name))
		},
		Action::Tab(command) => {
			toggle(app);
			let launch = Launch { command: Some(command), ..Launch::default() };
			app.session.new_tab_with(launch);
			app.render();
			return;
		},
	};
	if let Some(ask) = ask
		&& let Some(asks) = &panel.asks
	{
		panel.busy = asks.send(ask).is_ok();
	}
	sync(app);
}

/// The first of `tern-1`, `tern-2`, … no machine has.
fn free_name(seen: &Seen) -> String {
	let machines = match seen {
		Seen::Account(account) => &account.machines[..],
		_ => &[],
	};
	(1..)
		.map(|n| format!("tern-{n}"))
		.find(|name| machines.iter().all(|m| m.id != *name))
		.expect("a number is free")
}

/// The worker: does what it is asked and tells what it finds, every [`EVERY`],
/// until the panel is gone.
fn work(asked: &flume::Receiver<Ask>, tell: impl Fn(Seen) -> bool) {
	let path = crate::agents::login_path();
	let Some(colab) = stencil_os::path::which("colab", &path, None) else {
		tell(Seen::Missing);
		return;
	};
	let mut error = None;
	loop {
		let mut seen = look(&colab, &path);
		if let Seen::Account(account) = &mut seen {
			account.error = error.clone();
		}
		if !tell(seen) {
			return;
		}
		match asked.recv_timeout(EVERY) {
			Ok(ask) => {
				let mut args = Vec::new();
				match &ask {
					Ask::Start(name, kind) => {
						args.extend(["new", "-s", name]);
						args.extend(KINDS[*kind].1);
					},
					Ask::Stop(name) => args.extend(["stop", "-s", name]),
				}
				error = run(&colab, &path, &args, SLOW)
					.err()
					.map(|said| trouble(&said));
			},
			Err(flume::RecvTimeoutError::Timeout) => {},
			Err(flume::RecvTimeoutError::Disconnected) => return,
		}
	}
}

fn look(colab: &Path, path: &OsString) -> Seen {
	let status = match run(colab, path, &["status"], PATIENCE) {
		Ok(status) => status,
		Err(said) => return Seen::Failed(last_words(&said)),
	};
	let units = run(colab, path, &["usage"], PATIENCE)
		.ok()
		.and_then(|usage| units(&usage));
	Seen::Account(Account { machines: machines(&status), units, error: None })
}

/// Runs `colab` with `args`; what it printed, or all it said when it failed,
/// nothing when it took longer than `patience`.
fn run(colab: &Path, path: &OsString, args: &[&str], patience: Duration) -> Result<String, String> {
	let _span = tracing::debug_span!("colab", command = args[0]).entered();
	// Files, not pipes: nobody has to read while this waits.
	let scratch = || tempfile::tempfile().map_err(|e| e.to_string());
	let (mut out, mut err) = (scratch()?, scratch()?);
	let clone = |file: &std::fs::File| file.try_clone().map_err(|e| e.to_string());
	let mut child = Process::new(colab)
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

/// The machines in `colab status`' answer, a line each: `[NAME] ID |
/// Hardware: CPU | Shape: High-RAM | Variant: DEFAULT | Status: IDLE`. One the
/// tool has no name for is `[?]`.
fn machines(status: &str) -> Vec<Machine> {
	status
		.lines()
		.filter_map(|line| {
			let (name, rest) = line.strip_prefix('[')?.split_once(']')?;
			let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
			let named = name != "?";
			let id = if named {
				name
			} else {
				rest.split_whitespace().next()?
			};
			// It goes into command lines.
			if id.is_empty() || id.starts_with('-') || !id.chars().all(plain) {
				return None;
			}
			let field = |key: &str| {
				rest
					.split(" | ")
					.find_map(|part| part.trim().strip_prefix(key)?.strip_prefix(':'))
					.map(str::trim)
			};
			Some(Machine {
				id: id.to_owned(),
				named,
				hardware: field("Hardware")?.to_owned(),
				high_ram: field("Shape") == Some("High-RAM"),
				running: field("Status") == Some("BUSY"),
			})
		})
		.collect()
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
	let (seen, busy, ending) = (&panel.seen, panel.busy, panel.ending.as_deref());
	let account = match seen {
		Seen::Account(account) => Some(account),
		_ => None,
	};
	let units = account.and_then(|a| a.units.as_ref());
	let note = match seen {
		Seen::Nothing => Some(tr!("stage.colab.looking")),
		Seen::Missing => Some(tr!("stage.colab.missing")),
		Seen::Failed(_) => Some(tr!("stage.colab.failed")),
		Seen::Account(a) if a.machines.is_empty() && !busy => Some(tr!("stage.colab.none")),
		Seen::Account(_) => None,
	};
	let why = match seen {
		Seen::Failed(why) => Some(why.as_str()),
		Seen::Account(a) => a.error.as_deref(),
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
	let machines = account.map_or(&[][..], |a| &a.machines);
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
				for m in machines, key = m.id.as_str() {
					<div class="tn-colab-r" role="listitem">
						<span class="tn-colab-x">
							<span class="tn-colab-n">{if m.named { m.id.clone() } else { tr!("stage.colab.unnamed").into_owned() }}</span>
							<span class="tn-colab-w">
								{if ending == Some(m.id.as_str()) { tr!("stage.colab.ends").into_owned() } else { about(m) }}
							</span>
						</span>
						if ending == Some(m.id.as_str()) {
							<button class="btn sm quiet" on:click={Action::End(None)}>{tr!("stage.colab.keep")}</button>
							<button class="btn sm bad" on:click={Action::Stop(m.id.clone())}>{tr!("stage.colab.shut_down")}</button>
						} else {
							if m.named {
								<button class="btn sm" on:click={Action::Tab(output_of(&m.id))}>{tr!("stage.colab.output")}</button>
								<button class="btn sm" on:click={Action::Tab(terminal_on(&m.id))}>{tr!("stage.colab.terminal")}</button>
							}
							<button class="icon-btn" title={tr!("stage.colab.shut_down")} aria-label={tr!("stage.colab.shut_down")}
								disabled={busy} on:click={Action::End(Some(m.id.clone()))}><i:power/></button>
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
	if !m.named {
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

	const STATUS: &str = "\
[tern-build] m-hm-euw4c0-34c | Hardware: CPU | Shape: High-RAM | Variant: DEFAULT | Status: IDLE
  Last Execution: fin.py at 2026-12-22 16:55:15
[train] gpu-t4-s-1 | Hardware: T4 | Shape: Standard | Variant: GPU | Status: BUSY
[?] m-s-2 | Hardware: CPU | Shape: Standard | Variant: DEFAULT
[a; rm -rf ~] m-s-3 | Hardware: CPU | Shape: Standard | Variant: DEFAULT | Status: IDLE
";

	#[test]
	fn a_status_lists_the_machines_with_what_colab_calls_them() {
		let machine = |id: &str, named, hardware: &str, high_ram, running| Machine {
			id: id.into(),
			named,
			hardware: hardware.into(),
			high_ram,
			running,
		};
		assert_eq!(machines(STATUS), [
			machine("tern-build", true, "CPU", true, false),
			machine("train", true, "T4", false, true),
			machine("m-s-2", false, "CPU", false, false),
		]);
		assert!(machines("[colab] No active sessions found on server.").is_empty());
	}

	#[test]
	fn usage_gives_the_units_left_and_their_rate() {
		let usage =
			"Current balance: 4450.48 compute units\nUsage rate: 0.52/hr\nActive assignments: 2";
		assert_eq!(units(usage), Some(("4450".into(), "0.52".into())));
		assert_eq!(units("nothing of the kind"), None);
	}

	#[test]
	fn a_new_machine_takes_the_first_free_name() {
		let machines = machines("[tern-1] m | Hardware: CPU | Status: IDLE");
		let seen = Seen::Account(Account { machines, ..Account::default() });
		assert_eq!(free_name(&seen), "tern-2");
		assert_eq!(free_name(&Seen::Nothing), "tern-1");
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
