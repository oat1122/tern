//! Jobs a team does at set times ([`crate::auto::job`]), in the button's panel:
//! the rows of the start form that say when one starts and what it may do
//! ([`Limits`]), its row in the list, and what became of its last round
//! ([`summary`]).

use std::{borrow::Cow, path::Path};

use jiff::{Timestamp, Zoned, civil};
use stencil_i18n::tr;
use stencil_kit::{FieldAction, Segmented, SegmentedAction, Select};
use tern_carly::schedule::{Days, When};

use super::*;
use crate::{
	auto::job::{Came, Job, Round, UNITS},
	team::alone::{self, Alone},
};

/// The units of Google Colab a round may be given.
const BUDGETS: [f32; 5] = [0.0, 5.0, UNITS, 20.0, 50.0];
/// The day of the week starts then: an earlier hour is still the night before.
const MORNING: i8 = 6;
/// The night starts then.
const EVENING: i8 = 20;

/// On which days a job starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum On {
	Every,
	Weekdays,
	Weekend,
	Once,
}

impl On {
	const ALL: [Self; 4] = [Self::Every, Self::Weekdays, Self::Weekend, Self::Once];

	/// Its place in [`Self::ALL`], as a value of the form.
	fn value(self) -> String {
		(self as usize).to_string()
	}

	fn words(self) -> Cow<'static, str> {
		match self {
			Self::Every => tr!("stage.team.every_day"),
			Self::Weekdays => tr!("stage.team.weekdays"),
			Self::Weekend => tr!("stage.team.weekend"),
			Self::Once => tr!("stage.team.once"),
		}
	}

	/// These days at `at`, from `now` on.
	fn at(self, at: civil::Time, now: &Zoned) -> Option<When> {
		let days = match self {
			Self::Every => Days::ALL,
			Self::Weekdays => Days::WEEKDAYS,
			Self::Weekend => Days(Days::ALL.0 & !Days::WEEKDAYS.0),
			Self::Once => {
				let next = When::Daily { at, days: Days::ALL }.next(None, now)?;
				return Some(When::Once(next));
			},
		};
		Some(When::Daily { at, days })
	}
}

/// The rows of the start form about a job.
pub(super) struct Limits {
	/// They count: the team starts at a time.
	pub later: bool,
	/// Each of them, hidden while the team starts now.
	rows:      Vec<NodeId>,
	/// Says what goes, or what is wrong with them.
	note:      NodeId,
	days:      SelectHandle<String>,
	time:      FieldHandle,
	files:     FieldHandle,
	units:     SelectHandle<String>,
}

/// What the rows say, once they make sense.
struct Set {
	when:  When,
	files: Vec<String>,
	units: f32,
}

impl Limits {
	/// Puts the rows into the start form's `root`; its button is still to come.
	pub fn mount(ui: &mut Document, root: NodeId) -> Self {
		let row = |ui: &mut Document, label: &str| {
			// Made by hand: `retain` keeps one node per place in the code.
			let row = ui.create(Tag::Div);
			ui.add_class(row, "tn-team-f");
			ui.append(root, row);
			ui!(retain ui, row => <span class="tn-team-q">{label}</span>);
			row
		};
		let start = row(ui, &tr!("stage.team.starts"));
		let choice = ui.mount_component::<Segmented>(
			start,
			Segmented::default()
				.option("now", tr!("stage.team.now"))
				.option("later", tr!("stage.team.at_a_time"))
				.class("mode-seg")
				.value("now"),
		);
		ui.set_attr(choice, "aria-label", tr!("stage.team.starts"));
		ui.on_action::<SegmentedAction>(choice, |doc, action| {
			let SegmentedAction::Select(value) = action;
			let later = value == "later";
			crate::view::defer(doc, move |app| {
				if let Some(form) = &mut app.desktop.team.form {
					form.limits.later = later;
				}
				check(app);
			});
			true
		});

		let when = row(ui, &tr!("stage.team.when"));
		let mut pair = NodeId::default();
		ui!(retain ui, when => <span class="tn-team-when" ref={&mut pair}/>);
		let days = Select::<String>::default()
			.label(tr!("stage.team.when"))
			.options(
				On::ALL
					.map(|on| SelectOption::new(on.value(), on.words()))
					.into(),
			)
			.value(On::Every.value())
			.mount_in(ui, pair);
		let field = |ui: &mut Document, parent, field: TextField| {
			let at = ui.mount_component::<TextField>(parent, field);
			let field = ui
				.component_state::<TextField>(at)
				.expect("mounted TextField")
				.field();
			ui.on_action::<FieldAction>(field.root, |doc, action| {
				if matches!(action, FieldAction::Input(_)) {
					crate::view::defer(doc, check);
				}
				false
			});
			field
		};
		let time = TextField::default()
			.label(tr!("stage.team.time"))
			.placeholder("02:00")
			.value("02:00");
		let time = field(ui, pair, time);

		let may = row(ui, &tr!("stage.team.may_change"));
		let files = TextField::default()
			.label(tr!("stage.team.may_change"))
			.placeholder(tr!("stage.team.whole_folder"));
		let files = field(ui, may, files);

		let most = row(ui, &tr!("stage.team.colab_limit"));
		let units = Select::<String>::default()
			.label(tr!("stage.team.colab_limit"))
			.options(
				BUDGETS
					.map(|units| SelectOption::new(units.to_string(), budget(units)))
					.into(),
			)
			.value(UNITS.to_string())
			.mount_in(ui, most);

		let mut note = NodeId::default();
		ui!(retain ui, root => <p class="tn-team-note" role="status" ref={&mut note}/>);
		Self { later: false, rows: vec![when, may, most], note, days, time, files, units }
	}

	/// What the rows say about a job in `dir`, or what is wrong with them.
	/// `members` do it.
	fn read(
		&self,
		ui: &Document,
		members: &[(Role, SelectHandle<String>)],
		dir: &Path,
		now: &Zoned,
	) -> Result<Set, String> {
		let mut commands = members.iter().filter_map(|(_, member)| member.value(ui));
		if commands.any(|command| !command.is_empty() && !alone::fits(&command)) {
			return Err(tr!("stage.team.has_to_ask").into_owned());
		}
		if !dir.ancestors().any(|dir| dir.join(".git").exists()) {
			return Err(tr!("stage.team.no_git").into_owned());
		}
		let files = files(&self.files.value(ui), dir)
			.map_err(|path| tr!("stage.team.not_there", path = path.as_str()))?;
		let on = self.days.value(ui).and_then(|on| on.parse::<usize>().ok());
		let on = on.map_or(On::Every, |on| On::ALL[on]);
		let when = time(&self.time.value(ui)).and_then(|at| on.at(at, now));
		let units = self
			.units
			.value(ui)
			.and_then(|units| units.parse().ok())
			.unwrap_or_default();
		Ok(Set { when: when.ok_or_else(|| tr!("stage.team.no_time").into_owned())?, files, units })
	}
}

/// The time of day `text` says: `2`, `2:30`, `02.30` or `0230`.
fn time(text: &str) -> Option<civil::Time> {
	let text = text.trim();
	let (hour, minute) = match text.split_once([':', '.']) {
		Some(parts) => parts,
		None if text.len() > 2 && text.is_ascii() => text.split_at(text.len() - 2),
		None => (text, "0"),
	};
	civil::Time::new(hour.parse().ok()?, minute.parse().ok()?, 0, 0).ok()
}

/// The paths in `dir` that `text` lists, with commas between them; one that is
/// not in there fails.
fn files(text: &str, dir: &Path) -> Result<Vec<String>, String> {
	let paths = text
		.split(',')
		.map(str::trim)
		.filter(|path| !path.is_empty());
	paths
		.map(|path| {
			let inside = Path::new(path).strip_prefix(dir).unwrap_or(Path::new(path));
			let own = inside.to_string_lossy().replace('\\', "/");
			let own = own
				.trim_start_matches("./")
				.trim_end_matches('/')
				.to_owned();
			let up = own.split('/').any(|part| part == "..");
			let there = inside.is_relative() && !up && dir.join(&own).exists();
			there.then_some(own).ok_or_else(|| path.to_owned())
		})
		.collect()
}

/// So many units, as an offer of the form and in a job's summary.
fn budget(units: f32) -> String {
	if units > 0.0 {
		tr!("stage.team.units_a_round", units = units.to_string())
	} else {
		tr!("stage.team.no_colab").into_owned()
	}
}

/// Shows what the start form asks for as it stands, and whether it can start.
pub(super) fn check(app: &mut Tern) {
	let Some(form) = &app.desktop.team.form else {
		return;
	};
	let (limits, ui) = (&form.limits, &mut app.ui);
	for &row in &limits.rows {
		ui.toggle_class(row, "off", !limits.later);
	}
	let blank = form.goal.value(ui).trim().is_empty();
	let set = limits
		.later
		.then(|| limits.read(ui, &form.members, &app.session.start_dir(), &now()));
	let wrong = matches!(set, Some(Err(_)));
	let note = match set {
		None => tr!("stage.team.how_it_starts").into_owned(),
		Some(Ok(_)) => tr!("stage.team.how_a_round_goes").into_owned(),
		Some(Err(why)) => why,
	};
	ui.set_text(limits.note, &note);
	ui.set_text(
		form.start,
		&if limits.later {
			tr!("stage.team.set_time")
		} else {
			tr!("stage.team.start")
		},
	);
	ui.set_attr(form.start, "disabled", blank || wrong);
	ui.toggle_class(form.start, "dis", blank || wrong);
}

/// Keeps the job the start form describes, and shows the list it is in then.
pub(super) fn keep(app: &mut Tern, goal: String, members: Vec<crew::Seat>) {
	let dir = app.session.start_dir();
	let form = app.desktop.team.form.as_ref();
	let set = form.map(|form| form.limits.read(&app.ui, &form.members, &dir, &now()));
	let Some(Ok(set)) = set else {
		return;
	};
	let Set { when, files, units } = set;
	let kept = app
		.session
		.add_job(goal, dir, members, files, Some(when), units);
	close(app);
	if let Err(error) = kept {
		failed(app, &error);
	} else {
		popup(app, list);
	}
	app.render();
}

pub(super) fn failed(app: &mut Tern, error: &str) {
	let title = tr!("stage.team.cannot_keep");
	stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, &title, error);
}

pub(in crate::view) fn now() -> Zoned {
	stencil_time::clock::now().to_zoned(stencil_time::clock::zone())
}

/// When `at` is, for someone who reads it `now`.
pub(in crate::view) fn moment(at: Timestamp, now: &Zoned) -> String {
	let at = at.to_zoned(now.time_zone().clone());
	let clock = at.strftime("%H:%M").to_string();
	let clock = clock.as_str();
	// The night belongs to the day before.
	let night = |time: &Zoned| {
		let late = time.hour() < MORNING;
		let day = if late {
			time.date().yesterday().unwrap_or(time.date())
		} else {
			time.date()
		};
		(late || time.hour() >= EVENING).then_some(day)
	};
	let days =
		|from: civil::Date, to: civil::Date| from.until(to).map_or(i32::MAX, |span| span.get_days());
	let tonight = night(now).unwrap_or(now.date());
	match night(&at).map(|night| days(tonight, night)) {
		Some(0) => return tr!("stage.team.tonight", time = clock),
		Some(-1) => return tr!("stage.team.last_night", time = clock),
		_ => {},
	}
	match days(now.date(), at.date()) {
		0 => tr!("stage.team.today", time = clock),
		1 => tr!("stage.team.tomorrow", time = clock),
		-1 => tr!("stage.team.yesterday", time = clock),
		-6..=6 => format!("{} {clock}", weekday(at.weekday())),
		_ => format!("{}/{} {clock}", at.day(), at.month()),
	}
}

fn weekday(day: civil::Weekday) -> Cow<'static, str> {
	match day {
		civil::Weekday::Monday => tr!("stage.team.mon"),
		civil::Weekday::Tuesday => tr!("stage.team.tue"),
		civil::Weekday::Wednesday => tr!("stage.team.wed"),
		civil::Weekday::Thursday => tr!("stage.team.thu"),
		civil::Weekday::Friday => tr!("stage.team.fri"),
		civil::Weekday::Saturday => tr!("stage.team.sat"),
		civil::Weekday::Sunday => tr!("stage.team.sun"),
	}
}

/// When `job` starts, in the words of the form.
fn times(job: &Job, now: &Zoned) -> String {
	match &job.when {
		Some(When::Daily { at, days }) => {
			let words = match *days {
				Days::ALL => tr!("stage.team.every_day"),
				Days::WEEKDAYS => tr!("stage.team.weekdays"),
				_ => tr!("stage.team.weekend"),
			};
			format!("{words} {}", at.strftime("%H:%M"))
		},
		Some(When::Once(at)) => moment(*at, now),
		_ => tr!("stage.team.by_hand").into_owned(),
	}
}

/// What became of `round`.
fn came(round: &Round) -> String {
	match round.came {
		Came::Started => tr!("stage.team.at_work").into_owned(),
		Came::Done => tr!("stage.team.came_done", done = round.done),
		Came::Partly => tr!("stage.team.came_partly", done = round.done, left = round.left),
		Came::Unmerged if round.left == 0 => tr!("stage.team.came_unmerged", done = round.done),
		Came::Unmerged => {
			tr!("stage.team.came_unmerged_partly", done = round.done, left = round.left)
		},
		Came::Nothing => tr!("stage.team.came_nothing").into_owned(),
		Came::Stopped => tr!("stage.team.came_stopped").into_owned(),
		Came::NoGit => tr!("stage.team.came_no_git").into_owned(),
		Came::Failed => tr!("stage.team.came_failed").into_owned(),
		Came::Missed => tr!("stage.team.came_missed").into_owned(),
		Came::Busy => tr!("stage.team.came_busy").into_owned(),
	}
}

/// What became of `round` of `job`, and when it was.
fn result(job: &Job, round: &Round, now: &Zoned) -> String {
	if round.came == Came::Started && job.waits {
		tr!("stage.team.waits_its_turn").into_owned()
	} else if round.came == Came::Started {
		came(round)
	} else {
		format!("{}: {}", moment(round.at, now), came(round))
	}
}

/// A job as its row in the list shows it.
pub(super) struct Row {
	pub id:   u32,
	pub icon: Icon,
	pub goal: String,
	/// What became of its last round.
	pub last: String,
	/// When the next one is.
	pub next: String,
}

/// The jobs' rows, the one that starts first on top and paused ones last.
pub(super) fn rows(session: &Session) -> Vec<Row> {
	let now = now();
	let mut jobs: Vec<&Job> = session.jobs().iter().collect();
	jobs.sort_by_key(|job| {
		let next = job.next(&now);
		(next.is_none(), next)
	});
	let row = |job: &&Job| Row {
		id:   job.id,
		icon: if job.paused { Icon::Pause } else { Icon::Clock },
		goal: first_line(&job.goal),
		last: job.rounds.first().map_or_else(
			|| {
				let dir = job.dir.file_name().unwrap_or(job.dir.as_os_str());
				tr!("stage.team.not_yet", dir = dir.to_string_lossy().into_owned())
			},
			|round| result(job, round, &now),
		),
		next: if job.paused {
			tr!("stage.team.paused_job").into_owned()
		} else {
			job.next(&now)
				.map_or_else(String::new, |at| moment(at, &now))
		},
	};
	jobs.iter().map(row).collect()
}

fn first_line(text: &str) -> String {
	text.lines().next().unwrap_or_default().to_owned()
}

/// The summary of a job, while it shows.
pub(super) struct Summary {
	view:       NodeId,
	job:        u32,
	/// Delete was clicked: it has to be clicked again.
	pub ending: bool,
	/// The round last read from disk, and its team.
	read:       Option<(Round, Option<Team>)>,
}

/// Fills the popover's `root` with what became of the job that was clicked.
pub(super) fn summary(app: &mut Tern, root: NodeId, job: u32) {
	let ui = &mut app.ui;
	let mut view = NodeId::default();
	ui!(retain ui, root => <div class="tn-team-sum" ref={&mut view}/>);
	app.desktop.team.summary = Some(Summary { view, job, ending: false, read: None });
	draw(app);
	if let Some(&back) = app.ui.tab_stops(view).first() {
		app.ui.focus(back);
	}
}

/// Draws the open summary.
pub(super) fn draw(app: &mut Tern) {
	let Some(Summary { view, job, ending, read }) = &mut app.desktop.team.summary else {
		return;
	};
	let Some(job) = app.session.jobs().iter().find(|kept| kept.id == *job) else {
		// Another window deleted it.
		crate::view::defer(&mut app.ui, |app| act(app, None, Action::List));
		return;
	};
	// Times gone by say less than what was done last.
	let ran = job.rounds.iter().find(|round| round.team.is_some());
	let missed = job.rounds.first().filter(|&first| Some(first) != ran);
	let live = ran
		.and_then(|round| round.team)
		.and_then(|id| app.session.team(id));
	if live.is_none()
		&& let Some(round) = ran
		&& read.as_ref().is_none_or(|(old, _)| old != round)
	{
		*read = Some((round.clone(), app.session.round_team(job, round)));
	}
	let kept = read.as_ref().and_then(|(_, team)| team.as_ref());
	let team = live.or(kept.filter(|_| ran.is_some()));
	let now = now();
	let scope = if job.files.is_empty() {
		tr!("stage.team.whole_folder").into_owned()
	} else {
		job.files.join(", ")
	};
	let scope = format!("{} · {scope} · {}", times(job, &now), budget(job.units));
	let says = missed
		.into_iter()
		.chain(ran)
		.map(|round| result(job, round, &now));
	let says: Vec<String> = says.collect();
	let done = |task: &&Task| task.state == TaskState::Done;
	let tasks = team.map_or(&[][..], |team| &team.tasks[..]);
	let passed: Vec<&Task> = tasks.iter().filter(done).collect();
	let decided: Vec<(String, &Task)> = tasks
		.iter()
		.flat_map(|task| task.decided.iter().map(move |what| (what.clone(), task)))
		.collect();
	let left: Vec<(&Task, String)> = team.map_or_default(|team| {
		let left = team.left_for_user();
		left
			.map(|(task, why)| {
				let note = task.note.trim();
				let why = if note.is_empty() {
					why.words().into_owned()
				} else {
					format!("{}: {note}", why.words())
				};
				(task, why)
			})
			.collect()
	});
	let words = team
		.filter(|team| !team.live())
		.and_then(|team| {
			let lead = |line: &&Line| line.from == Some(0) && line.to.is_none();
			let mut said = team.log.iter().rev().filter(lead);
			said.find(|line| line.said == Said::Words)
		})
		.map(|line| line.text.trim());
	let alone = team.and_then(|team| team.alone.as_ref());
	let spent = alone
		.map(|alone| alone.units)
		.filter(|units| units.spent > 0.0);
	let spent = spent.map(|units| {
		let most = format!("{:.1}", units.spent);
		if units.mixed {
			tr!("stage.team.spent_mixed", units = most.as_str())
		} else {
			tr!("stage.team.spent", units = most.as_str())
		}
	});
	let mut notes: Vec<String> = alone.map_or_default(|alone| {
		if live.is_some_and(Team::live) {
			Vec::new()
		} else {
			unmerged(alone)
		}
	});
	notes.extend(spent);
	notes.extend(alone.and_then(plans));
	let working = job.at_work().is_some();
	let (id, paused, ending) = (job.id, job.paused, *ending);
	let room = live.map(|team| team.id);
	let (ui, view) = (&mut app.ui, *view);
	ui!(patch ui, view =>
		<div class="tn-team-sum">
			<div class="tn-team-h">
				<button class="icon-btn" title={tr!("stage.team.back")} aria-label={tr!("stage.team.back")}
					on:click={Action::List}><i:arrow-left/></button>
				<h2 class="tn-team-t">{first_line(&job.goal)}</h2>
			</div>
			<p class="tn-team-note">{scope}</p>
			<div class="tn-team-body">
				for (i, said) in says.into_iter().enumerate(), key = i {
					<p class="tn-team-came">{said}</p>
				}
				if let Some(words) = words {
					<p class="tn-team-words">{words}</p>
				}
				if !passed.is_empty() {
					<h3 class="tn-team-sec">{tr!("stage.team.done")}</h3>
					for task in passed, key = task.id {
						<div class="tn-team-item">
							<span class="tn-team-mark good" aria-hidden="true"><i:check/></span>
							<span>{first_line(&task.text)}</span>
						</div>
					}
				}
				if !decided.is_empty() {
					<h3 class="tn-team-sec">{tr!("stage.team.decided")}</h3>
					for (i, (what, task)) in decided.into_iter().enumerate(), key = i {
						<div class="tn-team-item">
							<span class="tn-team-mark" aria-hidden="true">{task.id.to_string()}</span>
							<span>{what}</span>
						</div>
					}
				}
				if !left.is_empty() {
					<h3 class="tn-team-sec">{tr!("stage.team.left")}</h3>
					for (task, why) in left, key = task.id {
						<div class="tn-team-item">
							<span class="tn-team-mark" aria-hidden="true">{task.id.to_string()}</span>
							<span>{first_line(&task.text)}</span>
							<span class="tn-team-because">{why}</span>
						</div>
					}
				}
				for (i, note) in notes.into_iter().enumerate(), key = i {
					<p class="tn-team-note">{note}</p>
				}
			</div>
			<div class="tn-team-a">
				<button class="btn quiet" on:click={Action::Delete(id)}>
					{if ending { tr!("stage.team.delete_sure") } else { tr!("stage.team.delete") }}</button>
				if paused {
					<button class="btn" on:click={Action::Hold(id, false)}>{tr!("stage.team.resume_job")}</button>
				} else {
					<button class="btn" on:click={Action::Hold(id, true)}>{tr!("stage.team.pause_job")}</button>
				}
				if let Some(room) = room {
					<button class="btn" on:click={Action::Room(room)}>{tr!("stage.team.open_team")}</button>
				}
				if !working {
					<button class="btn accent" on:click={Action::Run(id)}>{tr!("stage.team.start_now")}</button>
				}
			</div>
		</div>
	);
}

/// What the user has to see to after a round, beside its tasks: finished work
/// that is not in the main branch and why, and machines that still run.
fn unmerged(alone: &Alone) -> Vec<String> {
	let mut notes = Vec::new();
	if alone.unmerged {
		notes.push(tr!("stage.team.unmerged").into_owned());
		if alone.work.is_some() && alone.main().is_none() {
			let branch = alone.branch.as_deref().unwrap_or("HEAD");
			notes.push(tr!("stage.team.not_on_main", branch = branch));
		}
	}
	if !alone.strays.is_empty() {
		notes.push(tr!("stage.team.strays", files = alone::listed(&alone.strays).as_str()));
	}
	if !alone.others.is_empty() {
		notes.push(tr!("stage.team.still_run", names = alone.others.join(", ").as_str()));
	}
	notes
}

/// How much of their plans the agents of a round had used at its end.
fn plans(alone: &Alone) -> Option<String> {
	let used = alone.plans.iter();
	let used: Vec<String> = used
		.map(|(agent, used)| format!("{} {used}%", Program::named(agent).label()))
		.collect();
	(!used.is_empty()).then(|| tr!("stage.team.plans_used", plans = used.join(", ").as_str()))
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{
		settings::{ReduceMotion, Settings},
		team::Act,
	};

	fn drawn(app: &mut Tern) {
		app.drain_deferred();
		app.render();
		app.ui.update(16.0);
	}

	fn all(app: &Tern, selector: &str) -> Vec<NodeId> {
		let found = app.ui.query_all_in(app.ui.root(), selector);
		found.expect("a selector")
	}

	/// What the nodes that match `selector` say.
	fn says(app: &Tern, selector: &str) -> String {
		let nodes = all(app, selector).into_iter();
		nodes
			.map(|node| app.ui.text_content(node))
			.collect::<Vec<_>>()
			.join("\n")
	}

	fn click(app: &mut Tern, selector: &str) {
		let nodes = all(app, selector);
		let &node = nodes.first().unwrap_or_else(|| panic!("no {selector}"));
		assert!(app.ui.click(node), "{selector}");
		drawn(app);
	}

	/// A window in `dir`.
	fn window(dir: &Path) -> Tern {
		let settings = Settings { reduce_motion: ReduceMotion::On, ..Settings::default() };
		let mut session = Session::new(settings, dir.to_owned(), true);
		for _ in 0..2 {
			session.new_tab();
		}
		let mut app = Tern::new(session);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		drawn(&mut app);
		app
	}

	/// A round of job 1 whose lead still works, with a task done and one left.
	fn round(session: &Session) -> Team {
		let panes: Vec<u64> = session.tabs.iter().map(|tab| tab.focus).collect();
		let mut team = Team::new("tidy up".into(), vec![
			(panes[0], "Lead".into(), Role::Lead),
			(panes[1], "Builder".into(), Role::Builder),
			(panes[2], "Reviewer".into(), Role::Reviewer),
		])
		.expect("a whole team")
		.by_itself(Alone::new(1, vec!["src".into()]));
		for (files, text) in [("src/a", "one page"), ("other", "new library")] {
			let (to, files) = ("Builder".into(), vec![files.into()]);
			let add = Act::Add { to, files, text: text.into() };
			team.act(panes[0], add).expect("the lead adds");
		}
		team.act(panes[0], Act::Ready).expect("a plan");
		team.see_to_itself();
		let note = || String::from("looked at it");
		let done = Act::Done { task: 1, note: note() };
		team.act(panes[1], done).expect("its task");
		let pass = Act::Pass { task: 1, note: note() };
		team.act(panes[2], pass).expect("in review");
		team
	}

	#[test]
	fn a_job_says_what_became_of_its_last_round_until_it_is_deleted() {
		let home = tempfile::tempdir().expect("a folder");
		let mut app = window(home.path());
		let team = round(&app.session);
		let last = Round {
			at:   stencil_time::clock::now(),
			came: Came::Partly,
			team: Some(team.id),
			done: 1,
			left: 1,
		};
		app.session.teams.push(team);
		let mut job = Job::new(1, "tidy up".into(), home.path().into(), Vec::new(), None, last.at);
		job.rounds = vec![last];
		app.session.pretend_jobs(vec![job]);
		toggle(&mut app);
		drawn(&mut app);
		let result = tr!("stage.team.came_partly", done = 1, left = 1);
		assert!(says(&app, ".tn-team-l").contains(&result), "{}", says(&app, ".tn-team"));

		click(&mut app, ".tn-team-row:last-of-type .tn-team-go");
		let summary = says(&app, ".tn-team-body");
		let outside = tr!("stage.team.aside_outside");
		for part in [&result, "one page", "new library", &*outside] {
			assert!(summary.contains(part), "{part} in {summary}");
		}

		click(&mut app, ".tn-team-a .quiet");
		assert_eq!(app.session.jobs().len(), 1, "it asks first");
		click(&mut app, ".tn-team-a .quiet");
		assert!(app.session.jobs().is_empty());
	}

	#[test]
	fn a_time_in_the_start_form_keeps_a_job_and_starts_no_team() {
		let home = tempfile::tempdir().expect("a folder");
		std::fs::create_dir_all(home.path().join("src")).expect("made");
		let mut app = window(home.path());
		app.session.agents.pretend(vec![agent()]);
		toggle(&mut app);
		drawn(&mut app);
		let form = |app: &mut Tern, time: &str, files: &str| {
			let form = app.desktop.team.form.as_ref().expect("the form");
			let (goal, limits) = (form.goal, &form.limits);
			let (at, may) = (limits.time, limits.files);
			goal.set_value(&mut app.ui, "tidy up");
			at.set_value(&mut app.ui, time);
			may.set_value(&mut app.ui, files);
			check(app);
			drawn(app);
			let start = app.desktop.team.form.as_ref().expect("the form").start;
			(!app.ui.has_class(start, "dis"), says(app, ".tn-team-note"))
		};
		assert!(form(&mut app, "", "nowhere").0, "a team that starts now has no limits");
		click(&mut app, ".tn-team-f .seg button:last-of-type");
		assert_eq!(form(&mut app, "2:30", "src"), (false, tr!("stage.team.no_git").into()));
		std::fs::create_dir(home.path().join(".git")).expect("made");
		let gone = tr!("stage.team.not_there", path = "nowhere");
		assert_eq!(form(&mut app, "2:30", "nowhere"), (false, gone));
		assert_eq!(form(&mut app, "25", "src"), (false, tr!("stage.team.no_time").into()));
		assert!(form(&mut app, "2:30", "src").0);

		click(&mut app, ".tn-team-a .accent");
		assert!(app.session.teams.is_empty());
		let [job] = app.session.jobs() else {
			panic!("one job");
		};
		assert_eq!((job.files.clone(), job.units), (vec!["src".into()], UNITS));
		let when = When::Daily { at: civil::time(2, 30, 0, 0), days: Days::ALL };
		assert_eq!(job.when, Some(when));
		assert_eq!(all(&app, ".tn-team-row").len(), 1, "the list has it");
	}

	fn agent() -> stencil_acp::catalog::Agent {
		use stencil_acp::catalog::{Agent, AgentIcon, Launch, Source};
		Agent {
			id:        "claude".into(),
			name:      "Claude Code".into(),
			cli:       None,
			cli_path:  None,
			launch:    Launch::Native { args: Vec::new() },
			source:    Source::BuiltIn,
			version:   None,
			icon:      AgentIcon::None,
			installed: None,
			available: true,
			typed:     false,
		}
	}

	/// Day `day` of a month at `hour`, where the clocks never change.
	fn at(day: i8, hour: i8) -> Zoned {
		civil::date(2027, 1, day)
			.at(hour, 0, 0, 0)
			.in_tz("Asia/Bangkok")
			.expect("a time")
	}

	#[test]
	fn a_time_is_named_as_people_do() {
		let says = |then: Zoned, now: &Zoned| moment(then.timestamp(), now);
		let noon = at(13, 12);
		let of = |day, hour| says(at(day, hour), &noon);
		assert_eq!(of(14, 2), tr!("stage.team.tonight", time = "02:00"));
		assert_eq!(of(13, 23), tr!("stage.team.tonight", time = "23:00"));
		assert_eq!(of(13, 2), tr!("stage.team.last_night", time = "02:00"));
		assert_eq!(of(12, 22), tr!("stage.team.last_night", time = "22:00"));
		assert_eq!(of(13, 15), tr!("stage.team.today", time = "15:00"));
		assert_eq!(of(14, 9), tr!("stage.team.tomorrow", time = "09:00"));
		assert_eq!(of(12, 9), tr!("stage.team.yesterday", time = "09:00"));
		assert_eq!(of(16, 2), format!("{} 02:00", tr!("stage.team.sat")));
		assert_eq!(of(30, 2), "30/1 02:00");
		let one = at(14, 1);
		assert_eq!(says(at(14, 2), &one), tr!("stage.team.tonight", time = "02:00"));
		assert_eq!(says(at(15, 2), &one), tr!("stage.team.tomorrow", time = "02:00"));
	}

	#[test]
	fn a_time_can_be_typed_in_short() {
		let at = |hour, minute| Some(civil::time(hour, minute, 0, 0));
		assert_eq!(time("2"), at(2, 0));
		assert_eq!(time(" 02:30 "), at(2, 30));
		assert_eq!(time("2.05"), at(2, 5));
		assert_eq!(time("0230"), at(2, 30));
		assert_eq!(time("230"), at(2, 30));
		for wrong in ["", "25:00", "2:75", "two", "2:"] {
			assert_eq!(time(wrong), None, "{wrong:?}");
		}
	}

	#[test]
	fn a_job_may_only_be_given_what_is_in_its_folder() {
		let home = tempfile::tempdir().expect("a folder");
		let dir = home.path();
		std::fs::create_dir_all(dir.join("src/pages")).expect("made");
		let whole = format!("{}, ./src/", dir.join("src/pages").display());
		assert_eq!(files(&whole, dir), Ok(vec!["src/pages".into(), "src".into()]));
		assert_eq!(files(" , ", dir), Ok(Vec::new()));
		assert_eq!(files("src, src/page", dir), Err("src/page".into()));
		assert_eq!(files("../x", dir), Err("../x".into()));
		assert_eq!(files("/", dir), Err("/".into()));
	}
}
