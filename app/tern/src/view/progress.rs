//! The pill at the foot of the window that says how far the work under way is
//! (`styles/progress.css`), whichever tab shows: agent teams ([`crate::team`])
//! and chats of one agent that keep a to-do list.
//!
//! It tells of one job, those in trouble first: a ring with a piece for each
//! step, what the job is at and what is done there now. The others show as
//! rings beside it. A step that ends only changes the ring and the words; the
//! pill opens by itself for a while when a job gets into trouble and when all
//! of it is done ([`Board::take`]). A click goes to the job: a team's room,
//! where each task unfolds to what was written down about it, or the chat.
//!
//! A job in sight needs no pill. One that is done keeps it until the user went
//! there or put it away. The pill stands above what is written at the foot of
//! the panes under it: a chat's composer, a room's field, the line with the
//! caret ([`fit`]).

use stencil_hash::HashMap;
use stencil_i18n::tr;
use stencil_term::{
	status::State,
	surface::{EpochId, SurfaceId},
};
use stencil_ui::{NodeId, Sheet, TimerId, css::Length, gfx::Rect, sheet, ui};
use tern_icons::Icon;

use super::{
	Tern,
	park::{self, Plan, Step},
	reactive::{self, Change, Phase, Reaction},
	team,
};
use crate::{
	plugins::ops::agents::chat,
	session::{Pane, Session},
	team::{Phase as TeamPhase, Task, TaskState, Team},
};

const SHEET: Sheet = sheet!("../../styles/progress.css");
/// The pill's sheet host.
const HOST: &str = "tn-way";
/// How long the pill stays open by itself (ms).
const OPEN_MS: f64 = 7_000.0;
/// The most jobs that show as rings beside the one told of.
const OTHERS: usize = 4;
/// More steps than this are no pieces of their own in a ring: it shows shares.
const PIECES: usize = 14;
/// The space between two pieces of a ring, in degrees.
const GAP: f32 = 11.0;
/// The room between the pill and what it stands above (px).
const CLEAR: f32 = 10.0;

/// Whose work it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum At {
	/// An agent team's, by its number.
	Team(u64),
	/// The agent's in this block.
	Chat(u64),
}

/// How a job stands, what the pill tells of first being first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum How {
	/// It waits for the user, or a check failed.
	Trouble,
	Done,
	Works,
}

/// One step of a job, as its piece of the ring shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Piece {
	Done,
	Trouble,
	Now,
	Waits,
}

impl Piece {
	const fn class(self) -> &'static str {
		match self {
			Self::Done => "good",
			Self::Trouble => "odd",
			Self::Now => "now",
			Self::Waits => "",
		}
	}
}

/// Work under way.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Job {
	at:    At,
	how:   How,
	steps: Vec<Piece>,
	/// What it is at.
	name:  String,
	/// What is done there now, what is wrong, or how it ended.
	says:  String,
}

impl Job {
	fn done(&self) -> usize {
		self.steps.iter().filter(|&&s| s == Piece::Done).count()
	}

	/// How far it is, in figures.
	fn count(&self) -> String {
		tr!("stage.team.of", done = self.done(), count = self.steps.len())
	}
}

/// A job the pill follows.
struct Kept {
	job:  Job,
	/// The user put it away, until there is news of it.
	away: bool,
}

/// What the pill knows of the jobs, oldest first.
#[derive(Default)]
struct Board {
	kept: Vec<Kept>,
}

impl Board {
	/// Takes in the `jobs` there are now, of which some are `seen`, in sight.
	/// The one the pill is to open for: it got into trouble, into another one,
	/// or is done.
	fn take(&mut self, jobs: Vec<Job>, seen: impl Fn(At) -> bool) -> Option<At> {
		self
			.kept
			.retain(|kept| jobs.iter().any(|job| job.at == kept.job.at));
		let mut news = None;
		for job in jobs {
			let (at, how) = (job.at, job.how);
			let old = self.kept.iter().position(|kept| kept.job.at == at);
			let Some(old) = old else {
				// What was over before the pill knew of it is nothing new.
				if how != How::Done {
					self.kept.push(Kept { job, away: false });
				}
				continue;
			};
			if seen(at) {
				if how == How::Done {
					self.kept.remove(old);
				} else {
					self.kept[old] = Kept { job, away: false };
				}
				continue;
			}
			let kept = &mut self.kept[old];
			let tells = match how {
				How::Works => false,
				How::Done => kept.job.how != How::Done,
				How::Trouble => kept.job.how != How::Trouble || kept.job.says != job.says,
			};
			if tells {
				kept.away = false;
				news = Some(at);
			}
			kept.job = job;
		}
		news
	}

	/// The jobs to show, the one to tell of first.
	fn shown(&self, seen: impl Fn(At) -> bool) -> Vec<&Job> {
		let mut shown: Vec<&Job> = self
			.kept
			.iter()
			.filter(|kept| !kept.away && !seen(kept.job.at))
			.map(|kept| &kept.job)
			.collect();
		shown.sort_by_key(|job| job.how);
		shown
	}

	fn put_away(&mut self, at: At) {
		for kept in &mut self.kept {
			kept.away |= kept.job.at == at;
		}
	}
}

/// The to-do list of a chat, as of the last look.
#[derive(Default)]
struct Read {
	/// The chat's document then.
	stamp: Option<(SurfaceId, EpochId)>,
	plan:  Option<Plan>,
	/// The list went away with every step done: the work is over.
	over:  bool,
	/// What its working row says.
	says:  String,
}

/// The mounted pill.
#[derive(Default)]
pub struct Pill {
	root:  NodeId,
	board: Board,
	chats: HashMap<u64, Read>,
	/// The job it stands open for, and the timer that closes it.
	open:  Option<(At, TimerId)>,
	/// How far it stands above its place (px).
	lift:  f32,
}

#[derive(Clone, Copy)]
enum Action {
	Go(At),
	PutAway(At),
}

struct View;

impl Reaction for View {
	type Props = ();

	const PHASE: Phase = Phase::Overlays;
	const SCREENS: bool = true;

	fn react(app: &mut Tern, _: NodeId, _: &(), _: Change) {
		sync(app);
	}
}

pub(super) fn mount(app: &mut Tern) {
	let stage = app.stage.root();
	let ui = &mut app.ui;
	let root = ui!(retain ui, stage =>
		<div class="tn-way off" role="group" aria-label={tr!("stage.progress.under_way")}/>
	);
	ui.attach_component_sheets(root, HOST, &[SHEET]);
	ui.set_native_hole(root, true);
	ui.on_action::<Action>(root, |doc, action| {
		let action = *action;
		super::defer(doc, move |app| act(app, action));
		true
	});
	app.desktop.progress.root = root;
}

pub(super) fn install(app: &mut Tern) {
	let root = app.desktop.progress.root;
	reactive::install::<View>(&mut app.ui, root, ());
}

fn act(app: &mut Tern, action: Action) {
	match action {
		Action::Go(At::Team(id)) => team::go(app, id),
		Action::Go(At::Chat(pane)) => {
			app.session.focus(pane);
			app.render();
		},
		Action::PutAway(at) => {
			app.desktop.progress.board.put_away(at);
			app.render();
		},
	}
}

/// Whether what the job is about is in sight already.
fn seen(session: &Session, at: At) -> bool {
	match at {
		At::Team(id) => session.shows_room(id),
		At::Chat(pane) => session.visible().contains(&pane),
	}
}

/// Looks at what is under way and draws it.
fn sync(app: &mut Tern) {
	if super::phone::on(app) {
		return;
	}
	let mut chats = std::mem::take(&mut app.desktop.progress.chats);
	let session = &app.session;
	let teams = session.teams.iter();
	let mut jobs: Vec<Job> = teams.filter_map(|team| of_team(session, team)).collect();
	chats.retain(|&id, _| session.pane(id).is_some());
	for pane in &session.panes {
		if session.team_of(pane.id).is_none() {
			jobs.extend(of_chat(pane, &mut chats));
		}
	}
	let mut board = std::mem::take(&mut app.desktop.progress.board);
	let news = board.take(jobs, |at| seen(&app.session, at));
	if let Some(at) = news {
		open(app, at);
	}
	draw(app, &board);
	let pill = &mut app.desktop.progress;
	pill.chats = chats;
	pill.board = board;
}

/// The work of `team`; `None` once it was ended, and while the user paused it.
fn of_team(session: &Session, team: &Team) -> Option<Job> {
	let steps: Vec<Piece> = team.tasks.iter().map(piece).collect();
	let how = if team.phase == TeamPhase::Finished {
		How::Done
	} else if !team.live() {
		return None;
	} else if team.calls_user().is_some() || steps.contains(&Piece::Trouble) {
		How::Trouble
	} else if team.phase == TeamPhase::Paused {
		return None;
	} else {
		How::Works
	};
	let (name, says) = team::at_now(session, team);
	Some(Job { at: At::Team(team.id), how, steps, name, says })
}

/// The piece `task` is of its team's ring.
fn piece(task: &Task) -> Piece {
	match task.state {
		TaskState::Done => Piece::Done,
		TaskState::Blocked => Piece::Trouble,
		TaskState::Working if failed(task).is_some() => Piece::Trouble,
		TaskState::Working | TaskState::Review => Piece::Now,
		TaskState::Proposed | TaskState::Todo => Piece::Waits,
	}
}

/// The command that failed when `task` was checked last.
pub(super) fn failed(task: &Task) -> Option<&str> {
	let last = task.checks.last().filter(|check| check.code != 0)?;
	Some(last.cmd.lines().next().unwrap_or_default())
}

/// The work of the agent in `pane` on its own; `None` without a to-do list and
/// while the agent rests.
fn of_chat(pane: &Pane, chats: &mut HashMap<u64, Read>) -> Option<Job> {
	let stamp = pane.with_agent_summary(|summary| summary.chat_doc)??;
	let read = chats.entry(pane.id).or_default();
	if read.stamp != Some(stamp) {
		let surface = chat(pane)?;
		read.stamp = Some((surface.key(), surface.doc().epoch()));
		let now = park::todos(surface.doc());
		// The chat puts a list away that is all done as its turn ends.
		let whole = |plan: &Plan| plan.done() == plan.steps.len();
		read.over = now.is_none() && (read.over || read.plan.as_ref().is_some_and(whole));
		read.says = park::working(surface.doc());
		if !read.over {
			read.plan = now;
		}
	}
	let plan = read.plan.as_ref().filter(|plan| !plan.steps.is_empty())?;
	let state = pane.state();
	let how = if state.is_some_and(|state| matches!(state, State::Blocked | State::Error)) {
		How::Trouble
	} else if read.over {
		How::Done
	} else if pane.working() {
		How::Works
	} else {
		return None;
	};
	let steps = plan.steps.iter().map(|step| match step {
		Step::Done => Piece::Done,
		Step::Now if how == How::Trouble => Piece::Trouble,
		Step::Now => Piece::Now,
		Step::Todo => Piece::Waits,
	});
	let says = match (how, state) {
		(How::Trouble, Some(State::Error)) => tr!("stage.progress.failed").into_owned(),
		(How::Trouble, _) => tr!("stage.progress.asks").into_owned(),
		(How::Done, _) => tr!("stage.progress.done").into_owned(),
		// The working row often says the step itself: name the chat then.
		(How::Works, _) if read.says.is_empty() || read.says == plan.label => pane.label(),
		(How::Works, _) => read.says.clone(),
	};
	let name = if how == How::Done {
		pane.label()
	} else {
		plan.label.clone()
	};
	Some(Job { at: At::Chat(pane.id), how, steps: steps.collect(), name, says })
}

/// Opens the pill for the job at `at`, for a while.
fn open(app: &mut Tern, at: At) {
	let root = app.desktop.progress.root;
	if let Some((_, timer)) = app.desktop.progress.open.take() {
		app.ui.cancel_timer_for(root, timer);
	}
	let timer = app
		.ui
		.after_for(root, OPEN_MS, |doc| super::defer(doc, close));
	app.desktop.progress.open = Some((at, timer));
}

/// Closes the pill again, once the pointer has left it.
fn close(app: &mut Tern) {
	let Some((at, _)) = app.desktop.progress.open.take() else {
		return;
	};
	if app.ui.hovered_within(app.desktop.progress.root).is_some() {
		open(app, at);
	}
	app.render();
}

fn draw(app: &mut Tern, board: &Board) {
	let root = app.desktop.progress.root;
	let jobs = board.shown(|at| seen(&app.session, at));
	let open = app.desktop.progress.open.map(|(at, _)| at);
	let ui = &mut app.ui;
	ui.toggle_class(root, "off", jobs.is_empty());
	ui.toggle_class(root, "open", jobs.first().is_some_and(|job| open == Some(job.at)));
	// It leaves with what it said last.
	let Some((&job, others)) = jobs.split_first() else {
		return;
	};
	ui.toggle_class(root, "odd", job.how == How::Trouble);
	let ring = ring(&job.steps);
	let others: Vec<_> = others.iter().take(OTHERS).copied().collect();
	ui!(patch ui, root =>
		<div>
			<div class="tn-way-one">
				<button class="tn-way-go" on:click={Action::Go(job.at)}
					aria-label={format!("{}. {}. {}", job.name, job.says, job.count())}>
					<svg class="tn-way-r" viewBox="0 0 28 28" aria-hidden="true">
						<circle class="tn-way-t" cx="14" cy="14" r="11"/>
						for (i, (kind, line)) in ring.into_iter().enumerate(), key = i {
							<path class={kind.class()} d={line}/>
						}
					</svg>
					<span class="tn-way-x">
						<span class="tn-way-n">{job.name.as_str()}</span>
						<span class="tn-way-s"><span class="tn-way-l">{job.says.as_str()}</span></span>
						<span class="tn-way-s all"><span class="tn-way-l">{job.says.as_str()}</span></span>
					</span>
					if !job.steps.is_empty() {
						<span class="tn-way-c">{job.count()}</span>
					}
				</button>
				<button class="icon-btn tn-way-away" title={tr!("stage.progress.put_away")}
					aria-label={tr!("stage.progress.put_away")} on:click={Action::PutAway(job.at)}><i:x/></button>
			</div>
			if !others.is_empty() {
				<div class="tn-way-more">
					for (nth, other) in others.into_iter().enumerate(), key = nth {
						<button class="icon-btn" title={other.name.as_str()} aria-label={format!("{}. {}", other.name, other.count())}
							on:click={Action::Go(other.at)}>
							<svg class="tn-way-r" viewBox="0 0 28 28" aria-hidden="true">
								<circle class="tn-way-t" cx="14" cy="14" r="11"/>
								for (i, (kind, line)) in self::ring(&other.steps).into_iter().enumerate(), key = i {
									<path class={kind.class()} d={line}/>
								}
							</svg>
						</button>
					}
				</div>
			}
		</div>
	);
}

/// The pieces of a ring for `steps`, clockwise from the top: what each shows,
/// and its line in a box of 28. Too many to tell apart are shares instead.
fn ring(steps: &[Piece]) -> Vec<(Piece, String)> {
	let mut parts: Vec<(Piece, usize)> = Vec::new();
	if steps.len() > PIECES {
		for kind in [Piece::Done, Piece::Trouble, Piece::Now, Piece::Waits] {
			let many = steps.iter().filter(|&&step| step == kind).count();
			if many > 0 {
				parts.push((kind, many));
			}
		}
	} else {
		parts.extend(steps.iter().map(|&step| (step, 1)));
	}
	let whole = 360.0 / steps.len().max(1) as f32;
	let single = parts.len() == 1;
	let mut from = 0;
	let drawn = parts.into_iter().map(|(kind, many)| {
		let (start, end) = (from as f32 * whole, (from + many) as f32 * whole);
		from += many;
		let line = if single {
			// An arc from a point to itself would be none.
			format!("{} {}", arc(0.0, 180.0), arc(180.0, 360.0))
		} else {
			let gap = GAP.min((end - start) / 2.0) / 2.0;
			arc(start + gap, end - gap)
		};
		(kind, line)
	});
	drawn.filter(|(kind, _)| *kind != Piece::Waits).collect()
}

/// The line along the ring between two angles, in degrees from the top.
fn arc(start: f32, end: f32) -> String {
	let at = |angle: f32| {
		let (sin, cos) = angle.to_radians().sin_cos();
		(11.0f32.mul_add(sin, 14.0), 11.0f32.mul_add(-cos, 14.0))
	};
	let ((x, y), (to_x, to_y)) = (at(start), at(end));
	let large = u8::from(end - start > 180.0);
	format!("M{x:.2} {y:.2}A11 11 0 {large} 1 {to_x:.2} {to_y:.2}")
}

/// Puts the pill above what is written at the foot of the panes under it, by
/// where this frame laid everything out.
pub(super) fn fit(app: &mut Tern) {
	let Pill { root, lift: was, .. } = app.desktop.progress;
	if app.ui.needs_flush() || app.ui.has_class(root, "off") {
		return;
	}
	let stage = app.ui.rect_now(app.stage.root()).raw();
	let pill = app.ui.rect_now(root).raw();
	if stage.is_empty() || pill.is_empty() {
		return;
	}
	let mut written: Vec<Rect> = Vec::new();
	for id in app.session.visible() {
		if let Some(grid) = app.stage.grid(&app.ui, id) {
			written.push(app.ui.rect_now(grid.dock()).raw());
		}
		written.extend(team::foot(app, id));
	}
	written.extend(park::caret(app));
	written.extend(park::pile(app));
	let lift = over(stage, pill, &written);
	if (lift - was).abs() < 0.5 {
		return;
	}
	app.desktop.progress.lift = lift;
	app.ui.style(root).var("--lift", Length::Px(lift.round()));
}

/// How far a pill as wide and high as `pill` rises from the foot of `stage` to
/// clear what is `written` under it, up to half the stage.
fn over(stage: Rect, pill: Rect, written: &[Rect]) -> f32 {
	let mut lift = 0.0f32;
	// From the lowest up: clearing one may put it over the next.
	let mut under: Vec<&Rect> = written
		.iter()
		.filter(|r| r.w > 0.0 && r.h > 0.0 && r.x < pill.right() && pill.x < r.right())
		.collect();
	under.sort_by(|a, b| b.bottom().total_cmp(&a.bottom()));
	for r in under {
		let foot = stage.bottom() - lift;
		if r.bottom() > foot - pill.h - 2.0 * CLEAR && r.y < foot {
			lift = lift.max(stage.bottom() - r.y);
		}
	}
	if lift > stage.h / 2.0 { 0.0 } else { lift }
}

#[cfg(test)]
mod tests {
	use super::*;

	fn job(id: u64, how: How, says: &str) -> Job {
		let steps = vec![Piece::Done, Piece::Now];
		Job { at: At::Team(id), how, steps, name: "ship it".into(), says: says.into() }
	}

	fn told(board: &Board) -> Vec<At> {
		board.shown(|_| false).iter().map(|job| job.at).collect()
	}

	#[test]
	fn it_opens_for_trouble_and_the_end_only() {
		let mut board = Board::default();
		let mut take = |how, says| board.take(vec![job(1, how, says)], |_| false);
		assert_eq!(take(How::Works, "reads"), None);
		assert_eq!(take(How::Works, "writes"), None, "a step that ends is quiet");
		assert_eq!(take(How::Trouble, "old logo or new?"), Some(At::Team(1)));
		assert_eq!(take(How::Trouble, "old logo or new?"), None, "once");
		assert_eq!(take(How::Trouble, "which font?"), Some(At::Team(1)), "another one");
		assert_eq!(take(How::Works, "writes"), None);
		assert_eq!(take(How::Done, "all of it"), Some(At::Team(1)));
		assert_eq!(told(&board), [At::Team(1)], "it stays until it is seen");
	}

	#[test]
	fn work_that_ended_unseen_waits_and_goes_once_it_was_looked_at() {
		let mut board = Board::default();
		board.take(vec![job(1, How::Done, "")], |_| false);
		assert!(told(&board).is_empty(), "it was over before");
		board.take(vec![job(1, How::Works, "")], |_| false);
		board.take(vec![job(1, How::Done, "")], |_| true);
		board.take(vec![job(1, How::Done, "")], |_| false);
		assert!(told(&board).is_empty(), "the user saw it end");
	}

	#[test]
	fn a_job_put_away_comes_back_with_news() {
		let mut board = Board::default();
		board.take(vec![job(1, How::Works, "a"), job(2, How::Works, "a")], |_| false);
		board.put_away(At::Team(1));
		assert_eq!(told(&board), [At::Team(2)]);
		board.take(vec![job(1, How::Works, "b"), job(2, How::Works, "b")], |_| false);
		assert_eq!(told(&board), [At::Team(2)], "a step is no news");
		board.take(vec![job(1, How::Works, "b"), job(2, How::Trouble, "?")], |_| false);
		board.take(vec![job(1, How::Trouble, "?"), job(2, How::Works, "b")], |_| false);
		assert_eq!(told(&board), [At::Team(1), At::Team(2)], "trouble first");
	}

	#[test]
	fn a_ring_has_a_piece_for_each_step_and_shares_for_many() {
		use Piece::{Done, Now, Waits};
		let kinds = |steps: &[Piece]| -> Vec<Piece> {
			ring(steps).into_iter().map(|(kind, _)| kind).collect()
		};
		assert_eq!(kinds(&[Done, Done, Now, Waits]), [Done, Done, Now]);
		let mut many = vec![Done; 12];
		many.extend([Now, Waits, Waits, Waits]);
		assert_eq!(kinds(&many), [Done, Now]);
		let (_, whole) = &ring(&[Done])[0];
		assert_eq!(whole.matches('A').count(), 2, "one step is a whole ring: {whole}");
	}

	#[test]
	fn it_rises_above_what_is_written_under_it() {
		let stage = Rect::new(0.0, 0.0, 1000.0, 600.0);
		let pill = Rect::new(330.0, 534.0, 340.0, 50.0);
		let composer = Rect::new(20.0, 500.0, 960.0, 100.0);
		assert_eq!(over(stage, pill, &[composer]), 100.0);
		let beside = Rect::new(700.0, 500.0, 300.0, 100.0);
		assert_eq!(over(stage, pill, &[beside]), 0.0, "it is not over that one");
		let caret = Rect::new(340.0, 470.0, 8.0, 16.0);
		assert_eq!(over(stage, pill, &[caret, composer]), 130.0, "nor over the next");
		let high = Rect::new(340.0, 100.0, 8.0, 16.0);
		assert_eq!(over(stage, pill, &[high]), 0.0);
	}
}
