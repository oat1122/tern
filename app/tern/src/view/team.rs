//! The Agent team panel under the tab bar's button (`styles/team.css`).
//!
//! Without a team at work it starts one: the goal, and which agent leads,
//! builds and reviews ([`Session::start_team`]). While one works it is a room:
//! the members at their desks along the top, each a robot that types while it
//! works, says there what it last said and has its letters flown to it
//! ([`super::letters`]); under them what they told each other as a chat
//! ([`Team::log`]) beside the tasks, and a field that writes to the lead
//! ([`Team::say`]). A robot opens its agent's block.
//!
//! The button wears a dot while the team waits on the user, and a toast says
//! so once when that starts.

use std::borrow::Cow;

use stencil_i18n::tr;
use stencil_kit::{
	FieldAction, FieldHandle, Popover, PopoverAnchor, PopoverDismiss, PopoverFocus, PopoverHandle,
	Select, SelectHandle, SelectOption, SubmitPolicy, TextArea, TextAreaAction, TextAreaHandle,
	TextField, ToastLevel,
};
use stencil_math::Vec2;
use stencil_ui::{
	Document, EventKind, Key, NodeId, Sheet, Tag, placement::Side, sheet, top_layer::KeyScope, ui,
};
use tern_icons::Icon;

use super::{
	Tern,
	agent_tiles::{self, Offer},
	reactive::{self, Change, Phase, Reaction},
};
use crate::{
	session::Session,
	team::{Line, Need, Phase as TeamPhase, Role, Said, Stuck, Task, TaskState, Team},
};

const SHEET: Sheet = sheet!("../../styles/team.css");
/// The panel's sheet host.
const HOST: &str = "tn-team";

/// The panel's state.
#[derive(Default)]
pub struct Panel {
	/// The tab bar's button.
	button:  Option<NodeId>,
	popover: Option<PopoverHandle>,
	/// The start form, while it shows.
	form:    Option<Form>,
	/// The room, while it shows.
	room:    Option<Room>,
	/// Its desks are folded to a row of names, and its tasks to their rings.
	folded:  [bool; 2],
	/// What the team waited on the user for at the last look.
	need:    Option<Need>,
	/// How many lines its chat had then.
	lines:   usize,
	/// Someone wrote to the user since the room was last open.
	unread:  bool,
}

/// The start form's fields.
struct Form {
	goal:    TextAreaHandle,
	start:   NodeId,
	members: Vec<(Role, SelectHandle<String>)>,
}

/// The parts of the room that outlive a change of the team.
struct Room {
	/// Holds what [`sync`] draws.
	view:  NodeId,
	/// The row with the field.
	foot:  NodeId,
	field: FieldHandle,
	/// How many lines the chat had at the last look.
	lines: usize,
	/// The long lines shown whole.
	whole: Vec<usize>,
	/// A line is about to change its length: the chat stays where it is.
	keep:  bool,
}

/// What the panel's controls do.
#[derive(Clone, Copy)]
enum Action {
	Start,
	/// Shows the start form in place of an ended team.
	Again,
	Approve,
	Pause(bool),
	Stop,
	/// Takes a task out of the plan.
	Drop(u32),
	/// Lets a blocked task go on.
	Go(u32),
	/// Shows a member's block.
	Show(u64),
	/// Sends the field's text to the team.
	Say,
	/// Shows a long line whole, or cuts it again.
	Whole(usize),
	/// Folds a part of the room ([`Panel::folded`]), or opens it.
	Fold(usize),
}

struct View;

impl Reaction for View {
	type Props = ();

	const PHASE: Phase = Phase::Overlays;

	fn react(app: &mut Tern, _: NodeId, _: &(), _: Change) {
		sync(app);
	}
}

/// Takes the tab bar's `button` and follows the team from there.
pub(super) fn install(app: &mut Tern, button: NodeId) {
	app.desktop.team.button = Some(button);
	reactive::install::<View>(&mut app.ui, button, ());
	app.ui.attach_component_sheets(button, HOST, &[SHEET]);
}

/// Opens the panel, or closes it.
pub fn toggle(app: &mut Tern) {
	if let Some(popover) = app.desktop.team.popover.take() {
		popover.close(&mut app.ui);
		closed(app);
		return;
	}
	super::menus::close(app);
	super::palette::close(app);
	// Layouts without the bar's tools and narrow windows draw no button.
	let button = app
		.desktop
		.team
		.button
		.filter(|&button| app.ui.box_size(button).w > 0.0);
	let popover = Popover::new()
		.prefer(Side::Below)
		.dismiss(PopoverDismiss::Light { invoker: button })
		.focus(PopoverFocus::Restore)
		.role("dialog", tr!("stage.team.agent_team"))
		.anchor(PopoverAnchor::Node(button.unwrap_or(app.tabbar.tabs)));
	let handle = popover.open_window_with(&mut app.ui, |doc| {
		super::defer(doc, |app| {
			app.desktop.team.popover = None;
			closed(app);
		});
	});
	let ui = &mut app.ui;
	// Esc closes the panel rather than stops the chat behind it.
	ui.set_layer_key_scope(handle.root, KeyScope::Back);
	ui.add_class(handle.root, "tn-team");
	ui.attach_component_sheets(handle.root, HOST, &[SHEET]);
	ui.on_action::<Action>(handle.root, |doc, action| {
		let action = *action;
		super::defer(doc, move |app| act(app, action));
		true
	});
	if let Some(button) = button {
		ui.set_attr(button, "aria-expanded", "true");
	}
	app.desktop.team.popover = Some(handle);
	if app.session.team.is_some() {
		let root = app.desktop.team.popover.as_ref().map(|p| p.root);
		room(app, root);
	} else {
		form(app);
	}
}

/// Fills the panel's `root` with the team's room.
fn room(app: &mut Tern, root: Option<NodeId>) {
	let Some(root) = root else {
		return;
	};
	let ui = &mut app.ui;
	ui.add_class(root, "tn-team-room");
	let (mut view, mut foot) = (NodeId::default(), NodeId::default());
	ui!(retain ui, root => <div class="tn-team-view" ref={&mut view}/>);
	ui!(retain ui, root => <div class="tn-team-foot" ref={&mut foot}/>);
	ui.on_event(view, EventKind::KeyDown, move |doc, ev| {
		let Some(log) = chat(doc, view).filter(|&log| doc.focused() == Some(log)) else {
			return;
		};
		let (at, end) = (doc.node(log).scroll[1], doc.max_scroll(log)[1]);
		let to = match ev.key {
			Some(Key::Up) => at - 40.0,
			Some(Key::Down) => at + 40.0,
			Some(Key::PageUp) => at - doc.client_size(log).h,
			Some(Key::PageDown) => at + doc.client_size(log).h,
			Some(Key::Home) => 0.0,
			Some(Key::End) => end,
			_ => return,
		};
		doc.set_scroll(log, 0.0, to.clamp(0.0, end));
		ev.prevent();
		ev.stop();
	});
	let field = ui.mount_component::<TextField>(
		foot,
		TextField::default()
			.placeholder(tr!("stage.team.say_placeholder"))
			.label(tr!("stage.team.say_placeholder")),
	);
	let field = ui
		.component_state::<TextField>(field)
		.expect("mounted TextField")
		.field();
	ui!(retain ui, foot =>
		<button class="icon-btn" title={tr!("stage.team.say")} aria-label={tr!("stage.team.say")}
			on:click={Action::Say}><i:arrow-up/></button>
	);
	ui.on_action::<FieldAction>(field.root, |doc, action| {
		let sends = matches!(action, FieldAction::Submit(_));
		if sends {
			super::defer(doc, |app| act(app, Action::Say));
		}
		sends
	});
	app.desktop.team.room =
		Some(Room { view, foot, field, lines: 0, whole: Vec::new(), keep: false });
	sync(app);
}

/// The chat in the room's `view`, once it is drawn.
fn chat(ui: &Document, view: NodeId) -> Option<NodeId> {
	let found = ui.query_all_in(view, ".tn-team-log").ok()?;
	found.first().copied()
}

fn closed(app: &mut Tern) {
	app.desktop.team.form = None;
	app.desktop.team.room = None;
	if let Some(button) = app.desktop.team.button {
		app.ui.set_attr(button, "aria-expanded", "false");
	}
}

/// Opens the panel, if closed.
pub(super) fn open(app: &mut Tern) {
	if !shown(app) {
		toggle(app);
	}
}

/// Whether the panel is open.
pub(super) fn shown(app: &Tern) -> bool {
	app.desktop.team.popover.is_some()
}

/// Closes the panel, if open.
fn close(app: &mut Tern) {
	if app.desktop.team.popover.is_some() {
		toggle(app);
	}
}

fn clear(ui: &mut Document, root: NodeId) {
	while let Some(&child) = ui.children(root).last() {
		ui.remove(child);
	}
}

/// Who leads and reviews by default, the first one installed.
const THINKERS: [&str; 3] = ["claude", "omp", "codex"];
/// Who builds by default.
const MAKERS: [&str; 3] = ["codex", "claude", "omp"];

/// The command of the first of `ids` offered, else of the first offer.
fn pick(offers: &[Offer], ids: &[&str]) -> String {
	ids.iter()
		.find_map(|id| offers.iter().find(|o| o.id == *id))
		.unwrap_or(&offers[0])
		.command
		.clone()
}

/// The members with a name each, one word as the agents type them in
/// `tern team send`.
fn named(chosen: Vec<(Role, String)>) -> Vec<(String, Role, String)> {
	let builders = chosen.iter().filter(|m| m.0 == Role::Builder).count();
	let mut nth = 0;
	chosen
		.into_iter()
		.map(|(role, command)| {
			let name = match role {
				Role::Lead => String::from("Lead"),
				Role::Reviewer => String::from("Reviewer"),
				Role::Builder if builders == 1 => String::from("Builder"),
				Role::Builder => {
					nth += 1;
					format!("Builder{nth}")
				},
			};
			(name, role, command)
		})
		.collect()
}

/// The builders and the reviewer an agent asks for, of the agents `offers`
/// holds; it names them by name or id, or leaves the choice to Tern.
///
/// # Errors
/// An agent not offered; the error lists those that are, for the agent.
fn crew(
	offers: &[Offer],
	with: &[String],
	reviewer: Option<&str>,
) -> Result<Vec<(String, Role, String)>, String> {
	if offers.is_empty() {
		return Err(String::from("no agent is installed; the user adds one in Settings › Agents"));
	}
	let find = |name: &str| {
		offers
			.iter()
			.find(|o| o.id.eq_ignore_ascii_case(name) || o.name.eq_ignore_ascii_case(name))
			.map(|o| o.command.clone())
			.ok_or_else(|| {
				let known: Vec<&str> = offers.iter().map(|o| o.id.as_str()).collect();
				format!("there is no agent {name}; installed: {}", known.join(", "))
			})
	};
	let mut chosen = Vec::new();
	for name in with {
		chosen.push((Role::Builder, find(name)?));
	}
	if chosen.is_empty() {
		chosen.push((Role::Builder, pick(offers, &MAKERS)));
	}
	let reviewer = match reviewer {
		Some(name) => find(name)?,
		None => pick(offers, &THINKERS),
	};
	chosen.push((Role::Reviewer, reviewer));
	Ok(named(chosen))
}

/// Starts a team led by the agent in block `lead`, as it asked
/// ([`crate::team::Act::Start`]).
///
/// # Errors
/// What keeps the team from starting, worded for the agent.
pub(super) fn start_led(
	app: &mut Tern,
	lead: u64,
	goal: String,
	with: &[String],
	reviewer: Option<&str>,
) -> Result<(), String> {
	if !crate::session::hosts::on_this_machine(app.session.current_host()) {
		return Err(String::from("a team works on this computer only, not on a remote host"));
	}
	let others = crew(&agent_tiles::offers(&app.session.agents), with, reviewer)?;
	app.session.lead_team(lead, goal, others)?;
	Ok(())
}

/// Fills the panel with the start form.
fn form(app: &mut Tern) {
	let Some(root) = app.desktop.team.popover.as_ref().map(|p| p.root) else {
		return;
	};
	let offers = agent_tiles::offers(&app.session.agents);
	let here = crate::session::hosts::on_this_machine(app.session.current_host());
	app.desktop.team.room = None;
	let ui = &mut app.ui;
	ui.remove_class(root, "tn-team-room");
	clear(ui, root);
	if offers.is_empty() || !here {
		let why = if here {
			tr!("stage.team.no_agents")
		} else {
			tr!("stage.team.not_on_a_remote_host")
		};
		ui!(retain ui, root => <p class="tn-team-note">{why}</p>);
		return;
	}
	ui!(retain ui, root => <h2 class="tn-team-t">{tr!("stage.team.agent_team")}</h2>);
	let area = ui.mount_component::<TextArea>(
		root,
		TextArea::default()
			.placeholder(tr!("stage.team.goal_placeholder"))
			.label(tr!("stage.team.goal"))
			.min_rows(3)
			.max_rows(8)
			.submit_policy(SubmitPolicy::Never),
	);
	let goal = ui
		.component_state::<TextArea>(area)
		.expect("mounted TextArea")
		.area();
	let rows = [
		(Role::Lead, tr!("stage.team.lead"), Some(pick(&offers, &THINKERS))),
		(Role::Builder, tr!("stage.team.builder"), Some(pick(&offers, &MAKERS))),
		(Role::Builder, tr!("stage.team.second_builder"), None),
		(Role::Reviewer, tr!("stage.team.reviewer"), Some(pick(&offers, &THINKERS))),
	];
	let mut members = Vec::new();
	for (role, label, chosen) in rows {
		// Made by hand: `retain` keeps one node per place in the code.
		let row = ui.create(Tag::Div);
		ui.add_class(row, "tn-team-f");
		ui.append(root, row);
		ui!(retain ui, row => <span class="tn-team-q">{label.as_ref()}</span>);
		let nobody = chosen
			.is_none()
			.then(|| SelectOption::new(String::new(), tr!("stage.team.nobody")));
		let options = nobody
			.into_iter()
			.chain(
				offers
					.iter()
					.map(|o| SelectOption::new(o.command.clone(), o.name.clone()).icon(o.icon)),
			)
			.collect();
		let select = Select::<String>::default().label(label).options(options);
		let handle = select.value(chosen.unwrap_or_default()).mount_in(ui, row);
		members.push((role, handle));
	}
	ui!(retain ui, root => <p class="tn-team-note">{tr!("stage.team.how_it_starts")}</p>);
	let mut start = NodeId::default();
	ui!(retain ui, root =>
		<div class="tn-team-a"><button class="btn accent dis" ref={&mut start} disabled={true}
			on:click={Action::Start}>{tr!("stage.team.start")}</button></div>
	);
	ui.on_action::<TextAreaAction>(goal.root, |doc, action| {
		let TextAreaAction::Input(text) = action;
		let blank = text.trim().is_empty();
		super::defer(doc, move |app| {
			if let Some(form) = &app.desktop.team.form {
				app.ui.set_attr(form.start, "disabled", blank);
				app.ui.toggle_class(form.start, "dis", blank);
			}
		});
		true
	});
	goal.focus(ui);
	app.desktop.team.form = Some(Form { goal, start, members });
}

/// Starts the team the form describes.
fn start(app: &mut Tern) {
	let Some(form) = &app.desktop.team.form else {
		return;
	};
	let goal = form.goal.value(&app.ui);
	if goal.trim().is_empty() {
		return;
	}
	let chosen: Vec<(Role, String)> = form
		.members
		.iter()
		.filter_map(|(role, select)| Some((*role, select.value(&app.ui)?)))
		.filter(|(_, command)| !command.is_empty())
		.collect();
	let members = named(chosen);
	close(app);
	if let Err(error) = app.session.start_team(goal, members) {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&tr!("stage.team.cannot_start"),
			error,
		);
	}
	app.render();
}

fn with_team(session: &mut Session, change: impl FnOnce(&mut Team)) {
	if let Some(team) = &mut session.team {
		change(team);
	}
}

fn act(app: &mut Tern, action: Action) {
	let session: &mut Session = &mut app.session;
	match action {
		Action::Start => return start(app),
		Action::Again => return form(app),
		Action::Stop => {
			for pane in session.stop_team() {
				if let Err(error) = crate::plugins::ops::agents::interrupt(app, pane) {
					tracing::warn!(pane, error, "cannot interrupt a team's agent");
				}
			}
		},
		Action::Show(pane) => {
			session.focus(pane);
			close(app);
		},
		Action::Approve => with_team(session, Team::approve_plan),
		Action::Pause(paused) => with_team(session, |team| team.set_paused(paused)),
		Action::Drop(task) => with_team(session, |team| team.drop_task(task)),
		Action::Go(task) => with_team(session, |team| team.unblock(task, "")),
		Action::Say => {
			let Some(room) = &app.desktop.team.room else {
				return;
			};
			let field = room.field;
			let text = field.value(&app.ui);
			let heard = app
				.session
				.team
				.as_mut()
				.is_some_and(|team| team.say(&text));
			if !heard {
				return;
			}
			field.set_value(&mut app.ui, "");
		},
		Action::Fold(part) => {
			let folded = &mut app.desktop.team.folded[part];
			*folded = !*folded;
		},
		Action::Whole(line) => {
			let Some(room) = &mut app.desktop.team.room else {
				return;
			};
			room.keep = true;
			if room.whole.contains(&line) {
				room.whole.retain(|&other| other != line);
			} else {
				room.whole.push(line);
			}
		},
	}
	app.render();
	// Nothing else wakes a quiet window to hand out what this freed.
	app.poll();
}

/// Why something stopped, in the user's language when Tern says so and not an
/// agent, whose words are `text`.
fn why(team: &Team, stuck: Option<Stuck>, text: &str) -> String {
	match stuck {
		Some(Stuck::Silent(at)) => tr!("stage.team.ended_silently", who = part(team, at)),
		Some(Stuck::Left(at)) => tr!("stage.team.no_longer_runs", who = part(team, at)),
		None => text.to_owned(),
	}
}

/// The class and word of a task's state.
fn state(task: &Task) -> (&'static str, Cow<'static, str>) {
	match task.state {
		TaskState::Proposed => ("todo", tr!("stage.team.proposed")),
		TaskState::Todo => ("todo", tr!("stage.team.todo")),
		TaskState::Working => ("run", tr!("stage.team.working")),
		TaskState::Review => ("run", tr!("stage.team.review")),
		TaskState::Done => ("done", tr!("stage.team.done")),
		TaskState::Blocked => ("ask", tr!("stage.team.blocked")),
	}
}

/// What the team of block `pane` waits on the user with: the tasks of the plan
/// a line each, or the first stuck task and all it says it needs.
pub(super) fn waiting(session: &Session, pane: u64, need: Need) -> Vec<String> {
	let Some(team) = session
		.team
		.iter()
		.find(|team| team.member_of(pane).is_some())
	else {
		return Vec::new();
	};
	let line =
		|task: &Task, what: &str| format!("{} · {} · {what}", task.id, part(team, task.owner));
	match need {
		Need::Approval => team
			.tasks
			.iter()
			.filter(|task| task.state == TaskState::Proposed)
			.map(|task| line(task, task.text.lines().next().unwrap_or_default()))
			.collect(),
		Need::Blocked => team.blocked().map_or_default(|task| {
			let why = why(team, task.stuck, &task.note);
			let mut lines = why.lines();
			let first = line(task, lines.next().unwrap_or_default());
			std::iter::once(first)
				.chain(lines.map(str::to_owned))
				.collect()
		}),
		Need::Paused | Need::Stalled => Vec::new(),
	}
}

/// What the user should know of the team as a whole; `None` when its members
/// and tasks, unless those are `folded`, say it all.
fn status(team: &Team, folded: bool) -> Option<Cow<'static, str>> {
	match team.phase {
		TeamPhase::Finished => Some(tr!("stage.team.finished")),
		TeamPhase::Stopped => Some(tr!("stage.team.stopped")),
		// A blocked task's own row says so.
		_ => team
			.needs_user()
			.filter(|&n| folded || n != Need::Blocked)
			.map(Need::words),
	}
}

/// How a member shows on the team's path.
#[derive(Debug, PartialEq, Eq)]
enum Turn {
	/// Its part is on now.
	On,
	/// Its part is done, or was.
	Past,
	/// Nothing to do yet.
	Idle,
}

/// Where member `at` stands, and that in words.
fn turn(team: &Team, at: usize) -> (Turn, Cow<'static, str>) {
	let member = &team.members[at];
	if member.gone {
		return (Turn::Idle, tr!("stage.team.closed"));
	}
	let moving = matches!(team.phase, TeamPhase::Planning | TeamPhase::Running);
	let on = if moving && team.at_work(at) {
		Turn::On
	} else {
		Turn::Idle
	};
	let with = |state| {
		team
			.tasks
			.iter()
			.find(|t| t.state == state && (member.role == Role::Reviewer || t.owner == at))
	};
	match member.role {
		// It asked the user something.
		Role::Lead if team.phase == TeamPhase::Planning && !team.ready && on == Turn::Idle => {
			(on, tr!("stage.team.waits_for_you"))
		},
		Role::Lead if team.phase == TeamPhase::Planning && !team.ready => {
			(on, tr!("stage.team.plans"))
		},
		_ if team.answers(at) => (on, tr!("stage.team.answers")),
		Role::Lead => (Turn::Past, tr!("stage.team.planned")),
		Role::Builder if let Some(task) = with(TaskState::Working) => {
			(on, tr!("stage.team.works_on", task = task.id).into())
		},
		Role::Reviewer if let Some(task) = with(TaskState::Review) => {
			(on, tr!("stage.team.checks", task = task.id).into())
		},
		_ if team.phase == TeamPhase::Finished => (Turn::Past, tr!("stage.team.done")),
		_ => (Turn::Idle, tr!("stage.team.waits")),
	}
}

/// What a member last wrote to the user from line `seen` of the chat on: who,
/// and the first words. The goal, the first line, is no letter.
fn letter(team: &Team, seen: usize) -> Option<(String, String)> {
	let new = team.log.iter().skip(seen.max(1));
	new.rev()
		.filter(|line| line.to.is_none() && line.said == Said::Words)
		.find_map(|line| {
			let words = line.text.lines().next().unwrap_or_default();
			Some((part(team, line.from?), words.to_owned()))
		})
}

/// What a screen reader calls `task`: its row may be folded to its ring.
fn called(task: &Task) -> String {
	let title = task.text.lines().next().unwrap_or_default();
	format!("{}. {title} · {}", task.id, state(task).1)
}

/// What the user reads for member `at`: its part, numbered as in its name
/// when it shares it.
fn part(team: &Team, at: usize) -> String {
	let member = &team.members[at];
	let part = match member.role {
		Role::Lead => tr!("stage.team.lead_name"),
		Role::Builder => tr!("stage.team.builder"),
		Role::Reviewer => tr!("stage.team.reviewer_name"),
	};
	let nth = member
		.name
		.trim_start_matches(|c: char| !c.is_ascii_digit());
	if nth.is_empty() {
		part.into_owned()
	} else {
		format!("{part} {nth}")
	}
}

/// The files a task may change, by name: the folders they are in are the
/// agents' to know.
fn files(task: &Task) -> String {
	let names: Vec<&str> = task
		.files
		.iter()
		.map(|file| {
			let file = file.trim_end_matches('/');
			file.rsplit('/').next().unwrap_or(file)
		})
		.collect();
	names.join(", ")
}

/// The most characters of a line the chat shows before it is asked for the
/// rest: more than its eight rows hold.
const SHORT: usize = 640;

/// Whether `text` is cut in the chat until asked for.
fn long(text: &str) -> bool {
	text.chars().count() > SHORT || text.lines().count() > 8
}

/// What stands over a line in the chat: who says it to whom, and on what.
fn head(team: &Team, line: &Line) -> String {
	let name = |at: Option<usize>| {
		at.map_or_else(|| tr!("stage.team.you").into_owned(), |at| part(team, at))
	};
	let who = match (line.said, line.to) {
		// To nobody in particular.
		(Said::Problem, _) => name(line.from),
		_ => tr!("stage.team.to", from = name(line.from), to = name(line.to)),
	};
	let what = match line.said {
		Said::Words | Said::Plan | Said::Approved | Said::GoOn(_) => return who,
		Said::Task(task) => tr!("stage.team.task_no", task = task),
		Said::Done(task) => tr!("stage.team.hands_in", task = task),
		Said::Passed(task) => tr!("stage.team.passes", task = task),
		Said::Back(task) => tr!("stage.team.sends_back", task = task),
		Said::Blocked(task) => tr!("stage.team.is_stuck", task = task),
		Said::Dropped(task) => tr!("stage.team.takes_back", task = task),
		Said::Problem => tr!("stage.team.found_problem").into_owned(),
	};
	format!("{who} · {what}")
}

/// A line that is an event rather than words, told across the chat.
fn event(line: &Line) -> Option<String> {
	match line.said {
		Said::Plan => Some(tr!("stage.team.plan_in").into_owned()),
		Said::Approved => Some(tr!("stage.team.approved").into_owned()),
		Said::GoOn(task) => Some(tr!("stage.team.goes_on", task = task)),
		_ => None,
	}
}

/// How a line came out, for its glyph's colour.
const fn outcome(said: Said) -> &'static str {
	match said {
		Said::Passed(_) => "tn-team-who good",
		Said::Back(_) | Said::Blocked(_) | Said::Problem => "tn-team-who odd",
		_ => "tn-team-who",
	}
}

/// The classes of member `at`'s robot.
fn looks(team: &Team, at: usize) -> String {
	let role = match team.members[at].role {
		Role::Lead => "lead",
		Role::Builder => "builder",
		Role::Reviewer => "reviewer",
	};
	let does = match turn(team, at).0 {
		Turn::On => "on",
		Turn::Past => "past",
		Turn::Idle => "idle",
	};
	format!("tn-team-bot {role} {does}")
}

/// The middle of the robot of the agent in block `pane`, in viewport pixels,
/// while the room shows it: its letters fly there.
pub(super) fn seat(app: &mut Tern, pane: u64) -> Option<Vec2> {
	let room = app.desktop.team.room.as_ref()?;
	let at = app.session.team.as_ref()?.member_of(pane)?;
	let bots = app
		.ui
		.query_all_in(room.view, ".tn-team-seat .tn-team-bot")
		.ok()?;
	let rect = app.ui.rect(*bots.get(at)?).raw();
	(rect.w > 0.0).then(|| Vec2::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0))
}

/// Puts the team on the button and, while open, in the panel.
fn sync(app: &mut Tern) {
	let team = app.session.team.as_ref();
	let needs = team.and_then(Team::needs_user);
	let waiting = needs.is_some();
	let panel = &mut app.desktop.team;
	let shut = panel.popover.is_none();
	let was = std::mem::replace(&mut panel.need, needs);
	let lines = team.map_or(0, |team| team.log.len());
	let seen = std::mem::replace(&mut panel.lines, lines);
	let letter = team
		.filter(|_| shut)
		.and_then(|team| letter(team, if seen > lines { 0 } else { seen }));
	panel.unread = shut && lines > 0 && (panel.unread || letter.is_some());
	if let Some(button) = panel.button {
		app.ui
			.toggle_class(button, "tn-team-waits", waiting || panel.unread);
	}
	if let Some((from, words)) = letter {
		stencil_kit::toast_level(&mut app.ui, ToastLevel::Info, &from, &words);
	}
	if needs != was {
		// A card asks for it ([`crate::needs`]); the inbox keeps it, and the
		// system tells it, unless the open panel is in sight.
		let said = needs
			.filter(|_| shut || !app.session.window_focused)
			.map(|needs| needs.words().into_owned());
		super::defer(&mut app.ui, |app| {
			app.session.team_waits(said);
			app.render();
		});
	}
	let [desks, side] = app.desktop.team.folded;
	let (Some(room), Some(team)) = (&mut app.desktop.team.room, &app.session.team) else {
		return;
	};
	// What the arrow of a part does next.
	let lid = |folded: bool| {
		if folded {
			tr!("stage.team.unfold")
		} else {
			tr!("stage.team.fold")
		}
	};
	let (view, foot) = (room.view, room.foot);
	let ui = &mut app.ui;
	let heard = team.live() && team.members.iter().any(|m| !m.gone);
	ui.toggle_class(foot, "off", !heard);
	if team.log.len() < room.lines {
		// Another team took the place of the one that ended.
		room.lines = 0;
		room.whole.clear();
	}
	// The chat stays at its end unless the user went up to read.
	let below = !room.keep
		&& chat(ui, view).is_none_or(|log| ui.node(log).scroll[1] >= ui.max_scroll(log)[1] - 24.0);
	if room.keep {
		// Another look may come before that line has its new length.
		ui.after_layout(view, |doc| {
			super::defer(doc, |app| {
				if let Some(room) = &mut app.desktop.team.room {
					room.keep = false;
				}
			});
		});
	}
	let mine = team
		.log
		.get(room.lines..)
		.is_some_and(|new| new.iter().any(|line| line.from.is_none()));
	room.lines = team.log.len();
	let whole = &room.whole;

	// In the plan's order, so a task keeps its place as it moves on; only one
	// that waits for the user comes first.
	let mut tasks: Vec<&Task> = team.tasks.iter().collect();
	tasks.sort_by_key(|t| t.state != TaskState::Blocked);
	let count = tasks.len();
	let done = tasks.iter().filter(|t| t.state == TaskState::Done).count();
	let paused = team.phase == TeamPhase::Paused;
	let goal = team.goal.lines().next().unwrap_or_default();
	let seats = 0..team.members.len();
	let icon = |at: usize| {
		let pane = app.session.pane(team.members[at].pane);
		let command = pane.and_then(|p| p.agent.command.as_deref());
		agent_tiles::icon_of(command.unwrap_or_default())
	};
	// What its program says it does right now tells more than its part.
	let does = |at: usize| {
		let (turn, words) = turn(team, at);
		let now = app
			.session
			.pane(team.members[at].pane)
			.filter(|_| turn == Turn::On)
			.and_then(crate::session::Pane::activity)
			.and_then(|text| text.lines().next())
			.filter(|text| !text.trim().is_empty());
		now.map_or_else(|| words.into_owned(), str::to_owned)
	};
	// What each said last, over its head, if nobody spoke since.
	let last = team.log.len().checked_sub(1);
	let says = |at: usize| {
		last
			.map(|i| (i, &team.log[i]))
			.filter(|(_, line)| line.from == Some(at) && !line.text.trim().is_empty())
	};
	let working: Vec<usize> = seats
		.clone()
		.filter(|&at| turn(team, at).0 == Turn::On)
		.collect();
	ui!(patch ui, view =>
		<div class="tn-team-all">
			<div class="tn-team-h">
				<h2 class="tn-team-t">{goal}</h2>
				if count > 0 {
					<span class="tn-team-c">{tr!("stage.team.done_of", done = done, count = count)}</span>
				}
				if team.live() {
					<button class="btn sm" on:click={Action::Pause(!paused)}>
						{if paused { tr!("stage.team.resume") } else { tr!("stage.team.pause") }}</button>
					<button class="btn sm quiet" on:click={Action::Stop}>{tr!("stage.team.stop")}</button>
				} else {
					<button class="btn sm accent" on:click={Action::Again}>{tr!("stage.team.new_team")}</button>
				}
			</div>
			<div class="tn-team-desks" class:folded={desks}>
				for at in seats, key = at {
					<button class="tn-team-seat" on:click={Action::Show(team.members[at].pane)}>
						for (i, line) in says(at).into_iter(), key = i {
							<span class="tn-team-say">{why(team, line.stuck, &line.text).lines().next().unwrap_or_default().to_owned()}</span>
						}
						<span class={looks(team, at)} aria-hidden="true">
							<span class="tn-team-ant"/>
							<span class="tn-team-head"><span class="tn-team-eye"/><span class="tn-team-eye"/><span class="tn-team-mouth"/></span>
							<span class="tn-team-lens"/>
							<span class="tn-team-arm"/>
							<span class="tn-team-arm right"/>
							<span class="tn-team-screen"><i:{icon(at)}/></span>
							<span class="tn-team-desk"/>
						</span>
						<span class="tn-team-n">{part(team, at)}</span>
						<span class="tn-team-w">{does(at)}</span>
					</button>
				}
				<button class="icon-btn tn-team-lid" title={lid(desks)} aria-label={tr!("stage.team.members")} aria-expanded={if desks { "false" } else { "true" }}
					on:click={Action::Fold(0)}><i:chev-r/></button>
			</div>
			<div class="tn-team-both" class:folded={side}>
				<div class="tn-team-log" role="log" aria-live="polite" tabindex="0" aria-label={tr!("stage.team.chat")}>
					for (i, line) in team.log.iter().enumerate(), key = i {
						<div class={if event(line).is_some() { "tn-team-event" } else { "tn-team-line" }}
							class:mine={line.from.is_none() && event(line).is_none()}>
							if let Some(event) = event(line) {
								{event}
							} else {
								if let Some(at) = line.from {
									<span class={looks(team, at)} aria-hidden="true">
										<span class="tn-team-ant"/>
										<span class="tn-team-head"><span class="tn-team-eye"/><span class="tn-team-eye"/><span class="tn-team-mouth"/></span>
									</span>
								}
								<div class="tn-team-tx">
									<span class={outcome(line.said)}>
										if matches!(line.said, Said::Passed(_)) { <i:check/> }
										if matches!(line.said, Said::Back(_)) { <i:undo/> }
										if matches!(line.said, Said::Blocked(_) | Said::Problem) { <i:warn/> }
										{head(team, line)}
									</span>
									<div class="tn-team-bb" class:cut={long(&line.text) && !whole.contains(&i)}>{why(team, line.stuck, &line.text)}</div>
									if long(&line.text) {
										<button class="tn-team-more" on:click={Action::Whole(i)}>
											{if whole.contains(&i) { tr!("stage.team.less") } else { tr!("stage.team.more") }}</button>
									}
								</div>
							}
						</div>
					}
					for at in working, key = at {
						<div class="tn-team-line">
							<span class={looks(team, at)} aria-hidden="true">
								<span class="tn-team-ant"/>
								<span class="tn-team-head"><span class="tn-team-eye"/><span class="tn-team-eye"/><span class="tn-team-mouth"/></span>
							</span>
							<div class="tn-team-tx">
								<span class="tn-team-who">{format!("{} · {}", part(team, at), does(at))}</span>
								<div class="tn-team-bb tn-team-dots" aria-hidden="true"><span class="tn-team-dot"/><span class="tn-team-dot"/><span class="tn-team-dot"/></div>
							</div>
						</div>
					}
				</div>
				<div class="tn-team-side">
					<div class="tn-team-sh">
						<h3 class="tn-team-st">{tr!("stage.team.tasks")}</h3>
						<button class="icon-btn tn-team-lid" title={lid(side)} aria-label={tr!("stage.team.tasks")} aria-expanded={if side { "false" } else { "true" }}
							on:click={Action::Fold(1)}><i:chev-r/></button>
					</div>
					if count > 0 {
						<div class="tn-team-bar" aria-hidden="true"><span class="tn-team-fill" style:--v={done * 100 / count}/></div>
					} else {
						<p class="tn-team-note">{tr!("stage.team.no_tasks")}</p>
					}
					<div class="tn-team-list" role="list">
						for task in tasks, key = task.id {
							<div class={format!("tn-team-r {}", state(task).0)} role="listitem" aria-label={called(task)}>
								<span class="tn-team-k" aria-hidden="true">
									if task.state == TaskState::Done { <i:check/> } else { {task.id.to_string()} }
								</span>
								<span class="tn-team-x">
									<span class="tn-team-d">{task.text.lines().next().unwrap_or_default()}</span>
									<span class="tn-team-why">{format!("{} · {}", part(team, task.owner), state(task).1)}</span>
									if task.state == TaskState::Blocked {
										<span class="tn-team-why">{why(team, task.stuck, &task.note)}</span>
									}
									if task.state == TaskState::Proposed && !task.files.is_empty() {
										<span class="tn-team-why">{files(task)}</span>
									}
									if team.can_go_on(task) {
										<button class="btn sm" on:click={Action::Go(task.id)}>{tr!("stage.team.go_on")}</button>
									}
								</span>
								if team.can_drop(task) {
									<button class="icon-btn" title={tr!("stage.team.drop")} aria-label={tr!("stage.team.drop")}
										on:click={Action::Drop(task.id)}><i:x/></button>
								}
							</div>
						}
					</div>
				</div>
			</div>
			if let Some(status) = status(team, side) {
				<div class="tn-team-ask">
					<p class="tn-team-s" role="status">{status}</p>
					if team.awaits_approval() {
						<button class="btn accent" on:click={Action::Approve}>{tr!("stage.team.approve")}</button>
					} else if side && team.needs_user() == Some(Need::Blocked) {
						<button class="btn sm" on:click={Action::Fold(1)}>{tr!("stage.team.show_task")}</button>
					}
				</div>
			}
		</div>
	);
	if below || mine {
		ui.after_layout(view, move |doc| {
			if let Some(log) = chat(doc, view) {
				let end = doc.max_scroll(log)[1];
				doc.set_scroll(log, 0.0, end);
			}
		});
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::team::Act;

	#[test]
	fn an_agent_picks_its_crew_by_name_or_leaves_it_to_tern() {
		let offer = |id: &str, name: &str| Offer {
			id:      id.into(),
			name:    name.into(),
			icon:    Icon::Users,
			version: String::new(),
			command: format!("tern acp {id}"),
		};
		let offers = [offer("claude", "Claude Code"), offer("codex", "Codex")];
		let crew = |with: &[&str], reviewer| {
			let with: Vec<String> = with.iter().map(|&w| w.to_owned()).collect();
			super::crew(&offers, &with, reviewer)
		};
		let member = |name: &str, role, id: &str| (name.to_owned(), role, format!("tern acp {id}"));
		assert_eq!(
			crew(&[], None),
			Ok(vec![
				member("Builder", Role::Builder, "codex"),
				member("Reviewer", Role::Reviewer, "claude"),
			])
		);
		assert_eq!(
			crew(&["claude code", "CODEX"], Some("codex")),
			Ok(vec![
				member("Builder1", Role::Builder, "claude"),
				member("Builder2", Role::Builder, "codex"),
				member("Reviewer", Role::Reviewer, "codex"),
			])
		);
		let error = crew(&["gemini"], None).expect_err("not installed");
		assert!(error.contains("claude, codex"), "names what it can pick: {error}");
	}

	#[test]
	fn the_path_marks_whose_turn_it_is() {
		let mut team = Team::new("ship it".into(), vec![
			(1, "Lead".into(), Role::Lead),
			(2, "Builder".into(), Role::Builder),
			(3, "Reviewer".into(), Role::Reviewer),
		])
		.expect("a whole team");
		let turns = |team: &Team| [0, 1, 2].map(|at| turn(team, at).0);
		assert_eq!(turns(&team), [Turn::On, Turn::Idle, Turn::Idle]);
		let add =
			Act::Add { to: "Builder".into(), files: vec!["a".into()], text: "do it".into() };
		team.act(1, add).expect("the lead adds");
		team.act(1, Act::Ready).expect("the plan is whole");
		assert_eq!(turns(&team), [Turn::Past, Turn::Idle, Turn::Idle], "the user's turn");
		team.approve_plan();
		assert_eq!(turns(&team), [Turn::Past, Turn::On, Turn::Idle]);
		team
			.act(2, Act::Done { task: 1, note: "did it".into() })
			.expect("built");
		assert_eq!(turns(&team), [Turn::Past, Turn::Idle, Turn::On]);
	}

	#[test]
	fn a_line_says_who_wrote_to_whom_about_which_task() {
		let mut team = Team::new("ship it".into(), vec![
			(1, "Lead".into(), Role::Lead),
			(2, "Builder1".into(), Role::Builder),
			(3, "Builder2".into(), Role::Builder),
			(4, "Reviewer".into(), Role::Reviewer),
		])
		.expect("a whole team");
		team
			.act(1, Act::Add { to: "Builder2".into(), files: Vec::new(), text: "do it".into() })
			.expect("the lead adds");
		let of = |i: usize| head(&team, &team.log[i]);
		assert!(of(0).ends_with(&part(&team, 0)), "the goal, from the user: {}", of(0));
		assert!(of(1).contains(&part(&team, 0)) && of(1).contains(&part(&team, 2)), "{}", of(1));
		assert!(of(1).ends_with('1'), "names the task: {}", of(1));
	}

	#[test]
	fn a_long_line_is_cut_until_asked_for() {
		assert!(!long("short"));
		assert!(long(&"word ".repeat(200)) && long(&"a\n".repeat(9)));
		assert!(!long(&"คำ".repeat(200)), "characters, not bytes");
	}

	#[test]
	fn a_letter_to_the_user_is_news_once_and_the_goal_is_none() {
		let mut team = Team::new("ship it".into(), vec![
			(1, "Lead".into(), Role::Lead),
			(2, "Builder".into(), Role::Builder),
			(3, "Reviewer".into(), Role::Reviewer),
		])
		.expect("a whole team");
		team.brief_lead();
		assert_eq!(letter(&team, 0), None, "the goal");
		let ask = Act::Send { to: "User".into(), text: "Postgres?\nOr not?".into() };
		team.act(1, ask).expect("the user");
		assert_eq!(letter(&team, 1), Some((part(&team, 0), "Postgres?".into())));
		assert_eq!(letter(&team, team.log.len()), None);
	}

	#[test]
	fn a_lead_that_asked_and_ended_its_turn_waits_for_the_user() {
		let mut team = Team::new("ship it".into(), vec![
			(1, "Lead".into(), Role::Lead),
			(2, "Builder".into(), Role::Builder),
			(3, "Reviewer".into(), Role::Reviewer),
		])
		.expect("a whole team");
		team.next_prompt(0).expect("the goal");
		assert_eq!(turn(&team, 0).0, Turn::On);
		team.observe(0, false);
		assert_eq!(turn(&team, 0), (Turn::Idle, tr!("stage.team.waits_for_you")));
	}
}
