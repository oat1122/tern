//! The agents a fresh shell offers (`styles/agent-tiles.css`).
//!
//! A row of tiles in the middle of a terminal that shows nothing but its
//! first prompt ([`Session::fresh_shell`]), one per agent that can start
//! now, as in the palette: omp while it is installed, then each available
//! ACP agent. A click opens the agent in the shell's place
//! ([`Session::agent_over_shell`]). The first character typed puts the row
//! away, and it comes back while the line is empty again; a command run
//! ends it. Only the tiles take the pointer, and none takes keyboard focus,
//! so the terminal under them works as ever. Settings › Agents › Show agents
//! in new terminals ([`crate::settings::Settings::agent_tiles`]) turns it
//! off.

use stencil_i18n::tr;
use stencil_math::Size;
use stencil_ui::{Document, NodeId, ui};
use tern_icons::Icon;

use crate::{agents::Agents, program::Program, session::Session};

/// An agent offered.
pub(super) struct Offer {
	/// Its id (`claude`).
	pub id:      String,
	/// Its name on the tile.
	pub name:    String,
	/// Its tile icon.
	pub icon:    Icon,
	/// Its installed version, when known.
	pub version: String,
	/// What its block runs.
	pub command: String,
}

/// The id of the agent `command` starts ([`Offer::command`], with or without
/// flags after it), or whose chat it takes up again (`--resume codex:…`).
pub(super) fn id_of(command: &str) -> &str {
	let mut words = command.split_whitespace();
	let program = words.next().unwrap_or(command);
	let id = match words.find(|word| *word != "acp") {
		Some("--resume") => words.next().and_then(|chat| Some(chat.split_once(':')?.0)),
		word => word.filter(|word| !word.starts_with('-')),
	};
	id.unwrap_or(program)
}

/// The tile icon of the agent `command` starts ([`id_of`]).
pub(super) fn icon_of(command: &str) -> Icon {
	Program::named(id_of(command)).icon()
}

/// Every agent that can start now, omp first, as the palette lists them.
pub(super) fn offers(agents: &Agents) -> Vec<Offer> {
	let offer = |id: &str, name: &str, version: String, command: String| Offer {
		id: id.to_owned(),
		name: name.to_owned(),
		icon: Program::named(id).icon(),
		version,
		command,
	};
	let omp = agents
		.omp()
		.then(|| offer("omp", "omp", String::new(), crate::settings::DEFAULT_AGENT.into()));
	let acp = agents.list().iter().filter(|a| a.available).map(|a| {
		let version = a.version.clone().unwrap_or_default();
		offer(&a.id, &a.name, version, crate::agents::acp_command(&a.id))
	});
	omp.into_iter().chain(acp).collect()
}

/// How many [`offers`] there are.
fn count(agents: &Agents) -> usize {
	usize::from(agents.omp()) + agents.list().iter().filter(|a| a.available).count()
}

/// A tile with the gap after it (`.tn-agent`, `.tn-agents`' gap).
const TILE: Size = Size { w: 112.0, h: 100.0 };
/// What the tiles leave free around them, the prompt's lines at the top
/// included (`.tn-agents`' padding, the same at the top and the foot for the
/// centered row).
const MARGIN: Size = Size { w: 32.0, h: 128.0 };

/// Whether `count` tiles fit a terminal of `room` clear of its prompt.
fn fits(count: usize, room: Size) -> bool {
	let across = ((room.w - MARGIN.w) / TILE.w).floor();
	across >= 1.0 && (count as f32 / across).ceil() * TILE.h <= room.h - MARGIN.h
}

/// One terminal's row of agents.
pub(super) struct AgentTiles {
	/// `.tn-agents`.
	root:  NodeId,
	/// The terminal's body they lie over.
	body:  NodeId,
	/// The [`Agents::rev`] its tiles show; `None` while it is away.
	shown: Option<u64>,
}

impl AgentTiles {
	/// Mounts an empty row in terminal body `parent`.
	pub(super) fn mount(ui: &mut Document, parent: NodeId) -> Self {
		let root = ui!(retain ui, parent => <div class="tn-agents"/>);
		Self { root, body: parent, shown: None }
	}

	/// Shows the agents found over pane `id`'s shell, or none unless `show`
	/// and they fit.
	pub(super) fn sync(&mut self, ui: &mut Document, id: u64, agents: &Agents, show: bool) {
		if !show && self.shown.is_none() {
			return;
		}
		let count = if show { count(agents) } else { 0 };
		let zoom = ui
			.context::<super::zoom::UiZoom>(ui.root())
			.map_or(1.0, |z| z.0);
		let body = ui.box_size(self.body);
		let room = Size::new(body.w / zoom, body.h / zoom);
		let want = (count > 0 && fits(count, room)).then(|| agents.rev());
		if self.shown == want {
			return;
		}
		self.shown = want;
		let offers = want.map_or_else(Vec::new, |_| offers(agents));
		ui!(patch ui, self.root =>
			<div class="tn-agents" role="group" aria-label={tr!("stage.agent_tiles.open_an_agent")}>
				for offer in offers, key = offer.id.clone() {
					<span class="tn-agent" role="button" aria-label={offer.name.as_str()}
						data-key={offer.id.as_str()}
						on:pointerdown={|_, ev| {
							ev.keep_focus();
							ev.stop();
						}}
						on:click={move |doc, _| {
							let command = offer.command.clone();
							super::defer(doc, move |app| {
								app.session.agent_over_shell(id, command);
								app.render();
							});
						}}>
						<i:{offer.icon} aria-hidden="true"/>
						<span class="tn-agent-n">{offer.name.as_str()}</span>
					</span>
				}
			</div>
		);
	}
}

/// Whether pane `id` shows its agents: a fresh shell on this machine, whose
/// agents they are.
pub(super) fn wanted(session: &Session, id: u64) -> bool {
	session.settings.agent_tiles
		&& crate::session::hosts::host_of(id) == crate::session::hosts::LOCAL
		&& session.fresh_shell(id)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_command_names_its_agent_with_flags_and_when_it_takes_a_chat_up_again() {
		assert_eq!(id_of("tern acp codex --model gpt-5.5"), "codex");
		assert_eq!(id_of("tern acp --resume codex:01a"), "codex");
		assert_eq!(id_of("omp --resume 01a"), "omp");
	}

	#[test]
	fn tiles_wrap_and_stay_away_from_panes_too_small_to_clear_the_prompt() {
		assert!(fits(4, Size::new(1200.0, 700.0)));
		assert!(fits(4, Size::new(300.0, 400.0)), "two rows of two");
		assert!(!fits(4, Size::new(300.0, 300.0)), "no room for the second row");
		assert!(!fits(1, Size::new(900.0, 150.0)), "it would cover the prompt");
		assert!(!fits(1, Size::new(0.0, 0.0)), "not laid out yet");
	}
}
