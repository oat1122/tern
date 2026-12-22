//! The Agent team panel under the tab bar's button (`styles/team.css`).
//!
//! Without a team at work it starts one: the goal, and which agent leads,
//! builds and reviews ([`Session::start_team`]). While one works it lists
//! the tasks, a row each: a state glyph, the builder, the state in a word,
//! what the task is, what it waits for; what waits on the user comes first.
//! A row opens its builder's block. Under them are the plan's approval,
//! Pause and Stop.
//!
//! The button wears a dot while the team waits on the user, and a toast says
//! so once when that starts.

use std::borrow::Cow;

use stencil_i18n::tr;
use stencil_kit::{
	Popover, PopoverAnchor, PopoverDismiss, PopoverFocus, PopoverHandle, Select, SelectHandle,
	SelectOption, SubmitPolicy, TextArea, TextAreaAction, TextAreaHandle, ToastLevel,
};
use stencil_ui::{Document, NodeId, Sheet, Tag, placement::Side, sheet, ui};
use tern_icons::Icon;

use super::{
	Tern,
	agent_tiles::{self, Offer},
	reactive::{self, Change, Phase, Reaction},
};
use crate::{
	session::Session,
	team::{Phase as TeamPhase, Role, Task, TaskState, Team},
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
	/// The team waited on the user at the last look.
	waiting: bool,
}

/// The start form's fields.
struct Form {
	goal:    TextAreaHandle,
	start:   NodeId,
	members: Vec<(Role, SelectHandle<String>)>,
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
	/// Takes a proposed task out of the plan.
	Drop(u32),
	/// Lets a blocked task go on.
	Go(u32),
	/// Shows a member's block.
	Show(u64),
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

/// Whether the team needs the user: a plan to approve, a task that cannot go
/// on, or a team that paused itself or went quiet.
fn waits(team: &Team) -> bool {
	team.live()
		&& (team.awaits_approval()
			|| team.stalled
			|| team.phase == TeamPhase::Paused
			|| team.tasks.iter().any(|t| t.state == TaskState::Blocked))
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
		sync(app);
	} else {
		form(app);
	}
}

fn closed(app: &mut Tern) {
	app.desktop.team.form = None;
	if let Some(button) = app.desktop.team.button {
		app.ui.set_attr(button, "aria-expanded", "false");
	}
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
	let ui = &mut app.ui;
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
	let dir = app.session.start_dir();
	close(app);
	if let Err(error) = app.session.start_team(goal, dir, members) {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&tr!("stage.team.cannot_start"),
			error,
		);
	}
	app.render();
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
		Action::Approve | Action::Pause(_) | Action::Drop(_) | Action::Go(_) => {
			let Some(team) = &mut session.team else {
				return;
			};
			match action {
				Action::Approve => team.approve_plan(),
				Action::Pause(paused) => team.set_paused(paused),
				Action::Drop(task) => team.drop_task(task),
				Action::Go(task) => team.unblock(task, ""),
				_ => {},
			}
		},
	}
	app.render();
	// Nothing else wakes a quiet window to hand out what this freed.
	app.poll();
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

/// What the user should know of the team as a whole; `None` when its members
/// and tasks say it all.
fn status(team: &Team) -> Option<Cow<'static, str>> {
	match team.phase {
		_ if team.awaits_approval() => Some(tr!("stage.team.plan_ready")),
		TeamPhase::Planning => None,
		TeamPhase::Paused => Some(tr!("stage.team.paused")),
		TeamPhase::Finished => Some(tr!("stage.team.finished")),
		TeamPhase::Stopped => Some(tr!("stage.team.stopped")),
		TeamPhase::Running => team.stalled.then(|| tr!("stage.team.stalled")),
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
	let on = if moving { Turn::On } else { Turn::Idle };
	let with = |state| {
		team
			.tasks
			.iter()
			.find(|t| t.state == state && (member.role == Role::Reviewer || t.owner == at))
	};
	match member.role {
		Role::Lead if team.phase == TeamPhase::Planning && !team.ready => {
			(on, tr!("stage.team.plans"))
		},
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

/// Puts the team on the button and, while open, in the panel.
fn sync(app: &mut Tern) {
	let waiting = app.session.team.as_ref().is_some_and(waits);
	let was = std::mem::replace(&mut app.desktop.team.waiting, waiting);
	if waiting != was
		&& let Some(button) = app.desktop.team.button
	{
		app.ui.toggle_class(button, "tn-team-waits", waiting);
	}
	let open = app.desktop.team.popover.as_ref().map(|p| p.root);
	if waiting
		&& !was
		&& open.is_none()
		&& let Some(team) = &app.session.team
	{
		let text = status(team)
			.filter(|_| !team.tasks.iter().any(|t| t.state == TaskState::Blocked))
			.unwrap_or_else(|| tr!("stage.team.a_task_waits"));
		stencil_kit::toast_level(&mut app.ui, ToastLevel::Info, &tr!("stage.team.agent_team"), &text);
	}
	let (Some(root), Some(team), None) = (open, &app.session.team, &app.desktop.team.form) else {
		return;
	};
	let ui = &mut app.ui;
	// In the plan's order, so a task keeps its place as it moves on; only one
	// that waits for the user comes first.
	let mut tasks: Vec<&Task> = team.tasks.iter().collect();
	tasks.sort_by_key(|t| t.state != TaskState::Blocked);
	let count = tasks.len();
	let done = tasks.iter().filter(|t| t.state == TaskState::Done).count();
	let started = tasks.iter().any(|t| t.state != TaskState::Proposed);
	let paused = team.phase == TeamPhase::Paused;
	let goal = team.goal.lines().next().unwrap_or_default();
	// The path the work takes, builders side by side, and whether it got to
	// each.
	let path: Vec<(bool, Vec<usize>)> =
		[(Role::Lead, true), (Role::Builder, started), (Role::Reviewer, count > 0 && done == count)]
			.into_iter()
			.map(|(role, reached)| {
				let there = (0..team.members.len()).filter(|&i| team.members[i].role == role);
				(reached, there.collect())
			})
			.collect();
	let shared = path[1].1.len() > 1;
	let icon = |at: usize| {
		let pane = app.session.pane(team.members[at].pane);
		let command = pane.and_then(|p| p.agent.command.as_deref());
		agent_tiles::icon_of(command.unwrap_or_default())
	};
	ui!(patch ui, root =>
		<div>
			<div class="tn-team-h">
				<h2 class="tn-team-t">{goal}</h2>
				if started {
					<span class="tn-team-c">{tr!("stage.team.done_of", done = done, count = count)}</span>
				}
			</div>
			<div class="tn-team-p">
				for (i, (reached, members)) in path.into_iter().enumerate(), key = i {
					<div class="tn-team-g">
						if i > 0 {
							<span class="tn-team-l" class:past={reached} aria-hidden="true"/>
						}
						for at in members, key = at {
							<button class="tn-team-m" class:on={turn(team, at).0 == Turn::On}
								class:idle={turn(team, at).0 == Turn::Idle}
								on:click={Action::Show(team.members[at].pane)}>
								<span class="tn-team-i" aria-hidden="true"><i:{icon(at)}/></span>
								<span class="tn-team-n">{part(team, at)}</span>
								<span class="tn-team-w">{turn(team, at).1}</span>
							</button>
						}
					</div>
				}
			</div>
			if let Some(status) = status(team) {
				<p class="tn-team-s" role="status">{status}</p>
			}
			<div class="tn-team-list" role="list">
				for task in tasks, key = task.id {
					<div class={format!("tn-team-r {}", state(task).0)} role="listitem">
						<span class="tn-team-k" aria-hidden="true">
							if task.state == TaskState::Done { <i:check/> } else { {task.id.to_string()} }
						</span>
						<span class="tn-team-x">
							<span class="tn-team-d">{task.text.lines().next().unwrap_or_default()}</span>
							if task.state == TaskState::Blocked {
								<span class="tn-team-why">{task.note.as_str()}</span>
							}
							if task.state == TaskState::Proposed && !task.files.is_empty() {
								<span class="tn-team-why">{files(task)}</span>
							}
							if shared {
								<span class="tn-team-why">{part(team, task.owner)}</span>
							}
						</span>
						if task.state != TaskState::Proposed {
							<span class="tn-team-v">{state(task).1}</span>
						}
						if task.state == TaskState::Blocked && team.live() {
							<button class="btn sm" on:click={Action::Go(task.id)}>{tr!("stage.team.go_on")}</button>
						}
						if task.state == TaskState::Proposed && team.live() {
							<button class="icon-btn" title={tr!("stage.team.drop")} aria-label={tr!("stage.team.drop")}
								on:click={Action::Drop(task.id)}><i:x/></button>
						}
					</div>
				}
			</div>
			<div class="tn-team-a">
				if team.live() {
					<button class="btn quiet tn-team-end" on:click={Action::Stop}>{tr!("stage.team.stop")}</button>
					<button class="btn quiet" on:click={Action::Pause(!paused)}>
						{if paused { tr!("stage.team.resume") } else { tr!("stage.team.pause") }}</button>
				}
				if team.awaits_approval() {
					<button class="btn accent" on:click={Action::Approve}>{tr!("stage.team.approve")}</button>
				}
				if !team.live() {
					<button class="btn accent" on:click={Action::Again}>{tr!("stage.team.new_team")}</button>
				}
			</div>
		</div>
	);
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
		let mut team = Team::new("ship it".into(), "/tmp".into(), vec![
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
}
