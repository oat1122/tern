//! An agent team's room, a block ([`Body::Team`](crate::session::Body::Team)),
//! and the tab bar's button that starts a team and leads there
//! (`styles/team.css`).
//!
//! The room opens beside the lead with its team
//! ([`crate::session::team_room`]): the members at their desks along the top,
//! each a robot that types while it works, says there what it last said and has
//! its letters flown to it ([`super::letters`]); under them what they told each
//! other as a chat ([`Team::log`]) beside the tasks, and a field that writes to
//! the lead ([`Team::say`]). A plan that waits shows there by who does what,
//! each new member with what it is there for, what it runs and why, over the
//! button that approves both and opens their blocks; no agent can press that. A
//! click on a task unfolds all it says and what was written down about it
//! since: what was decided, what failed, the checks and where its work went. A
//! stuck task has a field for the user's answer, which goes to its builder. A
//! robot opens its agent's block. The room fills a block of any size, keeps the
//! result of a team that ended, and closes with nothing lost.
//!
//! The button opens a form while no team is at work: the goal, and which agent
//! leads, builds and reviews ([`Session::start_team`]). Else it goes to the
//! room, opened again if it was closed. With several teams it says how many and
//! opens a list of them, those that wait for the user first, whose plan can be
//! approved right there. The jobs a team does at set times are in that list too
//! ([`jobs`]). It wears a dot while a team waits on the user, which a
//! card says too ([`crate::needs`]), or wrote to them out of sight of the room,
//! which a toast shows once. Both lead to the room.

use std::borrow::Cow;

use stencil_i18n::tr;
use stencil_kit::{
	Empty, EmptySkin, FieldAction, FieldHandle, Popover, PopoverAnchor, PopoverDismiss,
	PopoverFocus, PopoverHandle, Select, SelectAction, SelectHandle, SelectOption, SubmitPolicy,
	TextArea, TextAreaAction, TextAreaHandle, TextField, ToastLevel,
};
use stencil_math::Vec2;
use stencil_platform::KeepAwake;
use stencil_ui::{
	Document, EventKind, Key, NodeId, Sheet, Tag, placement::Side, sheet, top_layer::KeyScope, ui,
};
use tern_icons::{Icon, Sign};

use super::{
	Tern, agent_tiles,
	block::{Factory, take_keys},
	reactive::{self, Change, Phase, Reaction},
	tabrow,
};
use crate::{
	plugins::cx::agents::{effort, model},
	program::Program,
	session::{Pane, Session},
	team::{
		Line, Member, Need, Phase as TeamPhase, Proposal, Role, Said, Stuck, Task, TaskState, Team,
		alone::Aside, crew,
	},
};

pub(super) mod jobs;

const SHEET: Sheet = sheet!("../../styles/team.css");
/// The sheet host of the form and the room.
const HOST: &str = "tn-team";

/// A team's room as a block.
pub(super) static FACTORY: Factory = Factory {
	accepts: |_, pane| pane.team().is_some(),
	prepare: None,
	mount:   |mut cx| {
		cx.chrome(Icon::Users, "team");
		Box::new(mount(cx.ui, cx.slots.body, cx.pane.id))
	},
	sync:    None,
	detach:  None,
	focus:   Some(|app, id| take_keys::<Room>(app, id, Room::holds_focus, Room::focus)),
	fit:     None,
	head:    None,
	phone:   None,
};

/// The state of the button, its form and list, and what every room shares.
#[derive(Default)]
pub struct Panel {
	/// The tab bar's button, and where it says how many teams there are.
	button:  Option<(NodeId, NodeId)>,
	/// The form's or the list's, while one shows.
	popover: Option<PopoverHandle>,
	form:    Option<Form>,
	list:    Option<NodeId>,
	summary: Option<jobs::Summary>,
	/// A room's desks are folded to a row of names, and its tasks to their
	/// rings.
	folded:  [bool; 2],
	/// The teams as of the last look.
	seen:    Vec<Seen>,
}

/// What the window knew of a team at the last look.
#[derive(Clone, Copy, Default)]
struct Seen {
	/// [`Team::id`].
	team:   u64,
	/// What it waited on the user for.
	need:   Option<Need>,
	/// How many lines its chat had.
	lines:  usize,
	/// Someone in it wrote to the user since its room was last in sight.
	unread: bool,
}

/// The start form's fields.
struct Form {
	goal:    TextAreaHandle,
	start:   NodeId,
	members: Vec<(Role, SelectHandle<String>)>,
	limits:  jobs::Limits,
}

/// The parts of a room that outlive a change of the team.
struct Room {
	root:  NodeId,
	/// Stands in for the rest while the window has no team.
	none:  NodeId,
	/// Holds what [`draw`] draws.
	view:  NodeId,
	/// The row with the field.
	foot:  NodeId,
	field: FieldHandle,
	/// How many lines the chat had at the last look.
	lines: usize,
	/// The long lines shown whole.
	whole: Vec<usize>,
	/// The tasks of the plan unfolded, by number.
	read:  Vec<u32>,
	/// A line is about to change its length: the chat stays where it is.
	keep:  bool,
}

impl Room {
	/// Whether the keyboard is in the room already.
	fn holds_focus(&self, ui: &Document) -> bool {
		ui.focused()
			.is_some_and(|at| at == self.root || ui.ancestors(at).any(|node| node == self.root))
	}

	/// Gives the keyboard to the field, and to the chat once nobody hears it.
	fn focus(&self, ui: &mut Document) {
		let to = if !ui.has_class(self.foot, "off") {
			self.field.input
		} else if !ui.has_class(self.view, "off") {
			chat(ui, self.view).unwrap_or(self.root)
		} else {
			self.root
		};
		ui.focus(to);
	}
}

/// What the controls of the form and the room do.
#[derive(Clone, Copy)]
enum Action {
	Start,
	/// Shows the start form.
	New,
	/// Goes to the room of a team.
	Room(u64),
	/// Shows the list of teams and jobs.
	List,
	/// Shows what became of a job.
	Job(u32),
	/// Starts a round of a job now.
	Run(u32),
	/// Has a job start no rounds, or start them again.
	Hold(u32, bool),
	/// Asks whether to delete a job, or deletes it.
	Delete(u32),
	/// Approves the plan of a team.
	Approve(u64),
	Pause(bool),
	Stop,
	/// Takes a task out of the plan.
	Drop(u32),
	/// Lets a blocked task go on, with what its field says.
	Go(u32),
	/// Unfolds a task of the plan, or folds it again.
	Read(u32),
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

/// Draws the team in its room, a block.
struct Draw;

impl Reaction for Draw {
	/// The block.
	type Props = u64;

	const PHASE: Phase = Phase::Blocks;

	fn react(app: &mut Tern, owner: NodeId, &pane: &u64, _: Change) {
		draw(app, owner, pane);
	}
}

/// Takes the tab bar's `button`, with `count` in it, and follows the teams from
/// there.
pub(super) fn install(app: &mut Tern, button: NodeId, count: NodeId) {
	app.desktop.team.button = Some((button, count));
	reactive::install::<View>(&mut app.ui, button, ());
	app.ui.attach_component_sheets(button, HOST, &[SHEET]);
}

/// What the tab bar's button does: goes to the room of the one team at work,
/// opens the list of several or of jobs, else the form that starts one; or
/// closes what it opened.
pub fn toggle(app: &mut Tern) {
	if app.desktop.team.popover.is_some() {
		close(app);
		return;
	}
	match app.session.teams[..] {
		_ if !app.session.jobs().is_empty() => popup(app, list),
		[ref team] if team.live() => {
			let team = team.id;
			go(app, team);
		},
		[] | [_] => popup(app, form),
		_ => popup(app, list),
	}
}

/// Opens a popover at the button for `fill` to fill.
fn popup(app: &mut Tern, fill: impl FnOnce(&mut Tern, NodeId)) {
	super::menus::close(app);
	super::palette::close(app);
	// Layouts without the bar's tools and narrow windows draw no button.
	let button = app
		.desktop
		.team
		.button
		.map(|(button, _)| button)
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
		super::defer(doc, move |app| act(app, None, action));
		true
	});
	if let Some(button) = button {
		ui.set_attr(button, "aria-expanded", "true");
	}
	let root = handle.root;
	app.desktop.team.popover = Some(handle);
	fill(app, root);
}

/// Goes to the room of team number `team`, opened again if it was closed.
pub(super) fn go(app: &mut Tern, team: u64) {
	super::menus::close(app);
	super::palette::close(app);
	app.session.show_room(team);
	app.render();
}

/// Fills the popover's `root` with the list of teams, which [`sync`] keeps.
fn list(app: &mut Tern, root: NodeId) {
	let ui = &mut app.ui;
	ui.add_class(root, "tn-team-pick");
	let mut rows = NodeId::default();
	ui!(retain ui, root => <div class="tn-team-teams" ref={&mut rows}/>);
	ui.on_event(root, EventKind::KeyDown, |doc, ev| {
		if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
			return;
		}
		let stops = doc.tab_stops(ev.current);
		let at = stops.iter().position(|&stop| stop == ev.target);
		let Some(to) = at.and_then(|at| {
			stencil_kit::list_jump(ev, at, stops.len(), stencil_kit::ListboxQuery::Empty)
		}) else {
			return;
		};
		stencil_kit::focus::focus(doc, stops[to]);
		ev.prevent();
		ev.stop();
	});
	app.desktop.team.list = Some(rows);
	sync(app);
	if let Some(&first) = app.ui.tab_stops(rows).first() {
		app.ui.focus(first);
	}
}

/// What `team` does, in a line of the list.
fn sums_up(team: &Team) -> Cow<'static, str> {
	if team.awaits_approval() {
		return tr!("stage.team.plan_waits");
	}
	if let Some(status) = status(team, true) {
		return status;
	}
	let mut at = 0..team.members.len();
	let busy = at
		.clone()
		.filter(|&at| turn(team, at).0 == Turn::On)
		.count();
	match at.next() {
		Some(lead) if busy == 0 => turn(team, lead).1,
		_ => tr!("stage.team.busy", count = busy).into(),
	}
}

/// Puts the teams in the open list, those that wait for the user first and
/// those that ended last, and the jobs under them. A round that ended is in its
/// job's row.
fn draw_list(app: &mut Tern, rows: NodeId) {
	let jobs = jobs::rows(&app.session);
	let over = |team: &Team| {
		let job = team.alone.as_ref().map(|alone| alone.job);
		!team.live() && jobs.iter().any(|row| Some(row.id) == job)
	};
	let mut teams: Vec<&Team> = app
		.session
		.teams
		.iter()
		.filter(|team| !over(team))
		.collect();
	teams.sort_by_key(|team| (team.needs_user().is_none(), !team.live()));
	let sign = |team: &Team| {
		let lead = app.session.pane(team.members[0].pane);
		lead.and_then(Pane::sign).map_or(Icon::Users, Sign::icon)
	};
	let ui = &mut app.ui;
	ui!(patch ui, rows =>
		<div class="tn-team-teams">
			if !teams.is_empty() && !jobs.is_empty() {
				<h3 class="tn-team-sec">{tr!("stage.team.now")}</h3>
			}
			for team in teams, key = team.id {
				<div class="tn-team-row">
					<button class="tn-team-go" on:click={Action::Room(team.id)}>
						<i:{sign(team)}/>
						<span class="tn-team-g">{team.goal.lines().next().unwrap_or_default()}</span>
						<span class="tn-team-l">{sums_up(team)}</span>
						if let Some((done, count)) = team.done_of().filter(|_| !team.awaits_approval()) {
							<span class="tn-team-far">
								<span class="tn-team-c">{tr!("stage.team.of", done = done, count = count)}</span>
								<svg class="tn-arc" viewBox="0 0 16 16" aria-hidden="true">
									<circle class="tn-arc-t" cx="8" cy="8" r="6"/>
									if done > 0 {
										<circle class="tn-arc-a" cx="8" cy="8" r="6" pathLength="1" transform="rotate(-90 8 8)"
											stroke-dasharray={tabrow::arc(done, count)}/>
									}
								</svg>
							</span>
						}
					</button>
					if team.awaits_approval() {
						<button class="btn accent" on:click={Action::Approve(team.id)}>{tr!("stage.team.approve")}</button>
					}
				</div>
			}
			if !jobs.is_empty() {
				<h3 class="tn-team-sec">{tr!("stage.team.scheduled")}</h3>
			}
			for job in jobs, key = job.id {
				<div class="tn-team-row">
					<button class="tn-team-go" on:click={Action::Job(job.id)}>
						<i:{job.icon}/>
						<span class="tn-team-g">{job.goal}</span>
						<span class="tn-team-l">{job.last}</span>
						<span class="tn-team-far"><span class="tn-team-c">{job.next}</span></span>
					</button>
				</div>
			}
			<button class="tn-team-new" on:click={Action::New}>{tr!("stage.team.new_team")}</button>
		</div>
	);
}

/// Mounts the room of block `pane` into its `body`; [`draw`] fills it.
fn mount(ui: &mut Document, body: NodeId, pane: u64) -> Room {
	let (mut root, mut none) = (NodeId::default(), NodeId::default());
	let (mut view, mut foot) = (NodeId::default(), NodeId::default());
	ui!(retain ui, body => <div class="tn-team-room" tabindex="-1" ref={&mut root}/>);
	ui.attach_component_sheets(root, HOST, &[SHEET]);
	ui.on_action::<Action>(root, move |doc, action| {
		let action = *action;
		super::defer(doc, move |app| act(app, Some(pane), action));
		true
	});
	ui!(retain ui, root => <div class="tn-team-none off" ref={&mut none}/>);
	let empty = Empty::default()
		.icon(Icon::Users)
		.title(tr!("stage.team.no_team"))
		.body(tr!("stage.team.no_team_body"))
		.skin(EmptySkin::default())
		.mount(ui, none);
	ui!(retain ui, empty.actions =>
		<button class="btn" on:click={Action::New}>{tr!("stage.team.new_team")}</button>
	);
	ui!(retain ui, root => <div class="tn-team-view" ref={&mut view}/>);
	ui!(retain ui, root => <div class="tn-team-foot" ref={&mut foot}/>);
	ui.on_event(view, EventKind::KeyDown, move |doc, ev| {
		if ev.key == Some(Key::Enter) && doc.has_class(ev.target, "tn-team-in") {
			let task = doc.attr(ev.target, "data-task");
			if let Some(task) = task.and_then(|task| task.text()?.parse().ok()) {
				super::defer(doc, move |app| act(app, Some(pane), Action::Go(task)));
			}
			ev.prevent();
			ev.stop();
			return;
		}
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
	ui.on_action::<FieldAction>(field.root, move |doc, action| {
		let sends = matches!(action, FieldAction::Submit(_));
		if sends {
			super::defer(doc, move |app| act(app, Some(pane), Action::Say));
		}
		sends
	});
	reactive::install::<Draw>(ui, root, pane);
	Room {
		root,
		none,
		view,
		foot,
		field,
		lines: 0,
		whole: Vec::new(),
		read: Vec::new(),
		keep: false,
	}
}

/// The chat in the room's `view`, once it is drawn.
fn chat(ui: &Document, view: NodeId) -> Option<NodeId> {
	let found = ui.query_all_in(view, ".tn-team-log").ok()?;
	found.first().copied()
}

/// The field that answers blocked task `task` in the room's `view`.
fn answer(ui: &Document, view: NodeId, task: u32) -> Option<NodeId> {
	let fields = ui.query_all_in(view, ".tn-team-in").ok()?;
	let number = task.to_string();
	fields.into_iter().find(|&field| {
		ui.attr(field, "data-task")
			.is_some_and(|task| task.text().as_deref() == Some(number.as_str()))
	})
}

fn closed(app: &mut Tern) {
	app.desktop.team.form = None;
	app.desktop.team.list = None;
	app.desktop.team.summary = None;
	if let Some((button, _)) = app.desktop.team.button {
		app.ui.set_attr(button, "aria-expanded", "false");
	}
}

/// Goes to the room of the team the agent in block `pane` works for.
pub(super) fn open(app: &mut Tern, pane: u64) {
	if let Some(team) = app.session.team_of(pane).map(|team| team.id) {
		go(app, team);
	}
}

/// Closes the form or the list, if open.
fn close(app: &mut Tern) {
	if let Some(popover) = app.desktop.team.popover.take() {
		popover.close(&mut app.ui);
		closed(app);
	}
}

/// The members the user chose in the form, with a name each.
fn named(chosen: Vec<(Role, String)>) -> Vec<crew::Seat> {
	let unnamed = chosen
		.into_iter()
		.map(|(role, command)| (None, role, command))
		.collect();
	// Members without a name of their own can't have the same one.
	crew::seats(unnamed).unwrap_or_default()
}

fn seated(seats: Vec<crew::Seat>) -> Vec<(String, Role, String)> {
	seats
		.into_iter()
		.map(|seat| (seat.name, seat.role, seat.command))
		.collect()
}

/// The installed agents, for a lead to pick its team from.
fn agents(app: &Tern) -> Vec<crew::Agent> {
	agent_tiles::offers(&app.session.agents)
		.into_iter()
		.map(|offer| crew::Agent {
			choices: crate::acp::choices(&offer.id),
			id:      offer.id,
			name:    offer.name,
			command: offer.command,
		})
		.collect()
}

/// Starts a team led by the agent in block `lead`, as it asked
/// ([`crate::team::Act::Start`]).
///
/// # Errors
/// What keeps the team from starting, worded for the agent.
pub(super) fn start_led(app: &mut Tern, lead: u64, goal: String) -> Result<(), String> {
	if !crate::session::hosts::on_this_machine(app.session.current_host()) {
		return Err(String::from("a team works on this computer only, not on a remote host"));
	}
	app.session.lead_team(lead, goal)?;
	Ok(())
}

/// The agent in block `pane` would have a member called `name` in its team that
/// runs `pick` ([`crate::team::Act::Member`]).
///
/// # Errors
/// What is wrong with it, worded for the agent.
pub(super) fn propose(
	app: &mut Tern,
	pane: u64,
	name: String,
	part: String,
	pick: String,
	why: String,
) -> Result<(), String> {
	let mut agents = agents(app);
	let (command, runs) = crew::choice(&agents, &pick)?;
	let id = agent_tiles::id_of(&command);
	if let Some(until) = app.session.spent_until(id) {
		let until = until.to_zoned(jobs::now().time_zone().clone());
		agents.retain(|agent| app.session.spent_until(&agent.id).is_none());
		let others: Vec<String> = agents
			.iter()
			.map(|agent| match agent.id.as_str() {
				id if crew::makes_images(id) => format!("{id} (makes images)"),
				id => id.to_owned(),
			})
			.collect();
		return Err(format!(
			"the plan of {id} is used up until {}, so {name} could not work; take another agent. \
			 Those that can work: {}",
			until.strftime("%a %-d %b %H:%M"),
			if others.is_empty() {
				String::from("none; tell the user")
			} else {
				others.join(", ")
			},
		));
	}
	let new = Proposal { name, part, pick, command, runs, why };
	app.session.propose(pane, new)
}

/// Fills the popover's `root` with the start form.
fn form(app: &mut Tern, root: NodeId) {
	let offers = agent_tiles::offers(&app.session.agents);
	let spent: Vec<Option<String>> = offers
		.iter()
		.map(|offer| {
			let until = app.session.spent_until(&offer.id)?;
			let when = jobs::moment(until, &jobs::now());
			Some(tr!("stage.team.agent_spent", agent = offer.name.as_str(), when = when.as_str()))
		})
		.collect();
	let first = |ids: &[&str]| -> Option<String> {
		let there = |id: &str| offers.iter().position(|o| o.id == id);
		let can = |id: &str| there(id).is_some_and(|at| spent[at].is_none());
		let id = ids.iter().find(|id| can(id));
		let id = id.or_else(|| ids.iter().find(|id| there(id).is_some()));
		let offer = offers.iter().find(|o| id.is_none_or(|id| o.id == *id))?;
		Some(offer.command.clone())
	};
	let here = crate::session::hosts::on_this_machine(app.session.current_host());
	let ui = &mut app.ui;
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
		(Role::Lead, tr!("stage.team.lead"), first(&crew::THINKERS)),
		(Role::Builder, tr!("stage.team.builder"), first(&crew::MAKERS)),
		(Role::Builder, tr!("stage.team.second_builder"), None),
		(Role::Reviewer, tr!("stage.team.reviewer"), first(&crew::THINKERS)),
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
			.chain(offers.iter().zip(&spent).map(|(o, spent)| {
				let name = spent.clone().unwrap_or_else(|| o.name.clone());
				SelectOption::new(o.command.clone(), name).icon(o.icon)
			}))
			.collect();
		let select = Select::<String>::default().label(label).options(options);
		let handle = select.value(chosen.unwrap_or_default()).mount_in(ui, row);
		// Not every agent can work at a time nobody is there.
		ui.on_action::<SelectAction>(handle.root(), |doc, _| {
			super::defer(doc, jobs::check);
			false
		});
		members.push((role, handle));
	}
	let limits = jobs::Limits::mount(ui, root);
	let mut start = NodeId::default();
	ui!(retain ui, root =>
		<div class="tn-team-a"><button class="btn accent dis" ref={&mut start} disabled={true}
			on:click={Action::Start}>{tr!("stage.team.start")}</button></div>
	);
	ui.on_action::<TextAreaAction>(goal.root, |doc, action| {
		let TextAreaAction::Input(_) = action;
		super::defer(doc, jobs::check);
		true
	});
	goal.focus(ui);
	app.desktop.team.form = Some(Form { goal, start, members, limits });
	jobs::check(app);
}

/// Starts the team the form describes, or keeps the job.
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
	if form.limits.later {
		return jobs::keep(app, goal, members);
	}
	close(app);
	if let Err(error) = app.session.start_team(goal, seated(members)) {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&tr!("stage.team.cannot_start"),
			error,
		);
	}
	app.render();
}

fn with_team(session: &mut Session, team: Option<u64>, change: impl FnOnce(&mut Team)) {
	if let Some(team) = team.and_then(|id| session.team_mut(id)) {
		change(team);
		session.keep_team();
	}
}

/// Does `action`, taken in the room of block `room`, in the form or the list.
fn act(app: &mut Tern, room: Option<u64>, action: Action) {
	let session: &mut Session = &mut app.session;
	let team = room.and_then(|id| session.pane(id)?.team());
	match action {
		Action::Start => return start(app),
		Action::New => {
			close(app);
			return popup(app, form);
		},
		Action::Room(team) => {
			close(app);
			return go(app, team);
		},
		Action::List => {
			close(app);
			return popup(app, list);
		},
		Action::Job(job) => {
			close(app);
			return popup(app, |app, root| jobs::summary(app, root, job));
		},
		Action::Run(job) => {
			if let Err(error) = session.start_job(job) {
				jobs::failed(app, &error);
			}
		},
		Action::Hold(job, paused) => {
			if let Err(error) = session.pause_job(job, paused) {
				jobs::failed(app, &error);
			}
		},
		Action::Delete(job) => {
			let summary = app.desktop.team.summary.as_mut();
			if let Some(summary) = summary.filter(|summary| !summary.ending) {
				summary.ending = true;
				return jobs::draw(app);
			}
			let deleted = session.delete_job(job);
			close(app);
			popup(
				app,
				if app.session.jobs().is_empty() {
					form
				} else {
					list
				},
			);
			if let Err(error) = deleted {
				jobs::failed(app, &error);
			}
		},
		Action::Stop => {
			for pane in team.map_or_default(|team| session.stop_team(team)) {
				if let Err(error) = crate::plugins::ops::agents::interrupt(app, pane) {
					tracing::warn!(pane, error, "cannot interrupt a team's agent");
				}
			}
		},
		Action::Show(pane) => session.focus(pane),
		Action::Approve(team) => session.approve_plan(team),
		Action::Pause(paused) => with_team(session, team, |team| team.set_paused(paused)),
		Action::Drop(task) => with_team(session, team, |team| team.drop_task(task)),
		Action::Go(task) => {
			let room = room.and_then(|id| app.stage.registered::<Room>(id));
			let field = room.and_then(|room| answer(&app.ui, room.view, task));
			let said = field.map_or("", |field| app.ui.input_value(field));
			with_team(session, team, |team| team.unblock(task, said));
			// Its row loses the field.
			if let Some(room) = room.filter(|_| field.is_some() && app.ui.focused() == field) {
				room.focus(&mut app.ui);
			}
		},
		Action::Read(task) => {
			let Some(room) = room.and_then(|id| app.stage.registered_mut::<Room>(id)) else {
				return;
			};
			if room.read.contains(&task) {
				room.read.retain(|&other| other != task);
			} else {
				room.read.push(task);
			}
		},
		Action::Say => {
			let Some(room) = room.and_then(|id| app.stage.registered::<Room>(id)) else {
				return;
			};
			let field = room.field;
			let text = field.value(&app.ui);
			let heard = team
				.and_then(|id| app.session.team_mut(id))
				.is_some_and(|team| team.say(&text));
			if !heard {
				return;
			}
			app.session.keep_team();
			field.set_value(&mut app.ui, "");
		},
		Action::Fold(part) => {
			let folded = &mut app.desktop.team.folded[part];
			*folded = !*folded;
		},
		Action::Whole(line) => {
			let Some(room) = room.and_then(|id| app.stage.registered_mut::<Room>(id)) else {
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
		TaskState::Blocked => {
			let aside = task.aside.as_ref().map(Aside::words);
			("ask", aside.unwrap_or_else(|| tr!("stage.team.blocked")))
		},
	}
}

/// What the team of block `pane` waits on the user with: the tasks of the plan
/// and who else does them, a line each, or the first stuck task and all it says
/// it needs.
pub(super) fn waiting(session: &Session, pane: u64, need: Need) -> Vec<String> {
	let Some(team) = session.team_of(pane) else {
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
			.chain(
				needed(team)
					.map(|at| {
						[part(team, at), there_for(&team.members[at]), team.members[at].runs.clone()]
					})
					.map(|words| words.join(" · ")),
			)
			.collect(),
		Need::Blocked => team.blocked().map_or_default(|task| {
			let why = why(team, task.stuck, &task.note);
			let mut lines = why.lines();
			let first = line(task, lines.next().unwrap_or_default());
			std::iter::once(first)
				.chain(lines.map(str::to_owned))
				.collect()
		}),
		Need::Paused => {
			let why = team.log.iter().rev().find(|line| line.said.pauses());
			why.and_then(event).into_iter().collect()
		},
		Need::Stalled => Vec::new(),
		Need::Spent => team
			.resting()
			.map(|(at, until)| {
				let when = jobs::moment(until, &jobs::now());
				tr!("stage.team.goes_on_at", who = part(team, at), when = when.as_str())
			})
			.collect(),
	}
}

/// The members the plan that waits would bring in: those with a task in it, and
/// who reviews ([`Team::admit`]).
fn needed(team: &Team) -> impl Iterator<Item = usize> {
	let needed = |&(at, member): &(usize, &Member)| {
		member.role == Role::Reviewer || team.tasks.iter().any(|task| task.owner == at)
	};
	team.proposed().filter(needed).map(|(at, _)| at)
}

/// What `member` is there for: the words agents use for it in the user's
/// language, else the lead's own.
pub(super) fn there_for(member: &Member) -> String {
	let known = match member.part.to_lowercase().as_str() {
		"researcher" => tr!("stage.team.part_researcher"),
		"builder" => tr!("stage.team.part_builder"),
		"designer" => tr!("stage.team.part_designer"),
		"tester" => tr!("stage.team.part_tester"),
		"writer" => tr!("stage.team.part_writer"),
		"reviewer" => tr!("stage.team.part_reviewer"),
		_ => return member.part.clone(),
	};
	known.into_owned()
}

/// The same beside the name of member `at`, unless that says it.
fn beside(team: &Team, at: usize) -> String {
	let what = there_for(&team.members[at]);
	if what == part(team, at) {
		String::new()
	} else {
		what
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
	if let Some(until) = team.rests_until(at) {
		let when = jobs::moment(until, &jobs::now());
		return (Turn::Idle, tr!("stage.team.plan_back", when = when.as_str()).into());
	}
	let moving = matches!(team.phase, TeamPhase::Planning | TeamPhase::Running);
	// The user is answered in a paused team too.
	let on = if (moving && team.at_work(at)) || team.answers(at) {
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
		Role::Lead | Role::Builder if let Some(task) = with(TaskState::Working) => {
			(on, tr!("stage.team.works_on", task = task.id).into())
		},
		Role::Lead if !team.tasks.is_empty() => (Turn::Past, tr!("stage.team.planned")),
		Role::Reviewer if let Some(task) = with(TaskState::Review) => {
			(on, tr!("stage.team.checks", task = task.id).into())
		},
		_ if team.phase == TeamPhase::Finished => (Turn::Past, tr!("stage.team.done")),
		_ => (Turn::Idle, tr!("stage.team.waits")),
	}
}

/// What member `at` does. What its program says it does right now tells more
/// than its part.
fn does(session: &Session, team: &Team, at: usize) -> String {
	let (turn, words) = turn(team, at);
	let now = session
		.pane(team.members[at].pane)
		.filter(|_| turn == Turn::On)
		.and_then(Pane::activity)
		.and_then(|text| text.lines().next())
		.filter(|text| !text.trim().is_empty());
	now.map_or_else(|| words.into_owned(), str::to_owned)
}

/// What a member last wrote to the user from line `seen` of the chat on: who,
/// and the first words. The goal, the first line, is no letter.
fn letter(team: &Team, seen: usize) -> Option<(String, String)> {
	let new = team.log.iter().skip(seen.max(team.old).max(1));
	new.rev()
		.filter(|line| line.to.is_none() && line.said == Said::Words)
		.find_map(|line| {
			let words = line.text.lines().next().unwrap_or_default();
			Some((part(team, line.from?), words.to_owned()))
		})
}

/// What block `pane` is called in the team it works for, for its header;
/// `None` for a block outside it.
pub(super) fn part_of(session: &Session, pane: u64) -> Option<String> {
	let team = session.team_of(pane)?;
	Some(part(team, team.member_of(pane)?))
}

/// What a screen reader calls `task`: its row may be folded to its ring.
fn called(task: &Task) -> String {
	let title = task.text.lines().next().unwrap_or_default();
	format!("{}. {title} · {}", task.id, state(task).1)
}

/// What the user reads for member `at`: the name the lead gave it, else its
/// part, numbered as in its name when it shares it.
fn part(team: &Team, at: usize) -> String {
	let member = &team.members[at];
	let part = match member.role {
		Role::Lead => tr!("stage.team.lead_name"),
		Role::Builder if !crew::unnamed(&member.name) => return member.name.clone(),
		Role::Builder => tr!("stage.team.builder"),
		Role::Reviewer if !member.name.eq_ignore_ascii_case("Reviewer") => {
			return member.name.clone();
		},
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

/// What the agent of `member`, in `pane`, runs as: the model its chat shows and
/// how hard that thinks (`Opus 5.6 · High`), its name until it says so. A
/// builder nobody said more of shows that it makes images, which other agents
/// can't. Both words of it, the second where known; `None` while its
/// block runs no agent.
pub(super) fn runs_as(pane: &Pane, member: &Member) -> Option<(String, Option<String>)> {
	let command = pane.agent.command.as_deref()?;
	let id = agent_tiles::id_of(command);
	let agent = match Program::named(id) {
		Program::Agent | Program::Other => id,
		program => program.label(),
	};
	// One that took its chat up again has no flags any more.
	let picked = [command, &member.command]
		.iter()
		.any(|command| command.contains(" --model") || command.contains(" --effort"));
	let unsaid = member.part.is_empty() && !picked;
	if member.role == Role::Builder && unsaid && crew::makes_images(id) {
		return Some((agent.to_owned(), Some(tr!("stage.team.makes_images").into())));
	}
	let runs = model(pane).filter(|model| !model.trim().is_empty());
	let effort = effort(pane).and_then(|effort| {
		let mut rest = effort.chars();
		let first = rest.next()?;
		Some(first.to_uppercase().chain(rest).collect())
	});
	Some((runs.unwrap_or_else(|| agent.to_owned()), effort))
}

/// What was written down about `task` while it was worked on, in parts: what
/// each is, and its lines with their class. Parts with nothing in them are
/// left out.
fn written(task: &Task) -> Vec<(Cow<'static, str>, Vec<(&'static str, String)>)> {
	let plain = |text: &str| ("tn-team-ln", text.trim().to_owned());
	let all = |lines: &[String]| lines.iter().map(|line| plain(line)).collect::<Vec<_>>();
	let one = |text: &str| Vec::from_iter((!text.trim().is_empty()).then(|| plain(text)));
	let mut checks = Vec::new();
	for check in task.checks.iter().rev().take(CHECKS).rev() {
		checks.push(if check.code == 0 {
			("tn-team-ln good", check.cmd.clone())
		} else {
			let cmd = check.cmd.as_str();
			("tn-team-ln odd", tr!("stage.team.led_exit", cmd = cmd, code = check.code))
		});
	}
	// What the last one printed says why it failed.
	if let Some(last) = task.checks.last().filter(|check| check.code != 0) {
		let tail = last.tail.trim_end();
		if !tail.is_empty() {
			checks.push(("tn-team-out", tail.to_owned()));
		}
	}
	// A blocked task's row says its note already.
	let note = if task.state == TaskState::Done {
		&*task.note
	} else {
		""
	};
	let commit = task.commit.as_deref().unwrap_or_default();
	let commit = commit.get(..commit.len().min(9)).unwrap_or(commit);
	let parts = [
		(tr!("stage.team.led_result"), one(note)),
		(tr!("stage.team.led_decided"), all(&task.decided)),
		(tr!("stage.team.led_failed"), all(&task.failed)),
		(tr!("stage.team.led_checks"), checks),
		(tr!("stage.team.led_next"), one(&task.next)),
		(tr!("stage.team.led_files"), one(&task.files.join("\n"))),
		(tr!("stage.team.led_commit"), one(commit)),
		(tr!("stage.team.led_machine"), one(task.machine.as_deref().unwrap_or_default())),
	];
	let parts = parts.into_iter().filter(|(_, lines)| !lines.is_empty());
	parts.collect()
}

/// The files a task may change: by name in one line, the folders they are in
/// being the agents' to know, or as `whole` paths, a line each.
fn files(task: &Task, whole: bool) -> String {
	if whole {
		return task.files.join("\n");
	}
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

/// The most checks of a task its row shows, the last ones.
const CHECKS: usize = 5;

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
		(Said::Problem | Said::Widened(_), _) => name(line.from),
		// The lead plans a task of its own.
		(_, to) if to == line.from => name(line.from),
		_ => tr!("stage.team.to", from = name(line.from), to = name(line.to)),
	};
	let what = match line.said {
		Said::Words
		| Said::Plan
		| Said::Approved
		| Said::Unsaved
		| Said::Reopened
		| Said::Unsure
		| Said::Away
		| Said::Restarted
		| Said::Relieved
		| Said::Swapped
		| Said::PlanOut
		| Said::Spent
		| Said::Talked
		| Said::Resumed => return who,
		Said::Task(task) | Said::GoOn(task) => tr!("stage.team.task_no", task = task),
		Said::Done(task) => tr!("stage.team.hands_in", task = task),
		Said::Passed(task) => tr!("stage.team.passes", task = task),
		Said::Back(task) => tr!("stage.team.sends_back", task = task),
		Said::Blocked(task) => tr!("stage.team.is_stuck", task = task),
		Said::Dropped(task) => tr!("stage.team.takes_back", task = task),
		Said::Widened(task) => tr!("stage.team.widens", task = task),
		Said::Problem => tr!("stage.team.found_problem").into_owned(),
	};
	format!("{who} · {what}")
}

/// A line that is an event rather than words, told across the chat.
fn event(line: &Line) -> Option<String> {
	match line.said {
		Said::Plan => Some(tr!("stage.team.plan_in").into_owned()),
		Said::Approved => Some(tr!("stage.team.approved").into_owned()),
		// Else it is the user's answer.
		Said::GoOn(task) if line.text.is_empty() => Some(tr!("stage.team.goes_on", task = task)),
		Said::Unsaved => Some(tr!("stage.team.unsaved").into_owned()),
		Said::Reopened => Some(tr!("stage.team.reopened").into_owned()),
		Said::Unsure => Some(tr!("stage.team.unsure", who = line.text.as_str())),
		Said::Away => Some(tr!("stage.team.away", who = line.text.as_str())),
		Said::Restarted => Some(tr!("stage.team.restarted", who = line.text.as_str())),
		Said::Relieved => Some(tr!("stage.team.relieved", who = line.text.as_str())),
		Said::Swapped => Some(tr!("stage.team.swapped", who = line.text.as_str())),
		Said::PlanOut => Some(tr!("stage.team.nobody_left", who = line.text.as_str())),
		Said::Spent => Some(tr!("stage.team.units_spent").into_owned()),
		Said::Talked => Some(tr!("stage.team.talked", count = line.text.as_str())),
		Said::Resumed => Some(tr!("stage.team.resumed", who = line.text.as_str())),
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
/// while a room in sight shows it: its letters fly there.
pub(super) fn seat(app: &mut Tern, pane: u64) -> Option<Vec2> {
	let shown = app.session.visible();
	let mut rooms = app.stage.registered_entries::<Room>();
	let (view, at) = rooms.find_map(|(id, room)| {
		let its = app.session.pane(id).filter(|_| shown.contains(&id))?.team();
		let team = app.session.team(its?)?;
		let at = team.member_of(pane)?;
		// Those without a block have no desk either.
		Some((room.view, team.there().position(|(i, _)| i == at)?))
	})?;
	let bots = app
		.ui
		.query_all_in(view, ".tn-team-seat .tn-team-bot")
		.ok()?;
	let rect = app.ui.rect(*bots.get(at)?).raw();
	(rect.w > 0.0).then(|| Vec2::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0))
}

/// Puts the teams on the button and in the open list; a letter to the user in
/// a room out of sight shows in a toast that leads there, and what a team waits
/// for in the inbox. [`crate::needs`] asks for that with a card.
fn sync(app: &mut Tern) {
	// Nobody is there to wake the machine for a team that works by itself.
	let keep = app.session.works_alone().then_some(KeepAwake::System);
	app.system.prevent_sleep(keep);
	super::colab::count(app);
	let seen = std::mem::take(&mut app.desktop.team.seen);
	let several = app.session.teams.len() > 1;
	let mut toasts = Vec::new();
	let mut waits = Vec::new();
	let mut now = Vec::new();
	for team in &app.session.teams {
		let was = seen.iter().find(|was| was.team == team.id);
		let was = was.copied().unwrap_or_default();
		let shut = !app.session.shows_room(team.id);
		let need = team.needs_user();
		let lines = team.log.len();
		let from = if was.lines > lines { 0 } else { was.lines };
		let letter = letter(team, from).filter(|_| shut);
		now.push(Seen {
			team: team.id,
			need,
			lines,
			unread: shut && lines > 0 && (was.unread || letter.is_some()),
		});
		if let Some((mut from, words)) = letter {
			if several {
				let goal = team.goal.lines().next().unwrap_or_default();
				from = format!("{from} · {goal}");
			}
			toasts.push((team.id, from, words));
		}
		if need != was.need {
			// The inbox keeps it, and the system tells it, unless the room is in
			// sight.
			let said = need
				.filter(|_| shut || !app.session.window_focused)
				.map(|need| need.words().into_owned());
			waits.push((team.id, said));
		}
	}
	for was in seen {
		if was.need.is_some() && !now.iter().any(|team| team.team == was.team) {
			waits.push((was.team, None));
		}
	}
	let panel = &mut app.desktop.team;
	if let Some((button, count)) = panel.button {
		let dot = now.iter().any(|team| team.need.is_some() || team.unread);
		app.ui.toggle_class(button, "tn-team-waits", dot);
		app.ui.toggle_class(button, "many", several);
		let many = tr!("stage.team.count", count = now.len());
		app.ui.set_text(count, if several { &many } else { "" });
	}
	panel.seen = now;
	let list = panel.list;
	for (team, from, words) in toasts {
		let label = tr!("stage.team.show_room");
		let level = ToastLevel::Info;
		stencil_kit::toast_action(&mut app.ui, level, &from, &words, &label, "", move |doc| {
			super::defer(doc, move |app| go(app, team));
		});
	}
	if !waits.is_empty() {
		super::defer(&mut app.ui, move |app| {
			for (team, said) in waits {
				app.session.team_waits(team, said);
			}
			app.render();
		});
	}
	if let Some(list) = list {
		draw_list(app, list);
	}
	jobs::draw(app);
}

/// Puts the team in the room of block `pane`, whose root is `owner`.
fn draw(app: &mut Tern, owner: NodeId, pane: u64) {
	if !app.session.visible().contains(&pane) {
		return;
	}
	let [desks, side] = app.desktop.team.folded;
	// The exiting block may still be sliding out when its id is reused.
	let room = app.stage.registered_mut::<Room>(pane);
	let Some(room) = room.filter(|room| room.root == owner) else {
		return;
	};
	let team = app.session.pane(pane).and_then(Pane::team);
	let team = team.and_then(|id| app.session.team(id));
	app.ui.toggle_class(room.none, "off", team.is_some());
	app.ui.toggle_class(room.view, "off", team.is_none());
	let Some(team) = team else {
		app.ui.add_class(room.foot, "off");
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
	let heard = team.live() && team.there().any(|(_, m)| !m.gone);
	ui.toggle_class(foot, "off", !heard);
	if team.log.len() < room.lines {
		// Another team took the place of the one that ended.
		room.lines = 0;
		room.whole.clear();
		room.read.clear();
	}
	// The chat stays at its end unless the user went up to read.
	let below = !room.keep
		&& chat(ui, view).is_none_or(|log| ui.node(log).scroll[1] >= ui.max_scroll(log)[1] - 24.0);
	if room.keep {
		// Another look may come before that line has its new length.
		ui.after_layout(view, move |doc| {
			super::defer(doc, move |app| {
				if let Some(room) = app.stage.registered_mut::<Room>(pane) {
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
	let (whole, read) = (&room.whole, &room.read);

	// In the plan's order, so a task keeps its place as it moves on; only one
	// that waits for the user comes first. What the user approves shows by who
	// does it, before what they approved.
	let plan = team.awaits_approval();
	let side = side && !plan;
	let mut tasks: Vec<&Task> = team.tasks.iter().collect();
	if plan {
		tasks.sort_by_key(|t| (t.state != TaskState::Proposed, t.owner));
	} else {
		tasks.sort_by_key(|t| t.state != TaskState::Blocked);
	}
	let proposed = |task: &Task| plan && task.state == TaskState::Proposed;
	// The first of each member's proposed tasks names it.
	let firsts: Vec<u32> = team
		.members
		.iter()
		.enumerate()
		.filter_map(|(at, _)| tasks.iter().find(|t| proposed(t) && t.owner == at))
		.map(|task| task.id)
		.collect();
	// Who comes with the plan, over its first task; who has none after them all.
	let new = |at: usize| {
		let member = &team.members[at];
		plan && member.is_proposed() && needed(team).any(|other| other == at)
	};
	let others: Vec<usize> = needed(team)
		.filter(|&at| plan && !tasks.iter().any(|task| proposed(task) && task.owner == at))
		.collect();
	let (newcomers, asked) = (needed(team).count(), tasks.iter().filter(|t| proposed(t)).count());
	let count = tasks.len();
	let done = tasks.iter().filter(|t| t.state == TaskState::Done).count();
	let paused = team.phase == TeamPhase::Paused;
	// Then the button that lets it go on is over the field.
	let resumes = team.needs_user() == Some(Need::Paused);
	let goal = team.goal.lines().next().unwrap_or_default();
	let seats: Vec<usize> = team.there().map(|(at, _)| at).collect();
	let many = seats.len() > 5;
	// A lead alone at its desk leaves the height to the plan.
	let alone = plan && seats.len() == 1;
	let desks = desks || alone;
	let icon = |at: usize| {
		let pane = app.session.pane(team.members[at].pane);
		let command = pane.and_then(|p| p.agent.command.as_deref());
		agent_tiles::icon_of(command.unwrap_or_default())
	};
	let runs = |at: usize| {
		let member = &team.members[at];
		runs_as(app.session.pane(member.pane)?, member)
	};
	let does = |at: usize| does(&app.session, team, at);
	let subagents = &mut app.subagents;
	let branches: Vec<_> = team
		.members
		.iter()
		.map(|member| subagents.of(&app.session, member.pane, ui.now).at_desk())
		.collect();
	// What each said last, over its head, if nobody spoke since.
	let last = team.log.len().checked_sub(1);
	let says = |at: usize| {
		last
			.map(|i| (i, &team.log[i]))
			.filter(|(_, line)| line.from == Some(at) && !line.text.trim().is_empty())
	};
	let working: Vec<usize> = seats
		.iter()
		.copied()
		.filter(|&at| turn(team, at).0 == Turn::On)
		.collect();
	ui!(patch ui, view =>
		<div class="tn-team-all">
			<div class="tn-team-h">
				<h2 class="tn-team-t">{goal}</h2>
				if count > 0 && !plan {
					<span class="tn-team-c">{tr!("stage.team.done_of", done = done, count = count)}</span>
				}
				if team.live() {
					if !resumes {
						<button class="btn sm" on:click={Action::Pause(!paused)}>
							{if paused { tr!("stage.team.resume") } else { tr!("stage.team.pause") }}</button>
					}
					<button class="btn sm quiet" on:click={Action::Stop}>{tr!("stage.team.stop")}</button>
				} else {
					<button class="btn sm accent" on:click={Action::New}>{tr!("stage.team.new_team")}</button>
				}
			</div>
			<div class="tn-team-desks" class:folded={desks} class:many={many}>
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
						if let Some((runs, how)) = runs(at) {
							<span class="tn-team-w tn-team-as">
								<span>{runs}</span>
								if let Some(how) = how {
									<span class="tn-team-sep">" · "</span>
									<span class="tn-team-how">{how}</span>
								}
							</span>
						}
						if team.live() && !desks {
							{&branches[at]}
						}
					</button>
				}
				if !alone {
					<button class="icon-btn tn-team-lid" title={lid(desks)} aria-label={tr!("stage.team.members")} aria-expanded={if desks { "false" } else { "true" }}
						on:click={Action::Fold(0)}><i:chev-r/></button>
				}
			</div>
			<div class="tn-team-both" class:folded={side} class:plan={plan}>
				<div class="tn-team-log" role="log" aria-live="polite" tabindex="0" aria-label={tr!("stage.team.chat")}>
					for (i, line) in team.log.iter().enumerate(), key = i {
						<div class={if event(line).is_some() { "tn-team-event" } else { "tn-team-line" }}
							class:mine={line.from.is_none() && event(line).is_none()} class:odd={line.said.pauses()}>
							if let Some(event) = event(line) {
								if line.said.pauses() { <i:warn/> }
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
						<h3 class="tn-team-st">{if plan { tr!("stage.team.plan") } else { tr!("stage.team.tasks") }}</h3>
						if plan && newcomers > 0 {
							<span class="tn-team-c">{tr!("stage.team.plan_count", members = newcomers, tasks = asked)}</span>
						}
						if !plan {
							<button class="icon-btn tn-team-lid" title={lid(side)} aria-label={tr!("stage.team.tasks")} aria-expanded={if side { "false" } else { "true" }}
								on:click={Action::Fold(1)}><i:chev-r/></button>
						}
					</div>
					if count == 0 {
						<p class="tn-team-note">{tr!("stage.team.no_tasks")}</p>
					} else if !plan {
						<div class="tn-team-bar" aria-hidden="true"><span class="tn-team-fill" style:--v={done * 100 / count}/></div>
					}
					<div class="tn-team-list" role="list">
						for task in tasks, key = task.id {
							<div class={format!("tn-team-r {}", state(task).0)} class:next={proposed(task) && !firsts.contains(&task.id)}
								role="listitem" aria-label={called(task)}>
								if firsts.contains(&task.id) {
									if new(task.owner) {
										<div class="tn-team-mem">
											<i:{agent_tiles::icon_of(&team.members[task.owner].command)}/>
											<span class="tn-team-x">
												<span class="tn-team-mn"><span class="tn-team-by">{part(team, task.owner)}</span><span>{beside(team, task.owner)}</span></span>
												<span class="tn-team-runs">{team.members[task.owner].runs.clone()}</span>
												<span class="tn-team-why">{team.members[task.owner].why.clone()}</span>
											</span>
										</div>
									} else {
										<span class="tn-team-by">{part(team, task.owner)}</span>
									}
								}
								if proposed(task) {
									<button class="tn-team-see" class:open={read.contains(&task.id)} aria-expanded={if read.contains(&task.id) { "true" } else { "false" }}
										on:click={Action::Read(task.id)}>
										<span class="tn-team-k" aria-hidden="true">{task.id.to_string()}</span>
										<span class="tn-team-x">
											<span class="tn-team-d">{if read.contains(&task.id) { task.text.trim() } else { task.text.lines().next().unwrap_or_default() }}</span>
											if !task.files.is_empty() {
												<span class="tn-team-why">{files(task, read.contains(&task.id))}</span>
											}
										</span>
									</button>
								} else {
									<button class="tn-team-see" class:open={read.contains(&task.id)} aria-expanded={if read.contains(&task.id) { "true" } else { "false" }}
										on:click={Action::Read(task.id)}>
										<span class="tn-team-k" aria-hidden="true">
											if task.state == TaskState::Done { <i:check/> } else { {task.id.to_string()} }
										</span>
										<span class="tn-team-x">
											<span class="tn-team-d">{if read.contains(&task.id) { task.text.trim() } else { task.text.lines().next().unwrap_or_default() }}</span>
											<span class="tn-team-why">{format!("{} · {}", part(team, task.owner), state(task).1)}</span>
											if task.state == TaskState::Blocked {
												<span class="tn-team-why">{why(team, task.stuck, &task.note)}</span>
											}
											if task.state == TaskState::Proposed && !task.files.is_empty() {
												<span class="tn-team-why">{files(task, false)}</span>
											}
										</span>
									</button>
								}
								if team.can_drop(task) {
									<button class="icon-btn" title={tr!("stage.team.drop")} aria-label={tr!("stage.team.drop")}
										on:click={Action::Drop(task.id)}><i:x/></button>
								}
								if read.contains(&task.id) && !proposed(task) {
									<div class="tn-team-led">
										for (i, (label, lines)) in written(task).into_iter().enumerate(), key = i {
											<div class="tn-team-lp">
												<span class="tn-team-lh">{label}</span>
												for (j, line) in lines.into_iter().enumerate(), key = j {
													<span class={line.0}>{line.1}</span>
												}
											</div>
										}
									</div>
								}
								if team.can_go_on(task) {
									<span class="tn-team-answer">
										<input class="tn-team-in" data-task={task.id.to_string()} autocomplete="off"
											placeholder={tr!("stage.team.answer")} aria-label={tr!("stage.team.answer")}/>
										<button class="btn sm" on:click={Action::Go(task.id)}>{tr!("stage.team.go_on")}</button>
									</span>
								}
							</div>
						}
						for at in others, key = at {
							<div class="tn-team-r" role="listitem">
								<div class="tn-team-mem">
									<i:{agent_tiles::icon_of(&team.members[at].command)}/>
									<span class="tn-team-x">
										<span class="tn-team-mn"><span class="tn-team-by">{part(team, at)}</span><span>{beside(team, at)}</span></span>
										<span class="tn-team-runs">{team.members[at].runs.clone()}</span>
										<span class="tn-team-why">{team.members[at].why.clone()}</span>
									</span>
								</div>
							</div>
						}
					</div>
				</div>
			</div>
			if let Some(status) = status(team, side) {
				<div class="tn-team-ask">
					<p class="tn-team-s" role="status">{status}</p>
					if team.awaits_approval() {
						<button class="btn accent" on:click={Action::Approve(team.id)}>{tr!("stage.team.approve")}</button>
					} else if resumes {
						<button class="btn accent" on:click={Action::Pause(false)}>{tr!("stage.team.resume")}</button>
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
	use stencil_ui::{InputEvent, Modifiers};

	use super::*;
	use crate::{
		settings::{ReduceMotion, Settings},
		team::Act,
	};

	/// A window that shows the room of a team whose plan has one task.
	fn with_plan(files: &[&str], text: &str) -> Tern {
		let settings = Settings { reduce_motion: ReduceMotion::On, ..Settings::default() };
		let mut session = Session::new(settings, std::env::temp_dir(), true);
		for _ in 0..2 {
			session.new_tab();
		}
		let panes: Vec<u64> = session.tabs.iter().map(|tab| tab.focus).collect();
		let mut team = Team::new("ship it".into(), vec![
			(panes[0], "Lead".into(), Role::Lead),
			(panes[1], "Builder".into(), Role::Builder),
			(panes[2], "Reviewer".into(), Role::Reviewer),
		])
		.expect("a whole team");
		let files = files.iter().map(|&file| file.into()).collect();
		let add = Act::Add { to: "Builder".into(), files, text: text.into() };
		team.act(panes[0], add).expect("the lead adds");
		team.act(panes[0], Act::Ready).expect("the plan is whole");
		let id = team.id;
		session.teams.push(team);
		session.show_room(id);
		let mut app = Tern::new(session);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		drawn(&mut app);
		app
	}

	fn drawn(app: &mut Tern) {
		app.drain_deferred();
		app.render();
		app.ui.update(16.0);
	}

	/// The only node of the room that matches `selector`.
	fn only(app: &Tern, selector: &str) -> NodeId {
		let found = app
			.ui
			.query_all_in(app.ui.root(), selector)
			.expect("a selector");
		assert_eq!(found.len(), 1, "{selector}");
		found[0]
	}

	#[test]
	fn an_answer_to_a_stuck_task_reaches_its_builder() {
		let mut app = with_plan(&[], "draw the cover");
		let team = &mut app.session.teams[0];
		team.approve_plan();
		let builder = team.members[1].pane;
		let stuck = Act::Block { task: 1, note: "old logo or new?".into() };
		team.act(builder, stuck).expect("the builder is stuck");
		while team.next_prompt(1).is_some() {}
		drawn(&mut app);

		let field = only(&app, ".tn-team-in");
		app.ui.focus(field);
		app.ui.set_input_value(field, "keep the old one");
		app.ui.handle_input(InputEvent::KeyDown {
			key:      Key::Enter,
			mods:     Modifiers::default(),
			repeat:   false,
			physical: Default::default(),
		});
		drawn(&mut app);

		assert_ne!(app.session.teams[0].tasks[0].state, TaskState::Blocked);
		let builder = app.session.pane(builder).expect("its block");
		let prompt = builder.agent.prompt.as_deref().expect("it is told");
		assert!(prompt.contains("keep the old one"), "{prompt}");
	}

	#[test]
	fn a_team_that_paused_itself_says_why_and_resumes_from_the_button_over_the_field() {
		let mut app = with_plan(&[], "draw the cover");
		let team = &mut app.session.teams[0];
		team.approve_plan();
		let (lead, mut said) = (team.members[0].pane, 0);
		while team.phase != TeamPhase::Paused {
			let line = Act::Send { to: "User".into(), text: "still here".into() };
			team.act(lead, line).expect("the user hears it");
			said += 1;
		}
		drawn(&mut app);
		let why = app.ui.text_content(only(&app, ".tn-team-event.odd"));
		assert_eq!(why, tr!("stage.team.talked", count = said));

		// It is the only button of that name.
		let resume = tr!("stage.team.resume");
		let buttons = app.ui.query_all_in(app.ui.root(), ".tn-team-room .btn");
		let mut buttons = buttons.expect("a selector");
		buttons.retain(|&button| app.ui.text_content(button) == resume);
		assert_eq!(buttons, [only(&app, ".tn-team-ask .btn")]);
		assert!(app.ui.click(buttons[0]));
		drawn(&mut app);
		assert_eq!(app.session.teams[0].phase, TeamPhase::Running);
	}

	#[test]
	fn a_task_of_the_plan_unfolds_to_its_whole_paths_and_folds_again() {
		let path = "src/report/pdf.rs";
		let mut app = with_plan(&[path], "write the PDF\nwith Thai fonts");
		let row = only(&app, ".tn-team-see");
		let says = |app: &Tern| app.ui.text_content(row);
		assert!(says(&app).contains("pdf.rs") && !says(&app).contains(path), "{}", says(&app));

		assert!(app.ui.click(row));
		drawn(&mut app);
		assert!(says(&app).contains(path) && says(&app).contains("Thai fonts"), "{}", says(&app));

		app.ui.focus(row);
		app.ui.handle_input(InputEvent::KeyDown {
			key:      Key::Enter,
			mods:     Modifiers::default(),
			repeat:   false,
			physical: Default::default(),
		});
		drawn(&mut app);
		assert!(!says(&app).contains(path), "{}", says(&app));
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
	fn the_lead_of_a_paused_team_shows_that_it_answers_the_user() {
		let mut team = Team::new("ship it".into(), vec![
			(1, "Lead".into(), Role::Lead),
			(2, "Builder".into(), Role::Builder),
			(3, "Reviewer".into(), Role::Reviewer),
		])
		.expect("a whole team");
		team.set_paused(true);
		assert_eq!(turn(&team, 0), (Turn::Idle, tr!("stage.team.waits")), "no plan yet");
		assert!(team.say("why so quiet?"));
		team.next_prompt(0).expect("what the user wrote");
		assert_eq!(turn(&team, 0), (Turn::On, tr!("stage.team.answers")));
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
	fn a_builder_goes_by_the_name_its_lead_gave_it() {
		let team = Team::new("ship it".into(), vec![
			(1, "Lead".into(), Role::Lead),
			(2, "Images".into(), Role::Builder),
			(3, "Builder".into(), Role::Builder),
			(4, "Reviewer".into(), Role::Reviewer),
		])
		.expect("a whole team");
		assert_eq!(part(&team, 1), "Images");
		assert_eq!(part(&team, 2), tr!("stage.team.builder"));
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
