//! The models and thinking levels each agent offers, as its chats last heard
//! them: `<state_dir>/choices/<agent>.json`. An agent tells them only to an
//! open session, so this is how a team's lead knows what a teammate can run
//! before its chat is open.

use std::{
	fs, io,
	path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use stencil_acp::{acp, ext::legacy};

use crate::{
	config::{choices, select_of},
	sessions::file_name,
};

/// One thing to pick.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
	/// What `tern acp --model` and `--effort` take.
	pub id:   String,
	/// What the agent calls it.
	pub name: String,
}

/// What an agent offers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choices {
	/// Its models, in its order.
	pub models:  Vec<Choice>,
	/// The thinking levels of the model that was in use, in its order.
	pub efforts: Vec<Choice>,
}

impl Choices {
	/// What a session's options, and the older list of models, offer.
	pub(crate) fn of(config: &[acp::SessionConfigOption], legacy: Option<&legacy::Models>) -> Self {
		use acp::SessionConfigOptionCategory::{Model, ThoughtLevel};
		let of = |category| -> Vec<Choice> {
			let Some((_, select)) = select_of(config, category) else {
				return Vec::new();
			};
			choices(select)
				.into_iter()
				.map(|o| Choice { id: o.value.0.to_string(), name: o.name.clone() })
				.collect()
		};
		let mut models = of(&Model);
		if models.is_empty() {
			let older = legacy
				.map(|models| models.available.as_slice())
				.unwrap_or_default();
			models.extend(
				older
					.iter()
					.map(|m| Choice { id: m.id.clone(), name: m.name.clone() }),
			);
		}
		Self { models, efforts: of(&ThoughtLevel) }
	}

	/// What agent `agent` offered last, by the files under `state_dir`; empty
	/// when none of its chats said yet.
	pub fn read(state_dir: &Path, agent: &str) -> Self {
		let path = file(state_dir, agent);
		match fs::read(&path) {
			Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|err| {
				tracing::warn!(%err, path = %path.display(), "an agent's choices didn't parse");
				Self::default()
			}),
			Err(err) => {
				if err.kind() != io::ErrorKind::NotFound {
					tracing::warn!(%err, path = %path.display(), "reading an agent's choices failed");
				}
				Self::default()
			},
		}
	}

	/// Notes what agent `agent` offers, unless that is what is noted or it
	/// offers nothing.
	pub(crate) fn note(&self, state_dir: &Path, agent: &str) -> io::Result<()> {
		if self.models.is_empty() && self.efforts.is_empty() || *self == Self::read(state_dir, agent)
		{
			return Ok(());
		}
		let path = file(state_dir, agent);
		if let Some(dir) = path.parent() {
			fs::create_dir_all(dir)?;
		}
		// Renamed over the old one, so a reader never meets half a file.
		let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
		fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
		fs::rename(&tmp, &path).inspect_err(|_| {
			let _ = fs::remove_file(&tmp);
		})
	}
}

fn file(state_dir: &Path, agent: &str) -> PathBuf {
	state_dir
		.join("choices")
		.join(format!("{}.json", file_name(agent)))
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn choice(id: &str, name: &str) -> Choice {
		Choice { id: id.into(), name: name.into() }
	}

	#[test]
	fn a_chat_notes_what_its_agent_offers_for_the_next_one_to_read() {
		let config: Vec<acp::SessionConfigOption> = serde_json::from_value(json!([
			{"id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": "opus",
			 "options": [{"value": "opus", "name": "Opus 5.6"}, {"value": "sonnet", "name": "Sonnet 5.6"}]},
			{"id": "effort", "name": "Thinking", "category": "thought_level", "type": "select",
			 "currentValue": "high", "options": [{"value": "low", "name": "Low"}, {"value": "high", "name": "High"}]},
		]))
		.unwrap();
		let dir = tempfile::tempdir().unwrap();
		assert_eq!(Choices::read(dir.path(), "claude"), Choices::default());
		let offered = Choices::of(&config, None);
		assert_eq!(offered, Choices {
			models:  vec![choice("opus", "Opus 5.6"), choice("sonnet", "Sonnet 5.6")],
			efforts: vec![choice("low", "Low"), choice("high", "High")],
		});
		offered.note(dir.path(), "claude").unwrap();
		assert_eq!(Choices::read(dir.path(), "claude"), offered);
		// A session that says nothing leaves what is known.
		Choices::default().note(dir.path(), "claude").unwrap();
		assert_eq!(Choices::read(dir.path(), "claude"), offered);
		assert_eq!(Choices::read(dir.path(), "codex"), Choices::default());
	}

	#[test]
	fn the_older_list_of_models_counts_where_there_is_no_option() {
		let older = legacy::Models::from_response(&json!({"models": {"currentModelId": "neon-high",
			"availableModels": [{"modelId": "neon-high", "name": "Gemini Neon (High)"}]}}))
		.unwrap();
		assert_eq!(Choices::of(&[], Some(&older)).models, [choice(
			"neon-high",
			"Gemini Neon (High)"
		)]);
	}
}
