//! The Colab panel under the tab bar's button (`styles/colab.css`): the
//! machines the user's Google Colab account runs, what they are and do, the
//! compute units left, and a terminal, the output and Shut down for each.
//!
//! Everything goes through Google's `colab` command line tool, which holds the
//! sign-in: Tern never sees a token. A thread asks it ([`work`]), often while
//! the panel is open and now and then while it is not, if this computer has
//! machines; a start or a shutdown runs to its end either way ([`ask`]).
//! Machines cost units until they are shut down, so shutting one down asks
//! first: what is on it is lost. One that nobody uses is shut down by itself
//! ([`idle`], [`tidy`]).
//!
//! What a job writes to `/content/*.log` is what Output follows, and what it
//! notes in `/content/tern.jobs` ([`jobs`]) is how the panel knows that it
//! works, came out or failed, and for how long. The chat's Colab tick tells
//! agents to do both ([`tern_acpchat`]).

mod idle;

use std::{
	collections::VecDeque,
	ffi::OsString,
	path::{Path, PathBuf},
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

use self::idle::{Cpu, Due, Own, Rest};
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

/// The times a machine may rest that the panel offers, in minutes; 0: as long
/// as it likes. Settings takes any other.
const RESTS: [u32; 5] = [15, 30, 60, 120, 0];
/// How many machines one click may start.
const MOST: usize = 3;
/// How often logs that cannot be fetched keep a machine from its shutdown.
const TRIES: u8 = 3;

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
	/// The machines to start after it: their names and places in [`KINDS`].
	queue:   VecDeque<(String, usize)>,
	/// The machine that was shut down, whose row folds where it was.
	leaving: Option<Leaving>,
	/// The machine whose times to rest are open; empty: those of all.
	rests:   Option<String>,
	/// What the form starts: a place in [`KINDS`], how many more than one, and
	/// how long they may rest if not as long as the others.
	pick:    usize,
	more:    usize,
	rest:    Option<u32>,
	/// The GPUs show.
	gpus:    bool,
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
	/// How long the machines that can be read have not been used, by endpoint.
	rests:   Vec<(String, Rest)>,
	/// What the user set for single machines, once it was read.
	own:     Option<Own>,
}

impl Shared {
	fn own(&mut self) -> &mut Own {
		self.own.get_or_insert_with(Own::load)
	}

	fn rest(&mut self, endpoint: &str) -> Option<&mut Rest> {
		self
			.rests
			.iter_mut()
			.find(|(at, _)| at == endpoint)
			.map(|(_, rest)| rest)
	}

	/// Takes the shutdown of the machine at `endpoint` on; false when it is
	/// under way.
	fn stop(&mut self, endpoint: &str, now: i64) -> bool {
		let first = self.closing(endpoint, now).is_none();
		if first {
			self.go_on(endpoint);
			self.stopped.push((endpoint.to_owned(), now));
		}
		first
	}

	/// The machine at `endpoint` runs on after all.
	fn go_on(&mut self, endpoint: &str) {
		self.stopped.retain(|(at, _)| at != endpoint);
	}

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
	/// What it has to do, if it told.
	load:     Option<Load>,
}

/// What a machine has to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Load {
	/// Of all its processors.
	percent: u64,
	/// Enough of them for work, whether anything noted a job or not.
	busy:    bool,
	/// The gigabytes of memory in use, and all.
	memory:  Option<(u64, u64)>,
}

/// A job on a machine, as it noted itself in `/content/tern.jobs`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Job {
	name:  String,
	/// When it began, or came to wait for its turn, in the machine's Unix
	/// seconds.
	start: i64,
	/// It waits until the machine has room.
	waits: bool,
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
		// Those that wait came later than the one they wait for.
		if let Some(first) = open.min_by_key(|job| (job.waits, job.start)) {
			return State::Working(Some(first.start));
		}
		if self.running || self.load.is_some_and(|load| load.busy) {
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

	/// How busy it is: `CPU 98% · 12 of 51 GB · 2 jobs · 1 waiting`.
	fn load(&self) -> String {
		let mut out = String::new();
		let mut add = |part: &str| {
			out.push_str(" · ");
			out.push_str(part);
		};
		if let Some(load) = self.load {
			add(&format!("CPU {}%", load.percent));
			if let Some((used, all)) = load.memory {
				add(&tr!("stage.colab.memory", used = used, all = all));
			}
		}
		let open = || self.jobs.iter().filter(|job| job.end.is_none());
		let waits = open().filter(|job| job.waits).count();
		let runs = open().count() - waits;
		if runs > 1 {
			add(&tr!("stage.colab.jobs", n = runs));
		}
		if waits > 0 {
			add(&tr!("stage.colab.waiting", n = waits));
		}
		out
	}
}

/// A kind of machine the panel starts.
struct Kind {
	name:  &'static str,
	/// `colab new`'s flags.
	flags: &'static [&'static str],
	/// Processors, gigabytes of memory and units an hour, of the ones shown
	/// first.
	specs: Option<(u32, u32, &'static str)>,
}

const KINDS: [Kind; 6] = [
	Kind { name: "CPU", flags: &[], specs: Some((2, 13, "0.08")) },
	Kind { name: "CPU · High RAM", flags: &["--high-mem"], specs: Some((8, 51, "0.26")) },
	Kind { name: "GPU T4", flags: &["--gpu", "T4"], specs: None },
	Kind { name: "GPU L4", flags: &["--gpu", "L4"], specs: None },
	Kind { name: "GPU A100", flags: &["--gpu", "A100"], specs: None },
	Kind { name: "GPU H100", flags: &["--gpu", "H100"], specs: None },
];

/// What the panel's controls do.
#[derive(Clone)]
enum Action {
	/// Starts what the form says.
	Start,
	/// Picks a place in [`KINDS`].
	Pick(usize),
	/// So many machines more than one.
	More(usize),
	/// Shows or hides the GPUs.
	Gpus,
	/// How long the machines to start may rest; `None`: as long as the others.
	Rest(Option<u32>),
	/// Opens or closes the times machine `.0` may rest; empty: all.
	Rests(String),
	/// How long machine `.0` may rest.
	Own(String, Option<u32>),
	/// How long the others may.
	Usual(u32),
	/// The machine at this endpoint is still needed.
	Keep(String),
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
			tidy(app, &told.names);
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
	if !shared(|all| all.stop(&endpoint, now)) {
		return;
	}
	let undo = move || shared(|all| all.go_on(&endpoint));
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

/// How long machine `name` may rest when the others may for `usual` minutes; 0:
/// as long as it likes.
fn allowed(all: &mut Shared, name: &str, usual: u32) -> u32 {
	all.own().of(name).unwrap_or(usual)
}

/// Warns of the machines among `names` that nobody has used for long, and shuts
/// down those the user let go. Each has its endpoint with it.
fn tidy(app: &mut Tern, names: &[(String, String)]) {
	let now = fmt::now();
	let usual = app.session.settings.agents.colab_idle_minutes;
	for (name, endpoint) in names {
		let due = shared(|all| {
			let minutes = allowed(all, name, usual);
			if minutes == 0 || all.closing(endpoint, now).is_some() {
				return None;
			}
			let rest = all.rest(endpoint).filter(|rest| rest.fresh(now))?;
			let due = rest.due(minutes, now);
			if due == Due::Warning {
				rest.warned = Some(now);
			}
			Some((due, now - rest.since))
		});
		match due {
			Some((Due::Warning, rested)) => warn(app, name, endpoint, rested),
			Some((Due::End, rested)) => retire(app, name.clone(), endpoint.clone(), rested),
			_ => {},
		}
	}
	mark(app);
}

/// Marks the tab bar's button while a machine is about to be shut down.
fn mark(app: &mut Tern) {
	let now = fmt::now();
	let usual = app.session.settings.agents.colab_idle_minutes;
	let Some(button) = app.desktop.colab.button else {
		return;
	};
	let Seen::Account(account) = &app.desktop.colab.seen else {
		// It never opened: the warnings alone say.
		let any = shared(|all| all.rests.iter().any(|(_, rest)| rest.warned.is_some()));
		app.ui.toggle_class(button, "tn-team-waits", any);
		return;
	};
	let any = shared(|all| {
		account.machines.iter().any(|m| {
			let Some(name) = m.plain_name() else {
				return false;
			};
			allowed(all, name, usual) > 0
				&& all.closing(&m.endpoint, now).is_none()
				&& all
					.rest(&m.endpoint)
					.is_some_and(|rest| rest.warned.is_some())
		})
	});
	app.ui.toggle_class(button, "tn-team-waits", any);
}

/// Tells the user that machine `name` is about to be shut down, with a way to
/// keep it.
fn warn(app: &mut Tern, name: &str, endpoint: &str, rested: i64) {
	let text = tr!("stage.colab.idle.warn", machine = name);
	let sub = tr!("stage.colab.idle.warn_why", time = took(rested));
	if super::notices::post_for_colab(app, &format!("idle:{endpoint}"), &text, &sub) {
		return;
	}
	let label = tr!("stage.colab.idle.keep");
	let endpoint = endpoint.to_owned();
	stencil_kit::toast_action(
		&mut app.ui,
		ToastLevel::Warning,
		&text,
		&sub,
		&label,
		"",
		move |doc| {
			let endpoint = endpoint.clone();
			super::defer(doc, move |app| act(app, Action::Keep(endpoint)));
		},
	);
}

/// What came of shutting down a machine nobody used.
enum Retired {
	/// It is gone; its logs are in this folder, if it had any.
	Gone(Option<PathBuf>),
	/// Somebody began to use it.
	Used,
	/// It runs on.
	Failed(String),
}

/// Fetches the logs of machine `name` at `endpoint`, which nobody has used for
/// `rested` seconds, and shuts it down.
fn retire(app: &mut Tern, name: String, endpoint: String, rested: i64) {
	if !shared(|all| all.stop(&endpoint, fmt::now())) {
		return;
	}
	let (tx, rx) = flume::bounded::<Retired>(1);
	let owner = app.ui.body();
	let (machine, at) = (name.clone(), endpoint.clone());
	let wake = app.ui.receive(owner, rx, move |doc, done| {
		let (machine, at) = (machine.clone(), at.clone());
		super::defer(doc, move |app| {
			let id = format!("idle:{at}");
			match done {
				Retired::Gone(logs) => {
					let text = tr!("stage.colab.idle.gone", machine = machine.as_str());
					let time = took(rested);
					let sub = match logs {
						Some(dir) => {
							let dir = dir.display().to_string();
							tr!("stage.colab.idle.gone_logs", time = time, folder = dir.as_str())
						},
						None => tr!("stage.colab.idle.gone_why", time = time),
					};
					tell(app, &id, ToastLevel::Info, text, sub);
				},
				Retired::Used => shared(|all| all.go_on(&at)),
				Retired::Failed(why) => {
					tracing::warn!(machine, why, "cannot shut an unused Colab machine down");
					shared(|all| all.go_on(&at));
				},
			}
			let panel = &app.desktop.colab;
			look_as(panel, panel.popover.is_some());
			mark(app);
			sync(app);
		});
	});
	stencil_thread::pool(stencil_thread::Qos::Utility).spawn(move || {
		drop(tx.send(retired(&name, &endpoint)));
		wake.wake();
	});
}

/// Does what [`retire`] says, unless the machine is used again.
fn retired(name: &str, endpoint: &str) -> Retired {
	let path = crate::agents::login_path();
	let Some(colab) = stencil_os::path::which("colab", &path, None) else {
		return Retired::Failed(String::from("no colab"));
	};
	let working = || notes(&colab, &path, name).map(|text| works(&jobs(&text)));
	// The last look may be a minute old.
	let stat = fetch(&colab, &path, name, "/proc/stat", NOTES);
	let (Some(busy), Ok(Some(stat))) = (working(), stat) else {
		return Retired::Failed(String::from("it doesn't answer"));
	};
	let used = shared(|all| {
		let rest = all.rest(endpoint)?;
		let since = rest.since;
		rest.look(Cpu::read(&stat)?, busy, fmt::now());
		Some(rest.since != since)
	});
	if used != Some(false) {
		return Retired::Used;
	}
	let logs = match save_logs(&colab, &path, name) {
		Ok(logs) => logs,
		Err(why) => {
			let gives_up = shared(|all| {
				all.rest(endpoint).is_none_or(|rest| {
					rest.failed += 1;
					rest.failed >= TRIES
				})
			});
			if !gives_up {
				return Retired::Failed(why);
			}
			tracing::warn!(name, why, "an unused Colab machine goes without its logs");
			None
		},
	};
	// Fetching took a while, and the user may have kept it meanwhile.
	let kept = shared(|all| all.rest(endpoint).is_none_or(|rest| rest.warned.is_none()));
	if kept || working() != Some(false) {
		return Retired::Used;
	}
	match run(&colab, &path, &["stop", &format!("--session={name}")], SLOW) {
		Ok(_) => Retired::Gone(logs),
		Err(said) => Retired::Failed(unstopped(&said)),
	}
}

/// Fetches `/content/*.log` and the jobs' notes from machine `name` into a new
/// folder, which it returns if there was any log.
fn save_logs(colab: &Path, path: &OsString, name: &str) -> Result<Option<PathBuf>, String> {
	let session = format!("--session={name}");
	let listed = run(colab, path, &["ls", &session, "/content"], PATIENCE)?;
	let logs = logs(&listed);
	if logs.is_empty() {
		return Ok(None);
	}
	let dir = crate::daemon::state_dir()
		.ok_or("no folder for logs")?
		.join("colab-logs")
		.join(format!("{name}-{}", fmt::now()));
	std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
	for log in logs.into_iter().chain(["tern.jobs"]) {
		if let Some(text) = fetch(colab, path, name, &format!("/content/{log}"), SLOW)? {
			std::fs::write(dir.join(log), text).map_err(|e| e.to_string())?;
		}
	}
	Ok(Some(dir))
}

/// The logs in what `colab ls` listed, a name a line. Machines are not trusted
/// with paths on this computer.
fn logs(listed: &str) -> Vec<&str> {
	let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
	listed
		.lines()
		.map(str::trim)
		.filter(|name| {
			name
				.strip_suffix(".log")
				.is_some_and(|stem| !stem.is_empty())
		})
		.filter(|name| !name.starts_with(['.', '-']) && name.chars().all(plain))
		.collect()
}

/// Whether any of `jobs` has not ended.
fn works(jobs: &[Job]) -> bool {
	jobs.iter().any(|job| job.end.is_none())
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
	if !app.desktop.colab.busy() {
		launch(app, args, stops);
	}
}

/// Starts the next machine of the queue, if any.
fn next(app: &mut Tern) {
	let panel = &mut app.desktop.colab;
	let Some((name, kind)) = panel.queue.pop_front() else {
		return;
	};
	let mut args = vec!["new".to_owned(), format!("--session={name}")];
	args.extend(KINDS[kind].flags.iter().map(|&flag| flag.to_owned()));
	panel.opening = Some(Opening { name, kind, since: fmt::now() });
	launch(app, args, None);
}

/// [`ask`], also while the machines shown are from before the last one ended.
fn launch(app: &mut Tern, args: Vec<String>, stops: Option<String>) {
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
				shared(|all| all.go_on(&endpoint));
			}
			look_as(panel, open);
			if !open && let Some(error) = panel.error.clone() {
				tell(app, "ask", ToastLevel::Error, "Colab".to_owned(), error);
			}
			if app.desktop.colab.error.is_some() {
				// The others would be refused for the same reason.
				app.desktop.colab.queue.clear();
			}
			next(app);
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
			shared(|all| all.go_on(&endpoint));
		}
	}
}

fn closed(app: &mut Tern) {
	let panel = &mut app.desktop.colab;
	panel.ending = None;
	panel.rests = None;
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
		Action::Start if !panel.busy() => {
			let Some(root) = panel.popover.as_ref().map(|popover| popover.root) else {
				return;
			};
			let field = app.ui.query_all_in(root, ".tn-colab-in").ok();
			let field = field.and_then(|fields| fields.first().copied());
			let wish = field
				.map_or("", |field| app.ui.input_value(field))
				.to_owned();
			let (rest, kind) = (panel.rest.take(), panel.pick);
			let names = shared(|all| {
				let names = free_names(&panel.seen, &all.given, &wish, panel.more + 1);
				for name in &names {
					all.given.push(name.clone());
					if rest.is_some() {
						all.own().set(name, rest);
					}
				}
				names
			});
			panel.queue = names.into_iter().map(|name| (name, kind)).collect();
			panel.more = 0;
			if let Some(field) = field {
				app.ui.set_input_value(field, "");
			}
			next(app);
		},
		Action::Pick(kind) => {
			panel.pick = kind;
			// An account runs one.
			if KINDS[kind].specs.is_none() {
				panel.more = 0;
			}
		},
		Action::More(more) => panel.more = more,
		Action::Gpus => {
			panel.gpus = !panel.gpus;
			if !panel.gpus && KINDS[panel.pick].specs.is_none() {
				panel.pick = 0;
			}
		},
		Action::Rest(minutes) => panel.rest = minutes,
		Action::Rests(name) => {
			panel.rests = Some(name).filter(|name| panel.rests.as_ref() != Some(name));
		},
		Action::Own(name, minutes) => {
			shared(|all| all.own().set(&name, minutes));
			panel.rests = None;
			mark(app);
		},
		Action::Usual(minutes) => {
			panel.rests = None;
			app.session.settings.agents.colab_idle_minutes = minutes;
			app.session.save_settings();
			mark(app);
		},
		Action::Keep(endpoint) => {
			shared(|all| {
				if let Some(rest) = all.rest(&endpoint) {
					rest.again(fmt::now());
				}
			});
			mark(app);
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
				&& shared(|all| all.stop(&endpoint, now))
			{
				let args = vec!["stop".to_owned(), format!("--session={}", machine.id())];
				ask(app, args, Some(endpoint));
			}
		},
		Action::Start | Action::Stop(_) => {},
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

/// Names for `count` machines that none has and that were not `given` to one
/// before: `wish`, `wish-2`, … as far as `wish` can be a name, else `tern-1`,
/// `tern-2`, ….
fn free_names(seen: &Seen, given: &[String], wish: &str, count: usize) -> Vec<String> {
	let machines = match seen {
		Seen::Account(account) => &account.machines[..],
		_ => &[],
	};
	let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
	let wish: String = wish
		.trim()
		.chars()
		.map(|c| if plain(c) { c } else { '-' })
		.collect();
	let wish = wish.trim_matches(['-', '.']);
	(1..)
		.map(|n| match (wish, n) {
			("", n) => format!("tern-{n}"),
			(wish, 1) => wish.to_owned(),
			(wish, n) => format!("{wish}-{n}"),
		})
		.filter(|name| !given.contains(name) && machines.iter().all(|m| m.id() != name))
		.take(count)
		.collect()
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
	// Only the machines this one started, but with what they do.
	let status = run(&colab, &path, &["status"], PATIENCE).unwrap_or_default();
	let mut left = None;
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
			machine.load = old.load;
		}
	}
	let account = |machines: &[Machine]| {
		Seen::Account(Account { machines: machines.to_vec(), units: left.clone() })
	};
	// The jobs take a download each: the machines show before.
	if look.open && !show(Some(account(&machines)), Vec::new(), None, Vec::new()) {
		return false;
	}
	shared(|all| {
		all.rests
			.retain(|(at, _)| machines.iter().any(|m| m.endpoint == *at));
		// One being started is not listed yet.
		let given = std::mem::take(&mut all.given);
		all.own()
			.prune(|name| given.iter().any(|g| g == name) || machines.iter().any(|m| m.id() == name));
		all.given = given;
	});
	for machine in &mut machines {
		let Some(name) = machine.plain_name().map(str::to_owned) else {
			continue;
		};
		// It may not answer: what it noted before still holds.
		if let Some(text) = notes(&colab, &path, &name) {
			(machine.jobs, machine.read) = (jobs(&text), true);
		}
		let read = |file| fetch(&colab, &path, &name, file, NOTES).ok().flatten();
		let Some(cpu) = read("/proc/stat").and_then(|stat| Cpu::read(&stat)) else {
			continue;
		};
		// Nobody looks at it while the panel is closed.
		let memory = look.open.then(|| read("/proc/meminfo")).flatten();
		let works = machine.running || !machine.read || works(&machine.jobs);
		let now = fmt::now();
		let (used, busy) = shared(|all| {
			if let Some(rest) = all.rest(&machine.endpoint) {
				rest.look(cpu, works, now);
				(rest.used, rest.busy())
			} else {
				all.rests
					.push((machine.endpoint.clone(), Rest::new(cpu, now)));
				(0, false)
			}
		});
		machine.load = Some(Load {
			percent: (used / cpu.cores).min(100),
			busy,
			memory: memory.and_then(|text| idle::memory(&text)),
		});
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
	let text = fetch(colab, path, name, "/content/tern.jobs", NOTES).ok()?;
	Some(text.unwrap_or_default())
}

/// What is in `file` on machine `name`; `None` when it has no such file.
fn fetch(
	colab: &Path,
	path: &OsString,
	name: &str,
	file: &str,
	patience: Duration,
) -> Result<Option<String>, String> {
	let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
	let to = dir.path().join("file");
	let session = format!("--session={name}");
	let args = ["download", &session, file, to.to_str().ok_or("no path")?];
	match run(colab, path, &args, patience) {
		Ok(_) => {
			let bytes = std::fs::read(to).map_err(|e| e.to_string())?;
			Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
		},
		Err(said) if said.contains(&format!("not found: {file}")) => Ok(None),
		Err(said) => Err(last_words(&said)),
	}
}

/// The jobs in `/content/tern.jobs`: `NAME wait TIME` when one comes to wait
/// for its turn, `NAME start TIME` when it begins and
/// `NAME exit CODE TIME` when it ends, in Unix seconds. One begun again before
/// it ended replaces itself.
fn jobs(notes: &str) -> Vec<Job> {
	let mut jobs: Vec<Job> = Vec::new();
	for line in notes.lines() {
		let words: Vec<&str> = line.split_whitespace().collect();
		match words[..] {
			[name, step @ ("wait" | "start"), at] => {
				if let Ok(start) = at.parse() {
					jobs.retain(|job| job.name != name || job.end.is_some());
					jobs.push(Job { name: name.to_owned(), start, waits: step == "wait", end: None });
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
				load:     None,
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
			hardware: KINDS[new.kind].name.to_owned(),
			high_ram: false,
			running:  false,
			jobs:     Vec::new(),
			read:     false,
			load:     None,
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
	let usual = app.session.settings.agents.colab_idle_minutes;
	// How long each may rest, and when it is shut down for it and warned of.
	let rest_of = |m: &Machine, state: State| {
		let name = m.plain_name()?;
		if matches!(state, State::Opening(_) | State::Closing(_)) {
			return None;
		}
		shared(|all| {
			let (own, minutes) = (all.own().of(name), allowed(all, name, usual));
			let rest = all.rest(&m.endpoint).copied();
			Some(RowRest { name: name.to_owned(), own, minutes, rest })
		})
	};
	let rows: Vec<Row> = rows
		.into_iter()
		.map(|(machine, state)| Row { rest: rest_of(&machine, state), machine, state })
		.collect();
	let form = panel.queue.len();
	let free = shared(|all| free_names(seen, &all.given, "", 1)).concat();
	let (pick, more, rest, gpus) = (panel.pick, panel.more, panel.rest, panel.gpus);
	let open = panel.rests.as_deref();
	let leaves = leaving.map(|left| left.machine.endpoint.as_str());
	let ticks = rows.iter().any(|row| row.state.runs() || row.warned());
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
				for row in &rows, key = row.machine.endpoint.clone() {
					<div class="tn-colab-m" role="listitem">
						<div class="tn-colab-r" class:gone={leaves == Some(row.machine.endpoint.as_str())}>
							<span class={row.state.class()} aria-hidden="true">
								<span class="tn-colab-u"><span class="tn-colab-d a"/><span class="tn-colab-d b"/></span>
								<span class="tn-colab-u"><span class="tn-colab-d c"/><span class="tn-colab-d a"/></span>
								<span class="tn-colab-u"><span class="tn-colab-d b"/><span class="tn-colab-d c"/></span>
								if matches!(row.state, State::Working(_)) { <span class="tn-colab-fan"/> }
								if matches!(row.state, State::Done(_)) { <span class="tn-colab-b"><i:check/></span> }
								if matches!(row.state, State::Failed(_)) { <span class="tn-colab-b"><i:x/></span> }
							</span>
							<span class="tn-colab-x">
								<span class="tn-colab-l">
									<span class="tn-colab-n">{row.machine.name.clone().unwrap_or_else(|| tr!("stage.colab.unnamed").into_owned())}</span>
									<span class="tn-colab-k">{kind(&row.machine)}</span>
								</span>
								if ending == Some(row.machine.endpoint.as_str()) {
									<span class="tn-colab-w">{tr!("stage.colab.ends")}</span>
								} else if row.machine.name.is_some() || row.state.runs() {
									<span class="tn-colab-w">{row.words(now)}</span>
									if let Some(words) = row.rests(now) {
										<span class="tn-colab-w" class:warn={row.warned()}>{words}</span>
									}
								}
							</span>
							if ending == Some(row.machine.endpoint.as_str()) {
								<button class="btn sm quiet" on:click={Action::End(None)}>{tr!("stage.colab.keep")}</button>
								<button class="btn sm bad" class:dis={busy} disabled={busy} on:click={Action::Stop(row.machine.endpoint.clone())}>{tr!("stage.colab.shut_down")}</button>
							} else if !matches!(row.state, State::Opening(_) | State::Closing(_)) {
								if row.warned() {
									<button class="btn sm" on:click={Action::Keep(row.machine.endpoint.clone())}>{tr!("stage.colab.idle.keep")}</button>
								} else if let Some(name) = row.machine.plain_name() {
									<button class="btn sm" on:click={Action::Tab(output_of(name))}>{tr!("stage.colab.output")}</button>
									<button class="btn sm" on:click={Action::Tab(terminal_on(name))}>{tr!("stage.colab.terminal")}</button>
								}
								if let Some(rest) = &row.rest {
									<button class="icon-btn" title={tr!("stage.colab.idle.title")} aria-label={tr!("stage.colab.idle.title")}
										aria-expanded={if open == Some(rest.name.as_str()) { "true" } else { "false" }}
										on:click={Action::Rests(rest.name.clone())}><i:clock/></button>
								}
								<button class="icon-btn" title={tr!("stage.colab.shut_down")} aria-label={tr!("stage.colab.shut_down")}
									disabled={busy} on:click={Action::End(Some(row.machine.endpoint.clone()))}><i:power/></button>
							}
						</div>
						if let Some(rest) = row.rest.as_ref().filter(|rest| open == Some(rest.name.as_str())) {
							<div class="tn-colab-f in" role="group" aria-label={tr!("stage.colab.idle.title")}>
								<span class="tn-colab-q">{tr!("stage.colab.idle.title")}</span>
								<span class="tn-colab-o">
									for (i, minutes) in choices(rest.own, usual).into_iter().enumerate(), key = i {
										<button class="tn-colab-p" aria-pressed={pressed(minutes == rest.own)}
											on:click={Action::Own(rest.name.clone(), minutes)}>{choice(minutes, usual)}</button>
									}
								</span>
							</div>
						}
					</div>
				}
			</div>
			if account.is_some() {
				<div class="tn-colab-f">
					<span class="tn-colab-q">{tr!("stage.colab.idle.all")}</span>
					<button class="btn sm" aria-expanded={if open == Some("") { "true" } else { "false" }}
						on:click={Action::Rests(String::new())}>{span(usual)}</button>
				</div>
				if open == Some("") {
					<div class="tn-colab-f in" role="group" aria-label={tr!("stage.colab.idle.all")}>
						<span class="tn-colab-o">
							for (i, minutes) in times(usual).into_iter().enumerate(), key = i {
								<button class="tn-colab-p" aria-pressed={pressed(minutes == usual)}
									on:click={Action::Usual(minutes)}>{span(minutes)}</button>
							}
						</span>
					</div>
				}
				<div class="tn-colab-new" role="group" aria-label={tr!("stage.colab.start")}>
					<h3 class="tn-colab-h3">{tr!("stage.colab.start")}</h3>
					<div class="tn-colab-kinds">
						for (i, kind) in KINDS.iter().enumerate().filter(|(_, kind)| kind.specs.is_some()), key = i {
							<button class="tn-colab-kind" aria-pressed={pressed(i == pick)} on:click={Action::Pick(i)}>
								<span class="tn-colab-n">{kind.name}</span>
								if let Some((cores, memory, rate)) = kind.specs {
									<span class="tn-colab-w">{tr!("stage.colab.specs", cores = cores, memory = memory)}</span>
									<span class="tn-colab-w">{tr!("stage.colab.rate", rate = rate)}</span>
								}
							</button>
						}
					</div>
					if gpus {
						<div class="tn-colab-f">
							<span class="tn-colab-q">"GPU"</span>
							<span class="tn-colab-o">
								for (i, kind) in KINDS.iter().enumerate().filter(|(_, kind)| kind.specs.is_none()), key = i {
									<button class="tn-colab-p" aria-pressed={pressed(i == pick)}
										on:click={Action::Pick(i)}>{kind.name.trim_start_matches("GPU ")}</button>
								}
							</span>
						</div>
					}
					<div class="tn-colab-f">
						<span class="tn-colab-q">{tr!("stage.colab.name")}</span>
						<input class="tn-colab-in" autocomplete="off" spellcheck="false" placeholder={free.as_str()} aria-label={tr!("stage.colab.name")}/>
					</div>
					if KINDS[pick].specs.is_some() {
						<div class="tn-colab-f">
							<span class="tn-colab-q">{tr!("stage.colab.count")}</span>
							<span class="tn-colab-o">
								for i in 0..MOST, key = i {
									<button class="tn-colab-p" aria-pressed={pressed(i == more)} on:click={Action::More(i)}>{(i + 1).to_string()}</button>
								}
							</span>
						</div>
					}
					<div class="tn-colab-f">
						<span class="tn-colab-q">{tr!("stage.colab.idle.title")}</span>
						<span class="tn-colab-o">
							for (i, minutes) in choices(rest, usual).into_iter().enumerate(), key = i {
								<button class="tn-colab-p" aria-pressed={pressed(minutes == rest)}
									on:click={Action::Rest(minutes)}>{choice(minutes, usual)}</button>
							}
						</span>
					</div>
					<div class="tn-colab-a">
						<button class="btn quiet" aria-expanded={if gpus { "true" } else { "false" }} on:click={Action::Gpus}>
							{if gpus { tr!("stage.colab.no_gpus") } else { tr!("stage.colab.gpus") }}</button>
						<button class="btn accent" class:dis={busy} disabled={busy} on:click={Action::Start}>
							{if busy && form > 0 {
								tr!("stage.colab.busy_more", n = form)
							} else if busy {
								tr!("stage.colab.busy").into_owned()
							} else if more > 0 {
								tr!("stage.colab.go_many", n = more + 1)
							} else {
								tr!("stage.colab.go").into_owned()
							}}</button>
					</div>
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

/// A machine's row.
struct Row {
	machine: Machine,
	state:   State,
	/// `None` for one that cannot be read, or that starts or ends.
	rest:    Option<RowRest>,
}

/// How long a machine may rest and has rested.
struct RowRest {
	name:    String,
	/// What the user set for it alone.
	own:     Option<u32>,
	/// What holds for it.
	minutes: u32,
	rest:    Option<Rest>,
}

impl Row {
	/// It is about to be shut down.
	fn warned(&self) -> bool {
		self
			.rest
			.as_ref()
			.is_some_and(|of| of.minutes > 0 && of.rest.is_some_and(|rest| rest.warned.is_some()))
	}

	/// What it does.
	fn words(&self, now: i64) -> String {
		let mut out = self.state.words(now);
		if self.rest.is_some() {
			out.push_str(&self.machine.load());
		}
		out
	}

	/// When it is shut down, unless it works.
	fn rests(&self, now: i64) -> Option<String> {
		let of = self.rest.as_ref()?;
		if matches!(self.state, State::Working(_) | State::Asking) {
			return None;
		}
		if of.minutes == 0 {
			return Some(tr!("stage.colab.idle.stays").into_owned());
		}
		let rest = of.rest?;
		let left = (rest.ends(of.minutes, now) - now).max(0);
		Some(if self.warned() {
			tr!("stage.colab.idle.ends", time = clock(left))
		} else {
			// A part of a minute is one to go.
			tr!("stage.colab.idle.rests", time = took(left + 59))
		})
	}
}

const fn pressed(on: bool) -> &'static str {
	if on { "true" } else { "false" }
}

/// The times on offer, with `chosen` among them.
fn times(chosen: u32) -> Vec<u32> {
	let mut times = RESTS.to_vec();
	if !times.contains(&chosen) {
		times.push(chosen);
		times.sort_unstable_by_key(|&minutes| if minutes == 0 { u32::MAX } else { minutes });
	}
	times
}

/// The times on offer for a single machine, first of all what the others have.
fn choices(own: Option<u32>, usual: u32) -> Vec<Option<u32>> {
	let times = times(own.unwrap_or(usual));
	std::iter::once(None)
		.chain(times.into_iter().map(Some))
		.collect()
}

fn choice(minutes: Option<u32>, usual: u32) -> String {
	minutes.map_or_else(|| tr!("stage.colab.idle.usual", time = span(usual)), span)
}

/// A time to rest, in words.
fn span(minutes: u32) -> String {
	match minutes {
		0 => tr!("stage.colab.idle.never").into_owned(),
		n if n % 60 == 0 => tr!("stage.colab.idle.hours", n = n / 60),
		n => tr!("stage.colab.took.minutes", n = n),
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
		let names = |seen, given: &[String], wish, count| free_names(seen, given, wish, count);
		assert_eq!(names(&seen, &[], "", 1), ["tern-2"]);
		assert_eq!(names(&seen, &["tern-2".into()], "", 1), ["tern-3"], "one may still be starting");
		assert_eq!(names(&Seen::Nothing, &[], "", 2), ["tern-1", "tern-2"]);
		assert_eq!(names(&seen, &[], " web build ", 2), ["web-build", "web-build-2"]);
		assert_eq!(names(&seen, &[], "--gpu", 1), ["gpu"], "not taken for a flag");
		assert_eq!(names(&seen, &[], "งาน", 1), ["tern-2"], "`colab` takes plain names");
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
			load:     None,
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
	fn a_job_that_waits_keeps_its_machine_and_shows_as_waiting() {
		let machine = machine("m", "a start 10\nb wait 5\nc wait 20\nd wait 21\nd exit 143 22\n");
		assert_eq!(machine.state(), State::Working(Some(10)));
		assert!(works(&machine.jobs));
		assert!(machine.load().contains('2'), "{}", machine.load());
		assert!(!works(&jobs("a wait 1\na start 2\na exit 0 3\n")));
	}

	#[test]
	fn a_machine_that_works_without_a_note_is_not_called_ready() {
		let mut machine = machine("m", "a start 10\na exit 0 20\n");
		machine.load = Some(Load { percent: 90, busy: true, memory: None });
		assert_eq!(machine.state(), State::Working(None));
	}

	#[test]
	fn only_plain_logs_come_to_this_computer() {
		let listed = "build.log\n../x.log\n.log\n-s.log\na b.log\ntern.jobs\nout/\nt-1.log\n";
		assert_eq!(logs(listed), ["build.log", "t-1.log"]);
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
