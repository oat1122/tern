//! Who a team can be made of: what each installed agent is good at, the
//! models and thinking levels it offers, and the words a lead asks for one
//! with (`tern team start --with "Images=codex,Web=claude:sonnet:medium"`).

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use tern_acpchat::{Choice, Choices};

use super::{Role, USER};
use crate::browse::quote;

/// Who leads and reviews unless the lead says otherwise, the first one
/// installed.
pub const THINKERS: [&str; 3] = ["claude", "omp", "codex"];
/// Who builds unless the lead says otherwise.
pub const MAKERS: [&str; 3] = ["codex", "claude", "omp"];
/// What Tern itself calls the members a lead doesn't name.
const TAKEN: [&str; 3] = ["Lead", "Reviewer", USER];
/// What it calls a builder, numbered when there are several.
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
pub fn installed() -> Vec<Agent> {
	let path = std::env::var_os("PATH").unwrap_or_default();
	let omp = stencil_os::path::which("omp", &path, None).map(|_| Agent {
		id:      String::from("omp"),
		name:    String::from("omp"),
		command: crate::settings::DEFAULT_AGENT.into(),
		choices: Choices::default(),
	});
	let chats = crate::acp::agents()
		.into_iter()
		.filter(|agent| agent.available);
	omp.into_iter()
		.chain(chats.map(|agent| Agent {
			command: crate::agents::acp_command(&agent.id),
			choices: crate::acp::choices(&agent.id),
			id:      agent.id,
			name:    agent.name,
		}))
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
		if agent.choices.models.is_empty() {
			out.push_str("  models: not known until a chat with it was opened; leave the model out\n");
		} else {
			let _ = writeln!(out, "  models: {}", list(&agent.choices.models));
		}
		if !agent.choices.efforts.is_empty() {
			let _ = writeln!(out, "  effort: {}", list(&agent.choices.efforts));
		}
	}
	out.push_str(
		"\nGive each part of the work to an agent that can do it, and say why in your plan. Take a \
		 strong model at high effort for design, hard bugs and review; a smaller one, or lower \
		 effort, for plain work you can describe exactly: it is faster and uses less of the user's \
		 plan. What the user asks for goes before all of this.\n\nA member is \
		 [NAME=]AGENT[:MODEL[:EFFORT]], for example:\n\n  tern team start --with \
		 \"Web=claude:sonnet:medium,Images=codex\" --reviewer claude:opus:high \"the goal\"\n",
	);
	out
}

/// The builders `with` and the `reviewer` an agent asks for, of `agents`;
/// Tern picks those it leaves out.
///
/// # Errors
/// An agent, model or thinking level that isn't there, or a name that can't
/// be; the error lists what is, for the agent.
pub fn crew(
	agents: &[Agent],
	with: &[String],
	reviewer: Option<&str>,
) -> Result<Vec<Seat>, String> {
	if agents.is_empty() {
		return Err(String::from("no agent is installed; the user adds one in Settings › Agents"));
	}
	let mut chosen = Vec::new();
	for member in with {
		let (name, command) = asked(agents, member)?;
		chosen.push((name, Role::Builder, command));
	}
	if chosen.is_empty() {
		chosen.push((None, Role::Builder, pick(agents, &MAKERS)));
	}
	let reviewer = match reviewer {
		// One reviewer needs no name of its own.
		Some(reviewer) => asked(agents, reviewer)?.1,
		None => pick(agents, &THINKERS),
	};
	chosen.push((None, Role::Reviewer, reviewer));
	seats(chosen)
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

/// The member `[NAME=]AGENT[:MODEL[:EFFORT]]` asks for: its name, if it has
/// one, and what its block runs.
fn asked(agents: &[Agent], member: &str) -> Result<(Option<String>, String), String> {
	let (name, rest) = match member.split_once('=') {
		Some((name, rest)) => (Some(name.trim()), rest),
		None => (None, member),
	};
	if let Some(name) = name
		&& (name.is_empty()
			|| name.contains(|c: char| c.is_whitespace() || c.is_control() || "\"'`$\\:".contains(c))
			|| TAKEN.iter().any(|taken| taken.eq_ignore_ascii_case(name)))
	{
		return Err(format!(
			"a member can't be called \"{name}\"; use one word, not Lead or Reviewer"
		));
	}
	let (agent, rest) = rest.split_once(':').unwrap_or((rest, ""));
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
	let (model, effort) = match rest.rsplit_once(':') {
		Some((model, effort)) if !whole && (effort.is_empty() || is_effort(effort.trim())) => {
			(model.trim(), effort.trim())
		},
		Some((model, effort)) if !whole && models.iter().any(|m| m.id == model) => {
			return Err(none_such(agent, "effort", effort, efforts));
		},
		_ => (rest.trim(), ""),
	};
	let model = choose(agent, "model", model, models)?;
	let effort = choose(agent, "effort", effort, efforts)?;
	let (model_flag, effort_flag) = if agent.id == "omp" {
		("--model", "--thinking")
	} else {
		("--model", "--effort")
	};
	let mut command = agent.command.clone();
	for (flag, value) in [(model_flag, model), (effort_flag, effort)] {
		if let Some(value) = value {
			let _ = write!(command, " {flag}={}", quote(&value));
		}
	}
	Ok((name.map(str::to_owned), command))
}

/// The id of the one of `choices` that `wanted` names: its id or name, else
/// the only one it is a part of. An agent that never said what it offers
/// takes any word.
fn choose(
	agent: &Agent,
	what: &str,
	wanted: &str,
	choices: &[Choice],
) -> Result<Option<String>, String> {
	if wanted.is_empty() {
		return Ok(None);
	}
	if choices.is_empty() {
		return Ok(Some(wanted.to_owned()));
	}
	let same =
		|c: &&Choice| c.id.eq_ignore_ascii_case(wanted) || c.name.eq_ignore_ascii_case(wanted);
	if let Some(choice) = choices.iter().find(same) {
		return Ok(Some(choice.id.clone()));
	}
	let part = wanted.to_lowercase();
	let mut near = choices
		.iter()
		.filter(|c| c.id.to_lowercase().contains(&part) || c.name.to_lowercase().contains(&part));
	match (near.next(), near.next()) {
		(Some(choice), None) => Ok(Some(choice.id.clone())),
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

	/// The seats as `(name, command after "tern acp ")`.
	fn seated(with: &[&str], reviewer: Option<&str>) -> Result<Vec<(String, String)>, String> {
		let with: Vec<String> = with.iter().map(|&w| w.to_owned()).collect();
		let seats = crew(&agents(), &with, reviewer)?;
		assert_eq!(seats.last().map(|s| s.role), Some(Role::Reviewer));
		Ok(seats
			.into_iter()
			.map(|s| (s.name, s.command.trim_start_matches("tern acp ").to_owned()))
			.collect())
	}

	fn pairs(list: &[(&str, &str)]) -> Result<Vec<(String, String)>, String> {
		Ok(list
			.iter()
			.map(|&(name, command)| (name.to_owned(), command.to_owned()))
			.collect())
	}

	#[test]
	fn an_agent_picks_its_crew_by_name_or_leaves_it_to_tern() {
		assert_eq!(seated(&[], None), pairs(&[("Builder", "codex"), ("Reviewer", "claude")]));
		assert_eq!(
			seated(&["claude code", "CODEX"], Some("codex")),
			pairs(&[("Builder1", "claude"), ("Builder2", "codex"), ("Reviewer", "codex")])
		);
		let error = seated(&["gemini"], None).expect_err("not installed");
		assert!(error.contains("claude, codex, local"), "names what it can pick: {error}");
	}

	#[test]
	fn a_member_gets_the_name_model_and_effort_the_lead_gave_it() {
		assert_eq!(
			seated(
				&["Web=claude:sonnet:medium", "Images=codex", "claude::low"],
				Some("claude:opus:high")
			),
			pairs(&[
				("Web", "claude --model=sonnet --effort=medium"),
				("Images", "codex"),
				("Builder", "claude --effort=low"),
				("Reviewer", "claude --model='opus[1m]' --effort=high"),
			])
		);
		// An agent that never said what it has takes the lead's word, and an id
		// may hold a colon.
		assert_eq!(
			seated(&["codex:gpt-5.6:xhigh", "local:qwen:8b"], None),
			pairs(&[
				("Builder1", "codex --model=gpt-5.6 --effort=xhigh"),
				("Builder2", "local --model=qwen:8b"),
				("Reviewer", "claude"),
			])
		);
	}

	#[test]
	fn a_wrong_choice_names_the_right_ones() {
		for (member, says) in [
			("claude:gpt-5.6", "claude has no model gpt-5.6; it has: opus[1m], sonnet, haiku"),
			("claude:sonnet:huge", "claude has no effort huge; it has: low, medium, high"),
			("local:qwen", "local has no model qwen; it has: qwen:8b, qwen:32b"),
			("Lead=codex", "can't be called \"Lead\""),
			("two words=codex", "can't be called \"two words\""),
		] {
			let error = seated(&[member], None).expect_err(member);
			assert!(error.contains(says), "{member}: {error}");
		}
		let error = seated(&["Web=codex", "web=claude"], None).expect_err("one name twice");
		assert!(error.contains("called web"), "{error}");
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
