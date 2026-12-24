//! The models and thinking levels each agent offers, as its chats last heard
//! them: `<state_dir>/choices/<agent>.json`. An agent tells them only to an
//! open session, so this is how a team's lead knows what a teammate can run
//! before its chat is open. One that had no chat yet is asked in a session of
//! its own that gets no message ([`Choices::ask`]).

use std::{
	ffi::OsStr,
	fs, io,
	path::{Path, PathBuf},
	time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use stencil_acp::{
	Dirs, ProtocolVersion, acp,
	catalog::Agent,
	client::{Client, Event},
	ext::legacy,
	host::HostTools,
	launch,
	rpc::RpcError,
};
use stencil_thread::Wake;

use crate::{
	config::{choices, select_of},
	sessions::file_name,
};

/// How long an agent may take to say what it offers ([`Choices::ask`]).
const PATIENCE: Duration = Duration::from_secs(20);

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

	/// Has `agent` say what it offers, in a session in the empty folder `cwd`
	/// that is closed again without a message, and notes it under `state_dir`
	/// like a chat does. `None` when it does not say: it can't start, wants a
	/// sign-in, or takes longer than 20 seconds.
	pub fn ask(
		agent: &Agent,
		dirs: &Dirs,
		path: &OsStr,
		cwd: &Path,
		state_dir: &Path,
	) -> Option<Self> {
		let spec = launch::spec(agent, dirs, path)
			.inspect_err(|err| tracing::debug!(%err, agent = %agent.id, "can't ask for its choices"))
			.ok()?;
		let (wake, woken) = flume::bounded(1);
		let mut client = Client::spawn(spec.command(cwd), cwd.to_owned(), Wake::Channel(wake))
			.inspect_err(|err| tracing::debug!(%err, agent = %agent.id, "can't ask for its choices"))
			.ok()?;
		client.set_host_tools(HostTools::Refused);
		let said = Self::asked(&mut client, cwd, &woken);
		client.shutdown();
		let said = said.filter(|said| !said.models.is_empty() || !said.efforts.is_empty())?;
		if let Err(err) = said.note(state_dir, &agent.id) {
			tracing::warn!(%err, agent = %agent.id, "an agent's choices couldn't be noted");
		}
		Some(said)
	}

	fn asked(client: &mut Client, cwd: &Path, woken: &flume::Receiver<()>) -> Option<Self> {
		let until = Instant::now() + PATIENCE;
		let answer = |client: &mut Client, id: u64| -> Option<Value> {
			loop {
				for event in client.poll() {
					match event {
						Event::Answer { id: of, result } if of == id => {
							return result
								.inspect_err(|err| tracing::debug!(%err, "an agent named no choices"))
								.ok();
						},
						// Nobody is there to answer it.
						Event::Permission { id, .. }
						| Event::Elicitation { id, .. }
						| Event::Request { id, .. } => {
							let error = RpcError::new(RpcError::METHOD_NOT_FOUND, "not supported");
							client.respond(id, Err(error));
						},
						Event::Closed { .. } => return None,
						_ => {},
					}
				}
				woken
					.recv_timeout(until.checked_duration_since(Instant::now())?)
					.ok()?;
			}
		};
		let names = &acp::AGENT_METHOD_NAMES;
		let can = acp::ClientSessionCapabilities::new()
			.config_options(acp::SessionConfigOptionsCapabilities::new());
		let begin = acp::InitializeRequest::new(ProtocolVersion::V1)
			.client_capabilities(acp::ClientCapabilities::new().session(can))
			.client_info(acp::Implementation::new("tern", env!("CARGO_PKG_VERSION")));
		let begin = client.request(names.initialize, &begin);
		let init = answer(client, begin)?;
		let new = client.request(names.session_new, &acp::NewSessionRequest::new(cwd.to_owned()));
		let new = answer(client, new)?;
		let config = new.get("configOptions").cloned().unwrap_or_default();
		let config: Vec<acp::SessionConfigOption> =
			serde_json::from_value(config).unwrap_or_default();
		let closes = init.pointer("/agentCapabilities/sessionCapabilities/close");
		if closes.is_some_and(|close| !close.is_null())
			&& let Some(session) = new.get("sessionId")
		{
			let close = client.request(names.session_close, &json!({ "sessionId": session }));
			answer(client, close);
		}
		Some(Self::of(&config, legacy::Models::from_response(&new).as_ref()))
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

	/// Set, this binary run again answers as an agent with one model.
	const TELLS: &str = "TERN_TEST_AGENT_TELLS";

	/// The agent [`an_agent_no_chat_had_yet_is_asked`] starts. Returns at once
	/// otherwise.
	#[test]
	fn telling_agent_main() {
		if std::env::var_os(TELLS).is_none() {
			return;
		}
		for line in io::stdin().lines() {
			let asked: Value = serde_json::from_str(&line.unwrap()).unwrap();
			let result = match asked["method"].as_str() {
				Some("initialize") => json!({"protocolVersion": 1}),
				Some("session/new") => json!({"sessionId": "s1", "configOptions": [
					{"id": "model", "name": "Model", "category": "model", "type": "select",
					 "currentValue": "gemini-helium",
					 "options": [{"value": "gemini-helium", "name": "Gemini Helium"}]},
				]}),
				_ => continue,
			};
			let answer = json!({"jsonrpc": "2.0", "id": asked["id"], "result": result});
			say(&answer);
		}
	}

	/// Writes `answer` as a line of its own.
	fn say(answer: &Value) {
		use io::Write as _;
		let mut out = io::stdout().lock();
		writeln!(out, "\n{answer}").unwrap();
		out.flush().unwrap();
	}

	#[test]
	fn an_agent_no_chat_had_yet_is_asked() {
		let dir = tempfile::tempdir().unwrap();
		let exe = std::env::current_exe().unwrap();
		let agent = |tells: &str| Agent {
			id:        "agy".to_owned(),
			name:      "Antigravity".to_owned(),
			cli:       None,
			cli_path:  None,
			launch:    stencil_acp::catalog::Launch::Command {
				program: exe.to_str().unwrap().to_owned(),
				args:    ["--exact", "choices::tests::telling_agent_main", "--nocapture"]
					.map(str::to_owned)
					.to_vec(),
				env:     vec![(tells.to_owned(), "1".to_owned())],
			},
			source:    stencil_acp::catalog::Source::BuiltIn,
			version:   None,
			icon:      stencil_acp::catalog::AgentIcon::None,
			installed: None,
			available: true,
			typed:     false,
		};
		let dirs = Dirs { agents: dir.path().join("agents"), cache: dir.path().join("cache") };
		let ask =
			|tells: &str| Choices::ask(&agent(tells), &dirs, OsStr::new(""), dir.path(), dir.path());
		assert_eq!(ask("NOT_AN_AGENT"), None, "it ended without a word");
		assert_eq!(Choices::read(dir.path(), "agy"), Choices::default());
		let said = ask(TELLS).expect("its models");
		assert_eq!(said.models, [choice("gemini-helium", "Gemini Helium")]);
		assert_eq!(Choices::read(dir.path(), "agy"), said, "noted for the next one");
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
