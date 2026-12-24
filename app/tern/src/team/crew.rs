//! Who a team can be made of: what each installed agent is good at, the
//! models and thinking levels it offers, and the words a lead asks for one
//! with (`tern team member Web --as claude:sonnet:medium`).

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use tern_acpchat::{Choice, Choices};

use super::{MAX_MEMBERS, Role};
use crate::browse::quote;

/// Who leads and reviews unless the lead says otherwise, the first one
/// installed.
pub const THINKERS: [&str; 3] = ["claude", "omp", "codex"];
/// Who builds unless the lead says otherwise.
pub const MAKERS: [&str; 3] = ["codex", "claude", "omp"];
/// What Tern itself calls a builder, numbered when there are several.
const BUILDER: &str = "Builder";
/// The words agents use for a thinking level, for an agent that never said
/// which it has.
const EFFORTS: [&str; 8] = ["none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra"];

/// An agent a team can take.
#[derive(Clone, Debug)]
pub struct Agent {
	/// Its id (`claude`).
	pub id:      String,
	/// Its name.
	pub name:    String,
	/// What its block runs.
	pub command: String,
	/// What it offered when a chat with it was last opened.
	pub choices: Choices,
}

/// One seat of a team, as the lead or the user filled it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seat {
	/// What the others call it, one word.
	pub name:    String,
	/// Its part.
	pub role:    Role,
	/// What its block runs.
	pub command: String,
}

/// The agents installed for this user, omp first, as this process finds them.
/// Those that never told a chat which models they have are asked now, which
/// takes some seconds.
#[cfg(desktop)]
pub fn asked() -> Vec<Agent> {
	let path = std::env::var_os("PATH").unwrap_or_default();
	let omp = stencil_os::path::which("omp", &path, None).map(|_| Agent {
		id:      String::from("omp"),
		name:    String::from("omp"),
		command: crate::settings::DEFAULT_AGENT.into(),
		choices: Choices::default(),
	});
	let mut chats = crate::acp::agents();
	chats.retain(|agent| agent.available);
	let choices = crate::acp::ask_choices(&chats);
	omp.into_iter()
		.chain(
			chats
				.into_iter()
				.zip(choices)
				.map(|(agent, choices)| Agent {
					command: crate::agents::acp_command(&agent.id),
					choices,
					id: agent.id,
					name: agent.name,
				}),
		)
		.collect()
}

/// What agent `id` is good at, for a lead that gives it work; `None` for one
/// Tern knows nothing of.
fn good_at(id: &str) -> Option<&'static str> {
	Some(match id {
		"claude" => {
			"code, long and careful reasoning, plans, review, writing, interfaces; reads images but \
			 CANNOT make them"
		},
		"codex" => "code, debugging, long work in the shell, review; MAKES and edits images",
		"agy" => "code, web interfaces, reading images; MAKES images",
		"copilot" => "code, work on GitHub",
		"vibe" => "code, small changes",
		"omp" => "code, with whichever model the user set it to",
		_ => return None,
	})
}

/// What is known of a model of agent `id` beside its name, for a lead that has
/// to pick one; `None` for most: their names and their makers' words are all
/// there is.
fn known_for(id: &str, model: &str) -> Option<&'static str> {
	let is = |part: &str| model.to_lowercase().contains(part);
	match id {
		"claude" if is("haiku") => Some("small and fast: plain work and look-ups"),
		"claude" if is("sonnet") => Some("everyday code, cheaper than opus"),
		"claude" if is("opus") => Some("the strong one: design, hard bugs, review"),
		"agy" if is("helium") => {
			Some("fast: looking things up, reading a lot; more effort the deeper it has to dig")
		},
		_ => None,
	}
}

/// Whether agent `id` makes images ([`good_at`] says so too).
pub fn makes_images(id: &str) -> bool {
	matches!(id, "codex" | "agy")
}

/// Whether a builder is called `name` for want of one the lead gave it
/// ([`seats`]).
pub fn unnamed(name: &str) -> bool {
	name
		.strip_prefix(BUILDER)
		.is_some_and(|nth| nth.chars().all(|c| c.is_ascii_digit()))
}

/// The installed agents, each with its models and thinking levels and what it
/// is good at, and how to pick among them: what `tern team agents` prints.
pub fn describe(agents: &[Agent]) -> String {
	let mut out = String::new();
	let list = |choices: &[Choice]| {
		let words = choices.iter().map(|c| {
			if c.name.eq_ignore_ascii_case(&c.id) {
				c.id.clone()
			} else {
				format!("{} ({})", c.id, c.name)
			}
		});
		words.collect::<Vec<_>>().join(", ")
	};
	for agent in agents {
		let good = good_at(&agent.id).unwrap_or("an agent the user added; ask them what it is for");
		let _ = writeln!(out, "{}  {}\n  good at: {good}", agent.id, agent.name);
		let Choices { models, efforts } = &agent.choices;
		if models.is_empty() {
			out.push_str("  models: not known, as it did not say; leave the model out\n");
		} else {
			let _ = writeln!(out, "  models: {}", list(models));
		}
		for model in models {
			if let Some(known) = known_for(&agent.id, &model.id) {
				let _ = writeln!(out, "    {}: {known}", model.id);
			}
		}
		if !efforts.is_empty() {
			let _ = writeln!(out, "  effort: {}", list(efforts));
		}
	}
	let _ = write!(
		out,
		"\nHow to choose:\n- As few members as the work needs: one builder and a reviewer for \
		 something easy, more only where parts can go on side by side; at most {MAX_MEMBERS} beside \
		 the lead.\n- Each part goes to an agent that is good at it. For looking things up, in the \
		 project or on the web, take agy:gemini-helium if it is there: `low` for a fact, `high` for \
		 a thorough look.\n- A strong model at high effort for design, hard bugs and review; a \
		 small or fast one, or lower effort, for plain work you can describe exactly: it is done \
		 sooner and uses less of the user's plan.\n- Leave out a model or effort you know nothing \
		 of: the agent then takes its own.\n- What the user asks for goes before all of \
		 this.\n\nPropose each one with AGENT[:MODEL[:EFFORT]], for example:\n\n  tern team member \
		 Scout --part researcher --as agy:gemini-helium:low \"finds what others do, fast\"\n  tern \
		 team member Reviewer --part reviewer --as claude:opus:high \"careful, and not the one who \
		 builds\"\n",
	);
	out
}

/// The members `(name, role, command)` with a name each, one word as the
/// agents type them in `tern team send`.
///
/// # Errors
/// A name two members have, or one Tern gives itself.
pub fn seats(chosen: Vec<(Option<String>, Role, String)>) -> Result<Vec<Seat>, String> {
	let unnamed = chosen
		.iter()
		.filter(|(name, role, _)| *role == Role::Builder && name.is_none())
		.count();
	let mut nth = 0;
	let mut seats: Vec<Seat> = Vec::with_capacity(chosen.len());
	for (name, role, command) in chosen {
		let name = match (role, name) {
			(Role::Lead, _) => String::from("Lead"),
			(Role::Reviewer, _) => String::from("Reviewer"),
			(Role::Builder, Some(name)) => name,
			(Role::Builder, None) if unnamed == 1 => BUILDER.into(),
			(Role::Builder, None) => {
				nth += 1;
				format!("{BUILDER}{nth}")
			},
		};
		if seats
			.iter()
			.any(|seat| seat.name.eq_ignore_ascii_case(&name))
		{
			return Err(format!("two members are called {name}; give each a name of its own"));
		}
		seats.push(Seat { name, role, command });
	}
	Ok(seats)
}

/// The command of the first of `ids` installed, else of the first agent.
pub fn pick(agents: &[Agent], ids: &[&str]) -> String {
	ids.iter()
		.find_map(|id| agents.iter().find(|agent| agent.id == *id))
		.unwrap_or(&agents[0])
		.command
		.clone()
}

/// What a block runs for `AGENT[:MODEL[:EFFORT]]`, one of `agents`, and the
/// same for the user to read (`Claude Code · Sonnet 5.6 · Medium`).
///
/// # Errors
/// An agent, model or thinking level that isn't there; the error lists what
/// is, for the agent that asked.
pub fn choice(agents: &[Agent], pick: &str) -> Result<(String, String), String> {
	if agents.is_empty() {
		return Err(String::from("no agent is installed; the user adds one in Settings › Agents"));
	}
	let (agent, rest) = pick.split_once(':').unwrap_or((pick, ""));
	let agent = agent.trim();
	let agent = agents
		.iter()
		.find(|a| a.id.eq_ignore_ascii_case(agent) || a.name.eq_ignore_ascii_case(agent))
		.ok_or_else(|| {
			let known: Vec<&str> = agents.iter().map(|a| a.id.as_str()).collect();
			format!("there is no agent {agent}; installed: {}", known.join(", "))
		})?;
	let Choices { models, efforts } = &agent.choices;
	// A model's id may hold a colon itself; a thinking level never does.
	let is_effort = |word: &str| {
		let known = |c: &Choice| c.id.eq_ignore_ascii_case(word) || c.name.eq_ignore_ascii_case(word);
		efforts.iter().any(known) || EFFORTS.iter().any(|e| e.eq_ignore_ascii_case(word))
	};
	let whole = models.iter().any(|m| m.id == rest);
	let (mut model, mut effort) = match rest.rsplit_once(':') {
		Some((model, effort)) if !whole && (effort.is_empty() || is_effort(effort.trim())) => {
			(model.trim(), effort.trim())
		},
		Some((model, effort)) if !whole && models.iter().any(|m| m.id == model) => {
			return Err(none_such(agent, "effort", effort, efforts));
		},
		_ => (rest.trim(), ""),
	};
	let same =
		|c: &Choice, word: &str| c.id.eq_ignore_ascii_case(word) || c.name.eq_ignore_ascii_case(word);
	// Some lists name a model once for each level (`gemini-helium-low`), and
	// others apart from them: either way of asking finds it.
	let joined = format!("{model}-{effort}");
	if !effort.is_empty() && !models.iter().any(|m| same(m, model)) {
		if models.iter().any(|m| same(m, &joined)) {
			(model, effort) = (&joined, "");
		}
	} else if effort.is_empty()
		&& !model.is_empty()
		&& !models.iter().any(|m| same(m, model))
		&& let Some((base, level)) = model.rsplit_once('-')
		&& efforts.iter().any(|e| same(e, level))
		&& models.iter().any(|m| same(m, base))
	{
		(model, effort) = (base, level);
	}
	let model = choose(agent, "model", model, models)?;
	let effort = choose(agent, "effort", effort, efforts)?;
	let (model_flag, effort_flag) = if agent.id == "omp" {
		("--model", "--thinking")
	} else {
		("--model", "--effort")
	};
	let (mut command, mut runs) = (agent.command.clone(), agent.name.clone());
	for (flag, value) in [(model_flag, model), (effort_flag, effort)] {
		if let Some(Choice { id, name }) = value {
			let _ = write!(command, " {flag}={}", quote(&id));
			let _ = write!(runs, " · {name}");
		}
	}
	Ok((command, runs))
}

/// The one of `choices` that `wanted` names: its id or name, else
/// the only one it is a part of. An agent that never said what it offers
/// takes any word.
fn choose(
	agent: &Agent,
	what: &str,
	wanted: &str,
	choices: &[Choice],
) -> Result<Option<Choice>, String> {
	if wanted.is_empty() {
		return Ok(None);
	}
	if choices.is_empty() {
		return Ok(Some(Choice { id: wanted.to_owned(), name: wanted.to_owned() }));
	}
	let same =
		|c: &&Choice| c.id.eq_ignore_ascii_case(wanted) || c.name.eq_ignore_ascii_case(wanted);
	if let Some(choice) = choices.iter().find(same) {
		return Ok(Some(choice.clone()));
	}
	let part = wanted.to_lowercase();
	let mut near = choices
		.iter()
		.filter(|c| c.id.to_lowercase().contains(&part) || c.name.to_lowercase().contains(&part));
	match (near.next(), near.next()) {
		(Some(choice), None) => Ok(Some(choice.clone())),
		_ => Err(none_such(agent, what, wanted, choices)),
	}
}

fn none_such(agent: &Agent, what: &str, wanted: &str, choices: &[Choice]) -> String {
	let known: Vec<&str> = choices.iter().map(|c| c.id.as_str()).collect();
	format!("{} has no {what} {wanted}; it has: {}", agent.id, known.join(", "))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn agent(id: &str, name: &str, models: &[(&str, &str)], efforts: &[&str]) -> Agent {
		let choice = |id: &str, name: &str| Choice { id: id.into(), name: name.into() };
		Agent {
			id:      id.into(),
			name:    name.into(),
			command: format!("tern acp {id}"),
			choices: Choices {
				models:  models.iter().map(|(id, name)| choice(id, name)).collect(),
				efforts: efforts.iter().map(|e| choice(e, e)).collect(),
			},
		}
	}

	fn agents() -> Vec<Agent> {
		vec![
			agent(
				"claude",
				"Claude Code",
				&[("opus[1m]", "Opus 5.6"), ("sonnet", "Sonnet 5.6"), ("haiku", "Haiku 5.5")],
				&["low", "medium", "high"],
			),
			agent("codex", "Codex", &[], &[]),
			agent("local", "Local", &[("qwen:8b", "Qwen 8B"), ("qwen:32b", "Qwen 32B")], &[]),
		]
	}

	/// What `pick` runs after `tern acp `, and what the user reads.
	fn chosen(pick: &str) -> Result<(String, String), String> {
		let (command, runs) = choice(&agents(), pick)?;
		Ok((command.trim_start_matches("tern acp ").to_owned(), runs))
	}

	#[test]
	fn a_member_runs_the_agent_model_and_effort_the_lead_asked_for() {
		for (pick, command, runs) in [
			("claude code", "claude", "Claude Code"),
			(
				"claude:sonnet:medium",
				"claude --model=sonnet --effort=medium",
				"Claude Code · Sonnet 5.6 · medium",
			),
			(
				"claude:opus:high",
				"claude --model='opus[1m]' --effort=high",
				"Claude Code · Opus 5.6 · high",
			),
			("claude::low", "claude --effort=low", "Claude Code · low"),
			// An agent that never said what it has takes the lead's word, and an
			// id may hold a colon.
			("codex:gpt-5.6:xhigh", "codex --model=gpt-5.6 --effort=xhigh", "Codex · gpt-5.6 · xhigh"),
			("local:qwen:8b", "local --model=qwen:8b", "Local · Qwen 8B"),
		] {
			assert_eq!(chosen(pick), Ok((command.to_owned(), runs.to_owned())), "{pick}");
		}
	}

	#[test]
	fn a_model_listed_with_its_level_or_apart_from_it_is_found_either_way() {
		let apart =
			agent("agy", "Antigravity", &[("gemini-helium", "Gemini Helium")], &["low", "high"]);
		let joined = agent(
			"agy",
			"Antigravity",
			&[("gemini-helium-low", "Gemini Helium (Low)"), ("gemini-helium-high", "Helium (High)")],
			&[],
		);
		for (agent, runs) in [
			(apart, "tern acp agy --model=gemini-helium --effort=low"),
			(joined, "tern acp agy --model=gemini-helium-low"),
		] {
			let agents = [agent];
			for pick in ["agy:gemini-helium:low", "agy:gemini-helium-low"] {
				assert_eq!(choice(&agents, pick).expect(pick).0, runs, "{pick}");
			}
		}
	}

	#[test]
	fn a_wrong_choice_names_the_right_ones() {
		for (pick, says) in [
			("gemini", "claude, codex, local"),
			("claude:gpt-5.6", "claude has no model gpt-5.6; it has: opus[1m], sonnet, haiku"),
			("claude:sonnet:huge", "claude has no effort huge; it has: low, medium, high"),
			("local:qwen", "local has no model qwen; it has: qwen:8b, qwen:32b"),
		] {
			let error = chosen(pick).expect_err(pick);
			assert!(error.contains(says), "{pick}: {error}");
		}
	}

	#[test]
	fn two_seats_never_share_a_name() {
		let seat = |name: Option<&str>| {
			(name.map(str::to_owned), Role::Builder, String::from("tern acp codex"))
		};
		let names = |seats: Vec<Seat>| seats.into_iter().map(|s| s.name).collect::<Vec<_>>();
		let two = seats(vec![seat(None), seat(None)]).map(names);
		assert_eq!(two, Ok(vec!["Builder1".to_owned(), "Builder2".to_owned()]));
		assert!(seats(vec![seat(Some("Web")), seat(Some("web"))]).is_err());
	}

	#[test]
	fn the_list_tells_who_makes_images_and_which_models_there_are() {
		let list = describe(&agents());
		let part = |id: &str| {
			let from = list.find(&format!("{id}  ")).expect(id);
			let rest = &list[from..];
			rest[..rest[1..].find("\n\n").map_or(rest.len(), |at| at + 1)].to_owned()
		};
		assert!(part("claude").contains("CANNOT make them"));
		assert!(part("claude").contains("opus[1m] (Opus 5.6), sonnet (Sonnet 5.6)"));
		assert!(part("claude").contains("effort: low, medium, high"));
		assert!(part("codex").contains("MAKES and edits images"));
		assert!(part("codex").contains("leave the model out"));
	}
}
