//! The Colab panel under the tab bar's button (`styles/colab.css`): the
//! machines the user's Google Colab account runs, what they are and do, the
//! compute units left, and a terminal, the output and Shut down for each.
//!
//! Everything goes through Google's `colab` command line tool, which holds the
//! sign-in: Tern never sees a token. A thread asks it ([`work`]), often while
//! the panel is open and now and then while it is not, if this computer has
//! machines; a start or a shutdown runs to its end either way ([`ask`]).
//! Machines cost units until they are shut down, so shutting one down asks
//! first: what is on it is lost.
//!
//! What a job writes to `/content/*.log` is what Output follows, and what it
//! notes in `/content/tern.jobs` ([`jobs`]) is how the panel knows that it
//! works, came out or failed, and for how long. The chat's Colab tick tells
//! agents to do both ([`tern_acpchat`]).

use std::{
	ffi::OsString,
	path::Path,
	process::{Command as Process, Stdio},
	time::{Duration, Instant},
};

use parking_lot::Mutex;
use stencil_i18n::tr;
use stencil_kit::{
	Popover, PopoverAnchor, PopoverDismiss, PopoverFocus, PopoverHandle, ToastLevel,
};
use stencil_ui::{NodeId, Sheet, placement::Side, sheet, top_layer::KeyScope, ui};
use tern_icons::Icon;

use super::{Tern, git::fmt};
use crate::session::Launch;

const SHEET: Sheet = sheet!("../../styles/colab.css");
/// The panel's sheet host.
const HOST: &str = "tn-colab";
/// How often the open panel asks again.
const EVERY: Duration = Duration::from_secs(5);
/// How often a closed one does, to tell when a job ends.
const QUIET: Duration = Duration::from_secs(60);
/// How long `colab` may take to answer; one that waits for a sign-in never
/// does.
const PATIENCE: Duration = Duration::from_secs(20);
/// How long a machine may take to hand over what its jobs noted.
const NOTES: Duration = Duration::from_secs(8);
/// How long starting or shutting down a machine may take.
const SLOW: Duration = Duration::from_secs(180);
/// A machine still listed so many seconds after its shutdown was asked for
/// runs on: longer than [`SLOW`].
const LINGERS: i64 = 240;
/// How long the row of a machine that was shut down takes to fold, in
/// milliseconds (`tnColabFold`).
const FOLDS: f64 = 700.;

/// The panel's state.
#[derive(Default)]
pub struct Panel {
	/// The tab bar's button.
	button:  Option<NodeId>,
	popover: Option<PopoverHandle>,
	/// Tells the worker how to look from now on, once it runs.
	looks:   Option<flume::Sender<Look>>,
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
	/// The endpoint of the machine Shut down was clicked on, until that is
	/// confirmed.
	ending:  Option<String>,
	/// The machine being started.
	opening: Option<Opening>,
	/// The machine that was shut down, whose row folds where it was.
	leaving: Option<Leaving>,
	/// A repaint for the running times is due.
	ticking: bool,
	/// A round of a job may spend units: they are counted ([`count`]).
	counts:  bool,
}

/// What every window has to know of the others: each looks for itself.
#[derive(Default)]
struct Shared {
	/// The news told, each once whichever window saw it first.
	told:    Vec<String>,
	/// The endpoints of the machines shut down from here, and since when, in
	/// Unix seconds.
	stopped: Vec<(String, i64)>,
	/// The names given to machines so far. `colab` would start a second one
	/// under a name it knows and forget the first, which goes on costing.
	given:   Vec<String>,
}

impl Shared {
	/// Since when the machine at `endpoint` is being shut down, if it is at
	/// `now`.
	fn closing(&self, endpoint: &str, now: i64) -> Option<i64> {
		self
			.stopped
			.iter()
			.find(|(at, since)| at == endpoint && now - since < LINGERS)
			.map(|&(_, since)| since)
	}

	fn stopped(&self, endpoint: &str) -> bool {
		self.stopped.iter().any(|(at, _)| at == endpoint)
	}
}

static SHARED: Mutex<Option<Shared>> = Mutex::new(None);

/// Changes or asks what the windows share.
fn shared<T>(f: impl FnOnce(&mut Shared) -> T) -> T {
	f(SHARED.lock().get_or_insert_default())
}

/// A machine that is gone, as its row shows it to the end.
struct Leaving {
	machine: Machine,
	/// Its row's place.
	at:      usize,
	/// When its shutdown began, in Unix seconds.
	since:   i64,
}

/// A machine being started.
struct Opening {
	name:  String,
	/// Its place in [`KINDS`].
	kind:  usize,
	/// When, in Unix seconds.
	since: i64,
}

/// How the worker looks.
#[derive(Clone, Copy)]
struct Look {
	/// The [`Panel::round`] it is for.
	round:  u32,
	/// The panel is open: look now, often and at everything.
	open:   bool,
	/// Ask what the machines use.
	counts: bool,
}

/// What the worker tells.
struct Told {
	round: u32,
	/// What the panel shows; `None` from a look while it was closed.
	seen:  Option<Seen>,
	/// What the machines that run are called, each with its endpoint.
	names: Vec<(String, String)>,
	/// How many machines run and how many units they use an hour, if it was
	/// asked and Colab said so.
	uses:  Option<(usize, f32)>,
	news:  Vec<News>,
}

/// What happened to a job since the look before.
#[derive(Debug, PartialEq, Eq)]
enum News {
	/// It ended.
	Ended { machine: String, job: Job },
	/// Its machine, which was at `endpoint`, is gone, and it had not ended by
	/// the last look.
	Gone { machine: String, endpoint: String, job: Job },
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
	/// What its jobs noted.
	jobs:     Vec<Job>,
	/// They were read: before that nobody knows whether it works.
	read:     bool,
}

/// A job on a machine, as it noted itself in `/content/tern.jobs`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Job {
	name:  String,
	/// When it began, in the machine's Unix seconds.
	start: i64,
	/// When it ended, and its exit code.
	end:   Option<(i64, i32)>,
}

/// What a machine does, as its row shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
	/// It is being started, since then.
	Opening(i64),
	/// It is being shut down, since then.
	Closing(i64),
	/// Nobody knows yet whether it works.
	Asking,
	Idle,
	/// It works, since then if a job said so.
	Working(Option<i64>),
	/// Its last job came out, after so many seconds.
	Done(i64),
	/// Its last job failed, after so many seconds.
	Failed(i64),
}

impl State {
	/// The rack's class (`styles/colab.css`).
	const fn class(self) -> &'static str {
		match self {
			Self::Opening(_) => "tn-colab-rack opening",
			Self::Closing(_) => "tn-colab-rack ending",
			Self::Asking | Self::Idle => "tn-colab-rack",
			Self::Working(_) => "tn-colab-rack working",
			Self::Done(_) => "tn-colab-rack done",
			Self::Failed(_) => "tn-colab-rack failed",
		}
	}

	/// Its words change with the clock.
	const fn runs(self) -> bool {
		matches!(self, Self::Opening(_) | Self::Closing(_) | Self::Working(Some(_)))
	}

	/// Its words at `now`.
	fn words(self, now: i64) -> String {
		match self {
			Self::Opening(since) => tr!("stage.colab.opening", time = clock(now - since)),
			Self::Closing(since) => tr!("stage.colab.closing", time = clock(now - since)),
			Self::Asking => tr!("stage.colab.looking").into_owned(),
			Self::Idle => tr!("stage.colab.ready").into_owned(),
			Self::Working(None) => tr!("stage.colab.running").into_owned(),
			Self::Working(Some(since)) => tr!("stage.colab.working", time = clock(now - since)),
			Self::Done(secs) => tr!("stage.colab.done", took = took(secs)),
			Self::Failed(secs) => tr!("stage.colab.broke", took = took(secs)),
		}
	}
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

	/// What it does: works while any job does, else how the last one ended.
	fn state(&self) -> State {
		let open = self.jobs.iter().filter(|job| job.end.is_none());
		if let Some(since) = open.map(|job| job.start).min() {
			return State::Working(Some(since));
		}
		if self.running {
			return State::Working(None);
		}
		let ended = self
			.jobs
			.iter()
			.filter_map(|job| Some((job.end?, job.start)));
		match ended.max_by_key(|((end, _), _)| *end) {
			Some(((end, 0), start)) => State::Done(end - start),
			Some(((end, _), start)) => State::Failed(end - start),
			// Only one with a plain name can be read.
			None if !self.read && self.plain_name().is_some() => State::Asking,
			None => State::Idle,
		}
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
	/// Shuts down the machine at this endpoint.
	Stop(String),
	/// Opens a tab running this command line.
	Tab(String),
}

/// Takes the tab bar's `button`.
pub(super) fn install(app: &mut Tern, button: NodeId) {
	app.desktop.colab.button = Some(button);
}

/// Opens the panel if it is closed.
pub(super) fn show(app: &mut Tern) {
	if app.desktop.colab.popover.is_none() {
		toggle(app);
	}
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
	// Esc closes the panel rather than stops the chat behind it.
	ui.set_layer_key_scope(handle.root, KeyScope::Back);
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
		watch(app);
		look_as(&app.desktop.colab, true);
	}
	sync(app);
}

/// Whether the panel's tabs would open on this machine, where `colab` is signed
/// in.
fn here(app: &Tern) -> bool {
	crate::session::hosts::on_this_machine(app.session.current_host())
}

/// Starts the worker if it doesn't run yet; it lives as long as the window.
pub(super) fn watch(app: &mut Tern) {
	if app.desktop.colab.looks.is_some() {
		return;
	}
	let (tx, rx) = flume::bounded::<Told>(4);
	let owner = app.ui.body();
	let wake = app.ui.receive(owner, rx, |doc, told| {
		super::defer(doc, move |app| {
			if let Some(seen) = told.seen {
				found(app, seen, told.round);
			}
			let names: Vec<&str> = told.names.iter().map(|(name, _)| name.as_str()).collect();
			app.session.team_machines(&names);
			if let Some((all, rate)) = told.uses {
				for name in app.session.spend_units(&names, all, rate) {
					let machine = told.names.iter().find(|(own, _)| *own == name);
					let (name, endpoint) = machine.cloned().expect("a machine that runs");
					end(name, endpoint);
				}
				app.render();
			}
			for news in told.news {
				announce(app, news);
			}
			sync(app);
		});
	});
	let (looks, asked) = flume::unbounded();
	let spawned =
		stencil_thread::Builder::new("colab", stencil_thread::Qos::Utility).spawn(move || {
			work(&asked, |told| {
				let heard = tx.send(told).is_ok();
				wake.wake();
				heard
			});
		});
	match spawned {
		Ok(_) => app.desktop.colab.looks = Some(looks),
		Err(error) => tracing::warn!(%error, "cannot ask colab"),
	}
}

/// Takes what the worker `seen` in a look for `round`.
fn found(app: &mut Tern, seen: Seen, round: u32) {
	let panel = &mut app.desktop.colab;
	panel.looked = round;
	if panel.busy() && matches!((&seen, &panel.seen), (Seen::Failed(_), Seen::Account(_))) {
		// One look that failed: the machines are still there.
		return;
	}
	if let (Seen::Account(old), Seen::Account(new)) = (&panel.seen, &seen) {
		let left = shared(|all| Leaving::between(&old.machines, &new.machines, all));
		if let (Some(left), Some(popover)) = (left, &panel.popover)
			&& !app.ui.reduced_motion
		{
			let endpoint = left.machine.endpoint.clone();
			panel.leaving = Some(left);
			app.ui.after_for(popover.root, FOLDS, move |doc| {
				super::defer(doc, move |app| {
					let leaving = &mut app.desktop.colab.leaving;
					if leaving
						.as_ref()
						.is_some_and(|left| left.machine.endpoint == endpoint)
					{
						*leaving = None;
						sync(app);
					}
				});
			});
		}
	}
	panel.seen = seen;
	if !panel.busy() {
		panel.opening = None;
	}
}

impl Leaving {
	/// The machine shut down from here that was among the `old` ones and is not
	/// among the `new`.
	fn between(old: &[Machine], new: &[Machine], shared: &Shared) -> Option<Self> {
		old.iter().enumerate().find_map(|(at, machine)| {
			let (_, since) = shared
				.stopped
				.iter()
				.find(|(endpoint, _)| *endpoint == machine.endpoint)?;
			let gone = new.iter().all(|m| m.endpoint != machine.endpoint);
			gone.then(|| Self { machine: machine.clone(), at, since: *since })
		})
	}
}

/// Tells the worker to look now, and how from then on.
fn look_as(panel: &Panel, open: bool) {
	if let Some(looks) = &panel.looks {
		let _ = looks.send(Look { round: panel.round, open, counts: panel.counts });
	}
}

/// Has the units counted while a round of a job may spend some.
pub(super) fn count(app: &mut Tern) {
	let counts = app.session.counts_units();
	let panel = &mut app.desktop.colab;
	if std::mem::replace(&mut panel.counts, counts) != counts {
		look_as(panel, panel.popover.is_some());
	}
}

/// Shuts machine `name` at `endpoint` down for a round that spent its units,
/// unless that is under way. One that runs on is asked again after the next
/// look.
fn end(name: String, endpoint: String) {
	let now = fmt::now();
	let first = shared(|all| {
		let first = all.closing(&endpoint, now).is_none();
		if first {
			all.stopped.retain(|(at, _)| *at != endpoint);
			all.stopped.push((endpoint.clone(), now));
		}
		first
	});
	if !first {
		return;
	}
	let undo = move || shared(|all| all.stopped.retain(|(at, _)| *at != endpoint));
	stencil_thread::pool(stencil_thread::Qos::Utility).spawn(move || {
		let path = crate::agents::login_path();
		let colab = stencil_os::path::which("colab", &path, None);
		let args = ["stop", &format!("--session={name}")];
		let done = colab.map(|colab| run(&colab, &path, &args, SLOW));
		if !matches!(done, Some(Ok(_))) {
			tracing::warn!(name, "cannot shut a job's Colab machine down");
			undo();
		}
	});
}

/// Tells the user how a job ended.
fn announce(app: &mut Tern, news: News) {
	let (level, machine, job, text, sub) = match news {
		News::Ended { machine, job } => {
			let (end, code) = job.end.unwrap_or((job.start, 0));
			let sub =
				tr!("stage.colab.told.took", took = took(end - job.start), machine = machine.as_str());
			if code == 0 {
				let text = tr!("stage.colab.told.done", job = job.name.as_str());
				(ToastLevel::Info, machine, job, text, sub)
			} else {
				let text = tr!("stage.colab.told.failed", job = job.name.as_str());
				(ToastLevel::Error, machine, job, text, sub)
			}
		},
		// It ended because the user ended it.
		News::Gone { endpoint, .. } if shared(|all| all.stopped(&endpoint)) => return,
		News::Gone { machine, job, .. } => {
			let text = tr!("stage.colab.told.gone", machine = machine.as_str());
			let sub = tr!("stage.colab.told.unended", job = job.name.as_str());
			(ToastLevel::Warning, machine, job, text, sub)
		},
	};
	let id = format!("{machine}:{}", job.name);
	// Once a run: a window that looks later may only see that its machine went.
	let news = format!("{id}:{}", job.start);
	let first = shared(|all| {
		let first = !all.told.contains(&news);
		if first {
			all.told.push(news);
		}
		first
	});
	if first {
		tell(app, &id, level, text, sub);
	}
}

/// Tells the user something about Colab: here if they look at this window,
/// else as a notification of the system's, one for each `id`.
fn tell(app: &mut Tern, id: &str, level: ToastLevel, text: String, sub: String) {
	if !super::notices::post_for_colab(app, id, &text, &sub) {
		app.session
			.out
			.toast(crate::session::Toast { level, text, sub, pane: None });
		app.render();
	}
}

/// Runs `colab` with `args`, a start or, given the endpoint it `stops`, a
/// shutdown, to its end even if the panel closes meanwhile: it is about money.
fn ask(app: &mut Tern, args: Vec<String>, stops: Option<String>) {
	if app.desktop.colab.busy() {
		return;
	}
	let why = if stops.is_some() { unstopped } else { trouble };
	let undo = stops.clone();
	let (tx, rx) = flume::bounded::<Result<(), String>>(1);
	let owner = app.ui.body();
	let wake = app.ui.receive(owner, rx, move |doc, done| {
		let stops = stops.clone();
		super::defer(doc, move |app| {
			let panel = &mut app.desktop.colab;
			panel.doing = false;
			panel.round += 1;
			panel.error = done.err();
			let open = panel.popover.is_some();
			// Closed, nothing looks at what the panel shows until it opens.
			if panel.error.is_some() || !open {
				panel.opening = None;
			}
			if panel.error.is_some()
				&& let Some(endpoint) = stops
			{
				shared(|all| all.stopped.retain(|(at, _)| *at != endpoint));
			}
			look_as(panel, open);
			if !open && let Some(error) = panel.error.clone() {
				tell(app, "ask", ToastLevel::Error, "Colab".to_owned(), error);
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
						.map_err(|said| why(&said))
				},
				None => Err(tr!("stage.colab.missing").into_owned()),
			};
			drop(tx.send(done));
			wake.wake();
		});
	let panel = &mut app.desktop.colab;
	panel.doing = spawned.is_ok();
	panel.error = spawned.err().map(|error| error.to_string());
	if !panel.doing {
		panel.opening = None;
		if let Some(endpoint) = undo {
			shared(|all| all.stopped.retain(|(at, _)| *at != endpoint));
		}
	}
}

fn closed(app: &mut Tern) {
	let panel = &mut app.desktop.colab;
	panel.ending = None;
	// The timers went with the panel.
	panel.ticking = false;
	panel.leaving = None;
	look_as(panel, false);
	if let Some(button) = panel.button {
		app.ui.set_attr(button, "aria-expanded", "false");
	}
}

fn act(app: &mut Tern, action: Action) {
	let panel = &mut app.desktop.colab;
	match action {
		Action::End(endpoint) => panel.ending = endpoint,
		Action::Start(kind) if !panel.busy() => {
			let name = shared(|all| {
				let name = free_name(&panel.seen, &all.given);
				all.given.push(name.clone());
				name
			});
			let mut args = vec!["new".to_owned(), format!("--session={name}")];
			args.extend(KINDS[kind].1.iter().map(|&flag| flag.to_owned()));
			panel.opening = Some(Opening { name, kind, since: fmt::now() });
			ask(app, args, None);
		},
		Action::Stop(endpoint) if !panel.busy() => {
			panel.ending = None;
			let machine = match &panel.seen {
				Seen::Account(account) => account.machines.iter().find(|m| m.endpoint == endpoint),
				_ => None,
			};
			let now = fmt::now();
			// Another window may have asked for it already.
			if let Some(machine) = machine
				&& shared(|all| {
					let first = all.closing(&endpoint, now).is_none();
					if first {
						all.stopped.retain(|(at, _)| *at != endpoint);
						all.stopped.push((endpoint.clone(), now));
					}
					first
				}) {
				let args = vec!["stop".to_owned(), format!("--session={}", machine.id())];
				ask(app, args, Some(endpoint));
			}
		},
		Action::Start(_) | Action::Stop(_) => {},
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

/// The worker: tells what it finds every [`EVERY`] while the panel is open
/// and, if this computer has machines, every [`QUIET`] while it is not, until
/// the window is gone.
fn work(asked: &flume::Receiver<Look>, tell: impl Fn(Told) -> bool) {
	let mut look = Look { round: 0, open: false, counts: false };
	let mut known: Vec<Machine> = Vec::new();
	loop {
		// A machine shut down right after its job leaves none, but that job is
		// still to be told of.
		let pending = known
			.iter()
			.any(|machine| machine.jobs.iter().any(|job| job.end.is_none()));
		let heard = if look.open || pending || has_machines() {
			look_at(look, &mut known, &tell)
		} else if look.counts {
			let uses = Some((0, 0.0));
			tell(Told { round: look.round, seen: None, names: Vec::new(), uses, news: Vec::new() })
		} else {
			true
		};
		if !heard {
			return;
		}
		match asked.recv_timeout(if look.open { EVERY } else { QUIET }) {
			Ok(next) => look = asked.try_iter().last().unwrap_or(next),
			Err(flume::RecvTimeoutError::Timeout) => {},
			Err(flume::RecvTimeoutError::Disconnected) => return,
		}
	}
}

/// Whether `colab` keeps a machine started on this computer, without asking
/// anyone: most people have none.
fn has_machines() -> bool {
	stencil_os::user::home()
		.and_then(|home| std::fs::read(home.join(".config/colab-cli/sessions.json")).ok())
		.and_then(|text| serde_json::from_slice::<serde_json::Map<_, _>>(&text).ok())
		.is_some_and(|sessions| !sessions.is_empty())
}

/// Looks once, against the machines `known` from the look before, and tells
/// what it found; false once nobody listens.
fn look_at(look: Look, known: &mut Vec<Machine>, tell: &impl Fn(Told) -> bool) -> bool {
	let show = |seen, names, uses, news| tell(Told { round: look.round, seen, names, uses, news });
	let failed = |seen| !look.open || show(Some(seen), Vec::new(), None, Vec::new());
	let path = crate::agents::login_path();
	let Some(colab) = stencil_os::path::which("colab", &path, None) else {
		return failed(Seen::Missing);
	};
	let sessions = match run(&colab, &path, &["sessions"], PATIENCE) {
		Ok(sessions) => sessions,
		Err(said) => return failed(Seen::Failed(last_words(&said))),
	};
	let (mut status, mut left) = (String::new(), None);
	if look.open {
		// Only the machines this one started, but with what they do.
		status = run(&colab, &path, &["status"], PATIENCE).unwrap_or_default();
	}
	if look.open || look.counts {
		left = run(&colab, &path, &["usage"], PATIENCE)
			.ok()
			.and_then(|usage| units(&usage));
	}
	let mut machines = machines(&sessions, &status);
	for machine in &mut machines {
		let old = known.iter().find(|old| old.endpoint == machine.endpoint);
		if let Some(old) = old {
			(machine.jobs, machine.read) = (old.jobs.clone(), old.read);
		}
	}
	let account = |machines: &[Machine]| {
		Seen::Account(Account { machines: machines.to_vec(), units: left.clone() })
	};
	// The jobs take a download each: the machines show before.
	if look.open && !show(Some(account(&machines)), Vec::new(), None, Vec::new()) {
		return false;
	}
	for machine in &mut machines {
		// It may not answer: what it noted before still holds.
		if let Some(name) = machine.plain_name()
			&& let Some(text) = notes(&colab, &path, name)
		{
			(machine.jobs, machine.read) = (jobs(&text), true);
		}
	}
	let news = news(known, &machines);
	let seen = look.open.then(|| account(&machines));
	let names: Vec<_> = machines
		.iter()
		.filter_map(|machine| Some((machine.name.clone()?, machine.endpoint.clone())))
		.collect();
	let rate = left.as_ref().and_then(|(_, rate)| rate.parse().ok());
	let uses = rate
		.filter(|_| look.counts)
		.map(|rate| (machines.len(), rate));
	// One never read is not known yet, or what it noted long ago would be news
	// once it is.
	machines.retain(|machine| machine.read);
	*known = machines;
	let quiet = seen.is_none() && names.is_empty() && uses.is_none() && news.is_empty();
	quiet || show(seen, names, uses, news)
}

/// What the jobs on machine `name` noted, nothing before the first one;
/// `None` when it doesn't answer.
fn notes(colab: &Path, path: &OsString, name: &str) -> Option<String> {
	let dir = tempfile::tempdir().ok()?;
	let file = dir.path().join("jobs");
	let session = format!("--session={name}");
	let args = ["download", &session, "/content/tern.jobs", file.to_str()?];
	match run(colab, path, &args, NOTES) {
		Ok(_) => std::fs::read_to_string(file).ok(),
		Err(said) => said
			.contains("not found: /content/tern.jobs")
			.then(String::new),
	}
}

/// The jobs in `/content/tern.jobs`: `NAME start TIME` when one begins and
/// `NAME exit CODE TIME` when it ends, in Unix seconds. One begun again before
/// it ended replaces itself.
fn jobs(notes: &str) -> Vec<Job> {
	let mut jobs: Vec<Job> = Vec::new();
	for line in notes.lines() {
		let words: Vec<&str> = line.split_whitespace().collect();
		match words[..] {
			[name, "start", at] => {
				if let Ok(start) = at.parse() {
					jobs.retain(|job| job.name != name || job.end.is_some());
					jobs.push(Job { name: name.to_owned(), start, end: None });
				}
			},
			[name, "exit", code, at] => {
				let open = jobs
					.iter_mut()
					.find(|job| job.name == name && job.end.is_none());
				if let (Some(job), Ok(code), Ok(at)) = (open, code.parse(), at.parse()) {
					job.end = Some((at, code));
				}
			},
			_ => {},
		}
	}
	jobs
}

/// What happened to the jobs between two looks. Nothing is news on a machine
/// seen for the first time: its jobs may have ended long ago.
fn news(before: &[Machine], now: &[Machine]) -> Vec<News> {
	let mut news = Vec::new();
	for old in before {
		let machine = || old.id().to_owned();
		match now.iter().find(|new| new.endpoint == old.endpoint) {
			Some(new) => news.extend(
				new.jobs
					.iter()
					.filter(|job| job.end.is_some() && !old.jobs.contains(job))
					.map(|job| News::Ended { machine: machine(), job: job.clone() }),
			),
			None => {
				news.extend(
					old.jobs
						.iter()
						.filter(|job| job.end.is_none())
						.map(|job| News::Gone {
							machine:  machine(),
							endpoint: old.endpoint.clone(),
							job:      job.clone(),
						}),
				)
			},
		}
	}
	news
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

/// Why a shutdown failed, from what `colab` said: the machine may go on
/// costing.
fn unstopped(said: &str) -> String {
	let words = last_words(said);
	if words.is_empty() {
		tr!("stage.colab.unsure").into_owned()
	} else {
		words
	}
}

/// Why a start failed, from what `colab` said.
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
				jobs:     Vec::new(),
				read:     false,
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
		Seen::Account(a)
			if a.machines.is_empty()
				&& !busy
				&& panel.opening.is_none()
				&& panel.leaving.is_none() =>
		{
			Some(tr!("stage.colab.none"))
		},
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
	let now = fmt::now();
	// `colab` lists a machine before it is ready.
	let opening = panel.opening.as_ref();
	let state = |m: &Machine| match opening {
		Some(new) if m.name.as_ref() == Some(&new.name) => State::Opening(new.since),
		_ => shared(|all| all.closing(&m.endpoint, now)).map_or_else(|| m.state(), State::Closing),
	};
	let mut rows: Vec<(Machine, State)> = machines.iter().map(|m| (m.clone(), state(m))).collect();
	if let Some(new) = opening
		&& account.is_some()
		&& !rows
			.iter()
			.any(|(_, state)| matches!(state, State::Opening(_)))
	{
		let machine = Machine {
			endpoint: String::new(),
			name:     Some(new.name.clone()),
			hardware: KINDS[new.kind].0.to_owned(),
			high_ram: false,
			running:  false,
			jobs:     Vec::new(),
			read:     false,
		};
		rows.push((machine, State::Opening(new.since)));
	}
	let leaving = panel.leaving.as_ref().filter(|left| {
		rows
			.iter()
			.all(|(m, _)| m.endpoint != left.machine.endpoint)
	});
	if let Some(left) = leaving {
		let row = (left.machine.clone(), State::Closing(left.since));
		rows.insert(left.at.min(rows.len()), row);
	}
	let leaves = leaving.map(|left| left.machine.endpoint.as_str());
	let ticks = rows.iter().any(|(_, state)| state.runs());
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
				for (m, state) in &rows, key = m.endpoint.clone() {
					<div class="tn-colab-r" class:gone={leaves == Some(m.endpoint.as_str())} role="listitem">
						<span class={state.class()} aria-hidden="true">
							<span class="tn-colab-u"><span class="tn-colab-d a"/><span class="tn-colab-d b"/></span>
							<span class="tn-colab-u"><span class="tn-colab-d c"/><span class="tn-colab-d a"/></span>
							<span class="tn-colab-u"><span class="tn-colab-d b"/><span class="tn-colab-d c"/></span>
							if matches!(state, State::Working(_)) { <span class="tn-colab-fan"/> }
							if matches!(state, State::Done(_)) { <span class="tn-colab-b"><i:check/></span> }
							if matches!(state, State::Failed(_)) { <span class="tn-colab-b"><i:x/></span> }
						</span>
						<span class="tn-colab-x">
							<span class="tn-colab-l">
								<span class="tn-colab-n">{m.name.clone().unwrap_or_else(|| tr!("stage.colab.unnamed").into_owned())}</span>
								<span class="tn-colab-k">{kind(m)}</span>
							</span>
							if ending == Some(m.endpoint.as_str()) {
								<span class="tn-colab-w">{tr!("stage.colab.ends")}</span>
							} else if m.name.is_some() || state.runs() {
								<span class="tn-colab-w">{state.words(now)}</span>
							}
						</span>
						if ending == Some(m.endpoint.as_str()) {
							<button class="btn sm quiet" on:click={Action::End(None)}>{tr!("stage.colab.keep")}</button>
							<button class="btn sm bad" class:dis={busy} disabled={busy} on:click={Action::Stop(m.endpoint.clone())}>{tr!("stage.colab.shut_down")}</button>
						} else if !matches!(state, State::Opening(_) | State::Closing(_)) {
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
	if ticks && !app.desktop.colab.ticking {
		app.desktop.colab.ticking = true;
		app.ui.after_for(root, 1000., |doc| {
			super::defer(doc, |app| {
				app.desktop.colab.ticking = false;
				sync(app);
			});
		});
	}
}

/// What machine `m` is: `CPU · High RAM`.
fn kind(m: &Machine) -> String {
	let mut out = m.hardware.clone();
	if m.high_ram {
		out.push_str(" · High RAM");
	}
	out
}

/// How long something runs, as a clock: `4:07`, `1:04:07`.
fn clock(secs: i64) -> String {
	// The machine's clock may be ahead.
	let secs = secs.max(0);
	let (hours, minutes, seconds) = (secs / 3600, secs / 60 % 60, secs % 60);
	if hours > 0 {
		format!("{hours}:{minutes:02}:{seconds:02}")
	} else {
		format!("{minutes}:{seconds:02}")
	}
}

/// How long something took, in words.
fn took(secs: i64) -> String {
	let secs = secs.max(0);
	match secs {
		0..60 => tr!("stage.colab.took.seconds", n = secs),
		60..3600 => tr!("stage.colab.took.minutes", n = secs / 60),
		_ => tr!("stage.colab.took.hours", h = secs / 3600, m = secs / 60 % 60),
	}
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

	fn machine(endpoint: &str, notes: &str) -> Machine {
		Machine {
			endpoint: endpoint.into(),
			name:     Some(endpoint.into()),
			hardware: "CPU".into(),
			high_ram: false,
			running:  false,
			jobs:     jobs(notes),
			read:     true,
		}
	}

	#[test]
	fn a_machine_works_until_its_last_job_ended_and_says_how() {
		let state = |notes: &str| machine("m", notes).state();
		assert_eq!(state(""), State::Idle);
		assert_eq!(state("build start 100"), State::Working(Some(100)));
		assert_eq!(state("build start 100\nbuild exit 0 160"), State::Done(60));
		assert_eq!(state("build start 100\nbuild exit 101 160"), State::Failed(60));
		assert_eq!(
			state("build start 100\ntest start 120\ntest exit 1 130"),
			State::Working(Some(100)),
			"one failed, another still works"
		);
		assert_eq!(
			state("build start 100\nbuild exit 1 160\nbuild start 200"),
			State::Working(Some(200)),
			"begun again"
		);
		assert_eq!(
			state("build start 100\nbuild start 150\nbuild exit 0 160"),
			State::Done(10),
			"cut off and begun again"
		);
		assert_eq!(state("build exit 0 160\nhalf a li"), State::Idle);
	}

	#[test]
	fn a_machine_nobody_read_yet_is_not_called_ready() {
		let mut machine = machine("m", "");
		machine.read = false;
		assert_eq!(machine.state(), State::Asking);
		machine.name = None;
		assert_eq!(machine.state(), State::Idle, "it can't be read");
	}

	#[test]
	fn a_machine_shut_down_from_here_closes_then_leaves_from_its_place() {
		let shared = Shared { stopped: vec![("b".into(), 100)], ..Shared::default() };
		assert_eq!(shared.closing("b", 130), Some(100));
		assert_eq!(shared.closing("a", 130), None);
		assert_eq!(shared.closing("b", 100 + LINGERS), None, "it runs on: offered again");
		let [a, b, c] = ["a", "b", "c"].map(|at| machine(at, ""));
		let old = [a.clone(), b, c.clone()];
		let left = Leaving::between(&old, &[a, c], &shared).expect("b left");
		assert_eq!((left.at, left.since, left.machine.id()), (1, 100, "b"));
		assert!(Leaving::between(&old, &old, &shared).is_none(), "still there");
		assert!(Leaving::between(&old, &old[..2], &shared).is_none(), "c went by itself");
	}

	#[test]
	fn a_running_kernel_works_whatever_its_jobs_say() {
		let mut machine = machine("m", "build start 100\nbuild exit 0 160");
		machine.running = true;
		assert_eq!(machine.state(), State::Working(None));
	}

	#[test]
	fn a_jobs_end_is_told_once_and_only_when_seen_to_happen() {
		let open = [machine("m", "build start 100")];
		let ended = [machine("m", "build start 100\nbuild exit 1 160")];
		let job = |machine: &Machine| machine.jobs[0].clone();
		assert_eq!(news(&[], &ended), [], "it may have ended long ago");
		assert_eq!(news(&open, &open), []);
		assert_eq!(news(&open, &ended), [News::Ended {
			machine: "m".into(),
			job:     job(&ended[0]),
		}]);
		assert_eq!(news(&ended, &ended), []);
		assert_eq!(
			news(&[machine("m", "")], &ended).len(),
			1,
			"one that began and ended between two looks"
		);
		let again = [machine("m", "build start 100\nbuild exit 1 160\nbuild start 170")];
		assert_eq!(news(&open, &again).len(), 1, "it failed and was begun again at once");
	}

	#[test]
	fn a_machine_that_goes_with_a_job_on_it_is_told() {
		let open = [machine("m", "build start 100")];
		assert_eq!(news(&open, &[]), [News::Gone {
			machine:  "m".into(),
			endpoint: "m".into(),
			job:      open[0].jobs[0].clone(),
		}]);
		assert_eq!(news(&[machine("m", "build start 100\nbuild exit 0 160")], &[]), []);
	}

	#[test]
	fn a_clock_counts_from_zero_and_grows_hours() {
		assert_eq!([-3, 7, 247, 3847].map(clock), ["0:00", "0:07", "4:07", "1:04:07"]);
	}
}
