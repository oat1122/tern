//! The panel of the problems agents found in the project of the focused block
//! and left for later ([`crate::problems`], `styles/problems.css`), under the
//! tab bar's button.
//!
//! The button shows only while the project has open ones, with their number. A
//! thread reads the projects' files and watches them ([`work`]), so that what
//! an agent reports, in this window or anywhere else, comes up at once and a
//! toast says so. The problems are in files of this machine: a block on
//! another host has none to show.

use std::{
	path::{Path, PathBuf},
	time::Duration,
};

use parking_lot::Mutex;
use stencil_i18n::tr;
use stencil_kit::{
	Popover, PopoverAnchor, PopoverDismiss, PopoverFocus, PopoverHandle, ToastLevel,
};
use stencil_ui::{NodeId, Sheet, placement::Side, sheet, top_layer::KeyScope, ui};
use tern_icons::Icon;

use super::{
	Tern,
	reactive::{self, Change, Phase, Reaction},
};
use crate::{
	problems::{self, Problem, Severity, Store},
	session::{
		Pane,
		hosts::{host_of, on_this_machine},
	},
	settings::AgentPlacement,
};

const SHEET: Sheet = sheet!("../../styles/problems.css");
/// The panel's sheet host.
const HOST: &str = "tn-problems";
/// How long changes of the files gather before they are read.
const LATENCY: Duration = Duration::from_millis(200);

/// The panel's state.
#[derive(Default)]
pub struct Panel {
	/// The tab bar's button, and the count on it.
	button:  Option<(NodeId, NodeId)>,
	popover: Option<PopoverHandle>,
	/// The panel hangs from the button, which must not go while it is open.
	hangs:   bool,
	/// Tells the worker what to do, once it runs.
	asks:    Option<flume::Sender<Ask>>,
	/// The folder the worker was last asked to show the problems of, and those
	/// of all blocks it was asked to follow.
	dir:     Option<PathBuf>,
	dirs:    Vec<PathBuf>,
	/// What it found there; `None` until it did.
	found:   Option<Told>,
	/// The problems whose rows show all of them.
	opened:  Vec<u32>,
	/// The agents started from here: the file and number of the problem each
	/// is to fix, and its block.
	fixers:  Vec<(PathBuf, u32, u64)>,
}

/// What the worker is asked for.
enum Ask {
	/// To show the project of the first folder from now on, and to follow those
	/// of all the others too.
	Look(Option<PathBuf>, Vec<PathBuf>),
	Reopen(Store, u32),
	Remove(Store, u32),
}

/// What the worker tells.
struct Told {
	/// The folder it is about.
	dir:      Option<PathBuf>,
	/// The store of its project; `None` where there is no folder or no state
	/// to keep one in.
	store:    Option<Store>,
	problems: Vec<Problem>,
	/// The problems that came up since the last time, in any project looked at
	/// so far.
	news:     Vec<(Store, Problem)>,
	/// Why the last thing asked for, or the reading, failed.
	error:    Option<String>,
}

impl Told {
	/// How many problems are open.
	fn open(&self) -> usize {
		self.problems.iter().filter(|p| p.fixed.is_none()).count()
	}
}

/// What the panel's controls do.
#[derive(Clone)]
enum Action {
	/// Shows all of a problem, or its row alone.
	Open(u32),
	/// Starts an agent on these problems.
	Fix(Vec<u32>),
	/// Goes to the block of the agent at work on one.
	Show(u64),
	Reopen(u32),
	Remove(u32),
}

/// Keeps the button and the open panel with the focused block.
struct View;

impl Reaction for View {
	type Props = ();

	const PHASE: Phase = Phase::Overlays;

	fn react(app: &mut Tern, _: NodeId, _: &(), _: Change) {
		look(app);
		sync(app);
	}
}

/// Takes the tab bar's `button` and the `count` on it.
pub(super) fn install(app: &mut Tern, button: NodeId, count: NodeId) {
	app.desktop.problems.button = Some((button, count));
	reactive::install::<View>(&mut app.ui, button, ());
}

/// Opens the panel, or closes it.
pub fn toggle(app: &mut Tern) {
	if let Some(popover) = app.desktop.problems.popover.take() {
		popover.close(&mut app.ui);
		closed(app);
		return;
	}
	super::menus::close(app);
	super::palette::close(app);
	// The button is there only with open problems, and layouts without the
	// bar's tools and narrow windows draw none.
	let button = app
		.desktop
		.problems
		.button
		.map(|(button, _)| button)
		.filter(|&button| app.ui.box_size(button).w > 0.0);
	let popover = Popover::new()
		.prefer(Side::Below)
		.dismiss(PopoverDismiss::Light { invoker: button })
		.focus(PopoverFocus::Restore)
		.role("dialog", tr!("stage.problems.title"))
		.anchor(PopoverAnchor::Node(button.unwrap_or(app.tabbar.tabs)));
	let handle = popover.open_window_with(&mut app.ui, |doc| {
		super::defer(doc, |app| {
			app.desktop.problems.popover = None;
			closed(app);
		});
	});
	let ui = &mut app.ui;
	// Esc closes the panel rather than stops the chat behind it.
	ui.set_layer_key_scope(handle.root, KeyScope::Back);
	ui.add_class(handle.root, HOST);
	ui.attach_component_sheets(handle.root, HOST, &[SHEET]);
	ui.on_action::<Action>(handle.root, |doc, action| {
		let action = action.clone();
		super::defer(doc, move |app| act(app, action));
		true
	});
	if let Some(button) = button {
		ui.set_attr(button, "aria-expanded", "true");
	}
	app.desktop.problems.hangs = button.is_some();
	app.desktop.problems.popover = Some(handle);
	watch(app);
	sync(app);
}

fn closed(app: &mut Tern) {
	let panel = &mut app.desktop.problems;
	panel.hangs = false;
	panel.opened.clear();
	if let Some((button, _)) = panel.button {
		app.ui.set_attr(button, "aria-expanded", "false");
	}
	sync(app);
}

/// The folder the focused block works in, if it is one of this machine's.
fn folder(app: &Tern) -> Option<&Path> {
	works_in(app.session.focused()?)
}

/// The folder block `pane` works in, if it is one of this machine's.
fn works_in(pane: &Pane) -> Option<&Path> {
	let here = !pane.is_carly() && pane.dir.host.is_none() && on_this_machine(host_of(pane.id));
	(here && pane.dir.path.is_absolute()).then_some(pane.dir.path.as_path())
}

/// The folders this window's blocks work in, each once.
fn folders(app: &Tern) -> Vec<&Path> {
	let mut all: Vec<&Path> = app.session.panes.iter().filter_map(works_in).collect();
	all.sort_unstable();
	all.dedup();
	all
}

/// Starts the worker if it doesn't run yet; it lives as long as the window.
pub(super) fn watch(app: &mut Tern) {
	if app.desktop.problems.asks.is_some() {
		return;
	}
	let (tx, rx) = flume::bounded::<Told>(4);
	let owner = app.ui.body();
	let wake = app.ui.receive(owner, rx, |doc, told| {
		super::defer(doc, move |app| hear(app, told));
	});
	let (asks, asked) = flume::unbounded();
	let spawned =
		stencil_thread::Builder::new("problems", stencil_thread::Qos::Utility).spawn(move || {
			work(&asked, |told| {
				let heard = tx.send(told).is_ok();
				wake.wake();
				heard
			});
		});
	match spawned {
		Ok(_) => {
			app.desktop.problems.asks = Some(asks);
			look_now(app);
		},
		Err(error) => tracing::warn!(%error, "cannot follow the projects' problems"),
	}
}

/// Asks the worker to look where the blocks work, if that changed.
fn look(app: &mut Tern) {
	let panel = &app.desktop.problems;
	if panel.asks.is_some() && (folder(app) != panel.dir.as_deref() || folders(app) != panel.dirs) {
		look_now(app);
	}
}

fn look_now(app: &mut Tern) {
	let dir = folder(app).map(Path::to_owned);
	let dirs: Vec<PathBuf> = folders(app).into_iter().map(Path::to_owned).collect();
	let panel = &mut app.desktop.problems;
	panel.dir.clone_from(&dir);
	panel.dirs.clone_from(&dirs);
	ask(app, Ask::Look(dir, dirs));
}

fn ask(app: &Tern, ask: Ask) {
	if let Some(asks) = &app.desktop.problems.asks {
		let _ = asks.send(ask);
	}
}

/// Takes what the worker found.
fn hear(app: &mut Tern, mut told: Told) {
	announce(app, std::mem::take(&mut told.news));
	let panel = &mut app.desktop.problems;
	// Another block has focus by now: an answer about its folder comes.
	if told.dir != panel.dir {
		return;
	}
	let path = told.store.as_ref().map(Store::path);
	if path != panel.shown().map(Store::path) {
		panel.opened.clear();
	}
	if let Some(path) = path {
		let open = |id: u32| {
			told
				.problems
				.iter()
				.any(|p| p.id == id && p.fixed.is_none())
		};
		panel
			.fixers
			.retain(|(file, id, _)| file != path || open(*id));
	}
	panel.found = Some(told);
	sync(app);
}

impl Panel {
	/// The store the panel shows.
	fn shown(&self) -> Option<&Store> {
		self.found.as_ref()?.store.as_ref()
	}
}

/// The reports some window told of, by file, number and time: each looks at
/// the files for itself.
static TOLD: Mutex<Vec<(PathBuf, u32, i64)>> = Mutex::new(Vec::new());

/// Tells the team of the problems its members found, and the user of all.
fn announce(app: &mut Tern, mut news: Vec<(Store, Problem)>) {
	let mut members = false;
	if let Some(team) = &mut app.session.team {
		for (_, problem) in &news {
			if let Some(pane) = problem.found.pane {
				members |= team.member_of(pane).is_some();
				team.reported(pane, &problem.found.title);
			}
		}
	}
	if members {
		app.session.keep_team();
		app.render();
	}
	news.retain(|(store, problem)| {
		// The window with the block that found it tells of it.
		if problem
			.found
			.pane
			.is_some_and(|pane| app.session.pane(pane).is_none())
		{
			return false;
		}
		let mut all = TOLD.lock();
		let news = (store.path().to_owned(), problem.id, problem.found.at);
		let first = !all.contains(&news);
		if first {
			all.push(news);
		}
		first
	});
	let Some((store, problem)) = news.first() else {
		return;
	};
	// The open panel shows it.
	if app.desktop.problems.popover.is_some()
		&& app.desktop.problems.shown().map(Store::path) == Some(store.path())
	{
		return;
	}
	let text = if news.len() == 1 {
		tr!("stage.problems.told.one").into_owned()
	} else {
		tr!("stage.problems.told.many", n = news.len())
	};
	let level = match problem.found.severity {
		Severity::Error => ToastLevel::Error,
		Severity::Warning => ToastLevel::Warning,
	};
	let (path, pane) = (store.path().to_owned(), problem.found.pane);
	stencil_kit::toast_click(&mut app.ui, level, &text, &problem.found.title, move |doc| {
		let path = path.clone();
		super::defer(doc, move |app| {
			// The panel shows the focused block's project.
			if app.desktop.problems.shown().map(Store::path) != Some(path.as_path())
				&& let Some(pane) = pane.filter(|&pane| app.session.pane(pane).is_some())
			{
				app.session.focus(pane);
				app.render();
			}
			if app.desktop.problems.popover.is_none() {
				toggle(app);
			}
		});
	});
}

fn act(app: &mut Tern, action: Action) {
	match action {
		Action::Open(id) => {
			let opened = &mut app.desktop.problems.opened;
			if opened.contains(&id) {
				opened.retain(|other| *other != id);
			} else {
				opened.push(id);
			}
			sync(app);
		},
		Action::Fix(ids) => fix(app, &ids),
		Action::Show(pane) => {
			toggle(app);
			app.session.focus(pane);
			app.render();
		},
		Action::Reopen(id) => {
			if let Some(store) = app.desktop.problems.shown().cloned() {
				ask(app, Ask::Reopen(store, id));
			}
		},
		Action::Remove(id) => {
			if let Some(store) = app.desktop.problems.shown().cloned() {
				ask(app, Ask::Remove(store, id));
			}
		},
	}
}

/// Starts Settings' agent on the problems `ids` in a tab of its own, in the
/// focused block's checkout; it takes focus.
fn fix(app: &mut Tern, ids: &[u32]) {
	let panel = &app.desktop.problems;
	let Some(told) = &panel.found else {
		return;
	};
	// The folder they were found in: another block may have focus by now.
	let (Some(store), Some(dir)) = (&told.store, &told.dir) else {
		return;
	};
	let file = store.path().to_owned();
	let root = crate::gitinfo::root_of(dir).unwrap_or_else(|| dir.clone());
	let chosen = told.problems.iter().filter(|p| ids.contains(&p.id));
	let prompt = problems::fix_prompt(&root, chosen);
	toggle(app);
	let placement = Some(AgentPlacement::NewTab);
	match crate::plugins::ops::agents::start(app, root, None, prompt, placement, false) {
		Ok(pane) => {
			tracing::info!(pane, problems = ids.len(), "agent started on problems");
			let fixers = &mut app.desktop.problems.fixers;
			fixers.retain(|(other, id, _)| *other != file || !ids.contains(id));
			fixers.extend(ids.iter().map(|&id| (file.clone(), id, pane)));
			app.render();
			super::stage::focus_grid(app);
		},
		Err(error) => {
			tracing::warn!(%error, "cannot start an agent on problems");
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&tr!("stage.report.couldn_t_start_the_agent"),
				&error,
			);
		},
	}
}

/// What woke the worker.
enum Woke {
	Asked(Ask),
	/// A file changed.
	Touched,
	/// The window is gone.
	Gone,
}

/// A project looked at.
struct Project {
	store:    Store,
	/// Its problems at the last reading; `None` before the first.
	problems: Option<Vec<Problem>>,
}

/// The worker: does what it is asked and tells what the projects' files hold,
/// again whenever one changes, until the window is gone. It keeps to every
/// project it looked at: agents work on while another block has focus.
fn work(asks: &flume::Receiver<Ask>, tell: impl Fn(Told) -> bool) {
	let (touch, touched) = flume::bounded::<()>(1);
	let sink = touch.clone();
	let files = stencil_os::watch::files(LATENCY, move |_| {
		// One is enough: every file is read then.
		let _ = sink.try_send(());
	});
	let files = files
		.inspect_err(|error| tracing::warn!(%error, "cannot watch the projects' problems"))
		.ok();
	let (mut dir, mut dirs) = (None, Vec::new());
	let mut projects: Vec<Project> = Vec::new();
	loop {
		let woke = flume::Selector::new()
			.recv(asks, |ask| ask.map_or(Woke::Gone, Woke::Asked))
			.recv(&touched, |_| Woke::Touched)
			.wait();
		let done = match woke {
			Woke::Gone => break,
			Woke::Touched => Ok(()),
			Woke::Asked(Ask::Look(shown, all)) => {
				(dir, dirs) = (shown, all);
				Ok(())
			},
			Woke::Asked(Ask::Reopen(store, id)) => store.reopen(id),
			Woke::Asked(Ask::Remove(store, id)) => store.remove(id),
		};
		let mut error = done.err().map(|error| error.to_string());
		let store = dir.as_deref().and_then(Store::of);
		// Taken: they are looked up once.
		for store in std::mem::take(&mut dirs)
			.iter()
			.filter_map(|dir| Store::of(dir))
			.chain(store.clone())
		{
			if projects.iter().any(|p| p.store.path() == store.path()) {
				continue;
			}
			if let Some(files) = &files {
				follow(files, store.path());
			}
			projects.push(Project { store, problems: None });
		}
		let mut news = Vec::new();
		let mut problems = Vec::new();
		for project in &mut projects {
			let shown = store
				.as_ref()
				.is_some_and(|store| store.path() == project.store.path());
			match project.store.read() {
				Ok(now) => {
					let new = project
						.problems
						.as_ref()
						.map_or_default(|before| came_up(before, &now));
					news.extend(new.into_iter().map(|new| (project.store.clone(), new)));
					project.problems = Some(now);
				},
				Err(why) if shown => error = Some(why.to_string()),
				Err(why) => tracing::debug!(error = %why, "cannot read a project's problems"),
			}
			if shown {
				problems = project.problems.clone().unwrap_or_default();
			}
		}
		if !tell(Told { dir: dir.clone(), store, problems, news, error }) {
			break;
		}
	}
	// Held until here, so that `touched` stays quiet without a watch.
	drop(touch);
}

/// Watches `file`, which may not be there yet; its folder has to be.
fn follow(files: &stencil_os::watch::FileWatch, file: &Path) {
	if let Some(dir) = file.parent()
		&& let Err(error) = std::fs::create_dir_all(dir)
	{
		tracing::warn!(%error, "cannot make the folder of the projects' problems");
	}
	files.add(file);
}

/// The problems of `now` that an agent reported since `before`: new ones, and
/// fixed ones found again. One the user opened again is none.
fn came_up(before: &[Problem], now: &[Problem]) -> Vec<Problem> {
	let new = |problem: &&Problem| {
		let old = before.iter().find(|old| old.id == problem.id);
		problem.fixed.is_none()
			&& old.is_none_or(|old| old.fixed.is_some() && problem.seen > old.seen)
	};
	now.iter().filter(new).cloned().collect()
}

/// A row's glyph: its class and its icon.
const fn glyph(problem: &Problem) -> (&'static str, Icon) {
	match (&problem.fixed, problem.found.severity) {
		(Some(_), _) => ("tn-problems-g fixed", Icon::Check),
		(None, Severity::Error) => ("tn-problems-g error", Icon::OctagonAlert),
		(None, Severity::Warning) => ("tn-problems-g", Icon::Warn),
	}
}

/// What a row's glyph says.
fn state(problem: &Problem) -> std::borrow::Cow<'static, str> {
	match (&problem.fixed, problem.found.severity) {
		(Some(_), _) => tr!("stage.problems.state.fixed"),
		(None, Severity::Error) => tr!("stage.problems.state.error"),
		(None, Severity::Warning) => tr!("stage.problems.state.warning"),
	}
}

/// The line under a problem's title: who found it, where, how often and when,
/// or who fixed it and when.
fn facts(problem: &Problem, now: i64) -> String {
	let ago = |at: i64| stencil_time::ago(now, at, stencil_time::Format::PROSE);
	let found = &problem.found;
	let parts = match &problem.fixed {
		Some(fix) if fix.who.is_empty() => {
			vec![tr!("stage.problems.fixed").into_owned(), ago(fix.at)]
		},
		Some(fix) => vec![tr!("stage.problems.fixed_by", who = fix.who.as_str()), ago(fix.at)],
		None => {
			let mut parts = vec![found.who.clone(), found.place.clone().unwrap_or_default()];
			if problem.seen > 1 {
				parts.push(tr!("stage.problems.seen", n = problem.seen));
			}
			parts.push(ago(found.at));
			parts.retain(|part| !part.is_empty());
			parts
		},
	};
	parts.join(" · ")
}

/// Shows the count on the button and the problems in the open panel.
fn sync(app: &mut Tern) {
	let panel = &app.desktop.problems;
	let open = panel.found.as_ref().map_or(0, Told::open);
	if let Some((button, count)) = panel.button {
		let label = if open > 0 {
			tr!("stage.problems.open", n = open)
		} else {
			tr!("stage.problems.title").into_owned()
		};
		let shows = open > 0 || panel.hangs;
		app.ui.toggle_class(button, "tn-problems-open", shows);
		app.ui.toggle_class(count, "none", open == 0);
		app.ui.set_attr(button, "aria-label", label);
		let number = if open > 99 {
			String::from("99+")
		} else {
			open.to_string()
		};
		app.ui.set_text(count, &number);
	}
	let Some(root) = panel.popover.as_ref().map(|p| p.root) else {
		return;
	};
	let nothing: &[Problem] = &[];
	let found = panel.found.as_ref();
	let problems = found.map_or(nothing, |told| &told.problems[..]);
	let error = found.and_then(|told| told.error.as_deref());
	let note = match found {
		None => None,
		Some(told) if told.dir.is_none() => Some(tr!("stage.problems.elsewhere")),
		Some(_) if problems.is_empty() => Some(tr!("stage.problems.none")),
		Some(_) => None,
	};
	let counts = (!problems.is_empty())
		.then(|| tr!("stage.problems.counts", open = open, fixed = problems.len() - open));
	// The agent at work on a problem, while it runs.
	let file = panel.shown().map(Store::path);
	let fixer = |id: u32| {
		let mut of = panel
			.fixers
			.iter()
			.filter(|(path, other, _)| *other == id && Some(path.as_path()) == file);
		let runs = |pane: &Pane| !crate::plugins::ops::agents::exited(pane);
		of.find(|(.., pane)| app.session.pane(*pane).is_some_and(runs))
			.map(|(.., pane)| *pane)
	};
	let waiting: Vec<u32> = problems
		.iter()
		.filter(|p| p.fixed.is_none() && fixer(p.id).is_none())
		.map(|p| p.id)
		.collect();
	let now = problems::now();
	let rows: Vec<(&Problem, bool, Option<u64>)> = problems
		.iter()
		.map(|p| (p, panel.opened.contains(&p.id), fixer(p.id)))
		.collect();
	let ui = &mut app.ui;
	ui!(patch ui, root =>
		<div>
			<div class="tn-problems-h">
				<h2 class="tn-problems-t">{tr!("stage.problems.title")}</h2>
				if let Some(counts) = counts {
					<span class="tn-problems-c">{counts}</span>
				}
			</div>
			if let Some(note) = note {
				<p class="tn-problems-s" role="status">{note}</p>
			}
			if let Some(error) = error {
				<p class="tn-problems-s" role="status">{error}</p>
			}
			<div class="tn-problems-list" role="list">
				for (p, opened, fixer) in &rows, key = p.id {
					<div class="tn-problems-r" role="listitem">
						<span class={glyph(p).0} role="img" aria-label={state(p)}><i:{glyph(p).1}/></span>
						<span class="tn-problems-x">
							<span class="tn-problems-n">{p.found.title.clone()}</span>
							<span class="tn-problems-w">{facts(p, now)}</span>
							if *opened {
								<span class="tn-problems-d">{details(p)}</span>
								<span class="tn-problems-a">
									if p.fixed.is_some() {
										<button class="btn sm quiet" on:click={Action::Reopen(p.id)}>{tr!("stage.problems.reopen")}</button>
									}
									<button class="btn sm quiet" on:click={Action::Remove(p.id)}>{tr!("stage.problems.remove")}</button>
								</span>
							}
						</span>
						<button class="btn sm quiet" aria-expanded={if *opened { "true" } else { "false" }} on:click={Action::Open(p.id)}>
							{if *opened { tr!("stage.problems.less") } else { tr!("stage.problems.more") }}
						</button>
						if p.fixed.is_none() {
							if let Some(pane) = *fixer {
								<button class="btn sm" on:click={Action::Show(pane)}>{tr!("stage.problems.show_agent")}</button>
							} else {
								<button class="btn sm" on:click={Action::Fix(vec![p.id])}>{tr!("stage.problems.fix")}</button>
							}
						}
					</div>
				}
			</div>
			if waiting.len() > 1 {
				<div class="tn-problems-f">
					<button class="btn accent" on:click={Action::Fix(waiting.clone())}>{tr!("stage.problems.fix_all", n = waiting.len())}</button>
				</div>
			}
		</div>
	);
}

/// What an open row says: what the agent wrote of the problem, and of its fix.
fn details(problem: &Problem) -> String {
	let mut texts = vec![problem.found.note.as_str()];
	let place = problem.found.place.as_deref().unwrap_or_default();
	if let Some(fix) = &problem.fixed {
		// The line above says who fixed it instead.
		texts = vec![fix.note.as_str(), place, problem.found.note.as_str()];
	}
	texts.retain(|text| !text.is_empty());
	if texts.is_empty() {
		return tr!("stage.problems.no_details").into_owned();
	}
	texts.join("\n\n")
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::problems::Found;

	#[test]
	fn only_what_an_agent_reported_since_is_news() {
		let dir = tempfile::tempdir().expect("a directory");
		let store = Store::in_state(&dir.path().join("state"), dir.path());
		let report = |title: &str| {
			let found = Found { title: title.to_owned(), ..Found::default() };
			store.report(found).expect("it is kept")
		};
		// The titles that came up while `change` was made.
		let news = |change: &dyn Fn()| -> Vec<String> {
			let before = store.read().expect("it can be read");
			change();
			let now = store.read().expect("it can be read");
			let new = came_up(&before, &now).into_iter();
			new.map(|problem| problem.found.title).collect()
		};
		assert_eq!(news(&|| drop(report("Login fails"))), ["Login fails"]);
		assert!(news(&|| drop(report("Login fails"))).is_empty(), "it is open already");
		assert!(news(&|| drop(store.fixed(1, "", "").unwrap())).is_empty());
		assert!(news(&|| store.reopen(1).unwrap()).is_empty(), "the user did that");
		drop(store.fixed(1, "", "").unwrap());
		assert_eq!(news(&|| drop(report("Login fails"))), ["Login fails"]);
		store.remove(1).unwrap();
		assert_eq!(news(&|| drop(report("Login fails"))), ["Login fails"]);
	}
}
