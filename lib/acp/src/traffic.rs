//! The JSON-RPC traffic with an agent, both ways, for a traffic viewer and
//! log exports. File appends run on a dedicated background writer, never the
//! I/O runtime.
//!
//! The connection keeps the last [`CAPACITY`] messages, each
//! [`redact`]ed (and with the user's answers in secret form fields hidden)
//! and cut at [`MAX_JSON`] bytes, and with [`LOG_ENV`] set
//! appends every one (redacted, whole) to that file as a JSON line `{at, dir,
//! json}`.
//!
//! Messages are numbered from 1 as they are recorded, so a viewer asks only
//! for those after the last it has
//! ([`Client::traffic_since`](crate::Client::traffic_since)); while it holds
//! a [`Watch`], every recorded message wakes the caller, also those (the
//! host's file and terminal traffic, what we send) that make no
//! [`Event`](crate::Event).

use std::{
	borrow::Cow,
	collections::VecDeque,
	fmt::Write as _,
	fs::{File, OpenOptions},
	io::Write as _,
	path::PathBuf,
	sync::{
		Arc,
		atomic::{AtomicUsize, Ordering},
	},
};

use jiff::Timestamp;
use parking_lot::Mutex;
use serde_json::Value;
use stencil_thread::{Builder, Qos, Wake};

use crate::acp;

/// How many messages the connection keeps.
pub const CAPACITY: usize = 2000;

/// How much of a message's JSON a [`Message`] keeps, in bytes; longer ones
/// end in a `… [truncated: N bytes]` marker.
pub const MAX_JSON: usize = 64 * 1024;

/// What a secret is replaced with.
pub const REDACTED: &str = "<redacted>";

/// The environment variable naming a file every message is appended to;
/// read once when the agent starts.
pub const LOG_ENV: &str = "TERN_ACP_LOG";

/// The agent asks the user to fill in a form.
const ELICITATION: &str = acp::CLIENT_METHOD_NAMES.elicitation_create;

/// Keys whose values are secrets anywhere in a message, compared ignoring
/// ASCII case, `-` and `_` (`apiKey`, `api_key`, `api-key`, `X-Api-Key`).
const SECRET_KEYS: &[&str] = &[
	"apikey",
	"xapikey",
	"token",
	"accesstoken",
	"refreshtoken",
	"idtoken",
	"authtoken",
	"sessiontoken",
	"bearertoken",
	"password",
	"secret",
	"clientsecret",
	"authorization",
	"proxyauthorization",
	"cookie",
];

/// Which way a message went.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
	/// From us to the agent.
	Out,
	/// From the agent to us.
	In,
}

impl Direction {
	/// `"out"` or `"in"`, as log lines name it.
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Out => "out",
			Self::In => "in",
		}
	}
}

/// One recorded JSON-RPC message (or a line from the agent that is not
/// JSON).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
	/// When it was read or written.
	pub at:        Timestamp,
	/// Which way it went.
	pub direction: Direction,
	/// The method of a request or notification; `None` for responses and
	/// lines that are not JSON.
	pub method:    Option<String>,
	/// The id of a request or response; `None` for notifications.
	pub id:        Option<Value>,
	/// Whether it is an error response.
	pub error:     bool,
	/// Its size on the wire, in bytes (without the newline).
	pub bytes:     usize,
	/// Its JSON with secrets [`redact`]ed, cut at [`MAX_JSON`] bytes; the
	/// line itself when it is not JSON.
	pub json:      String,
}

/// Replaces the secrets in a message with [`REDACTED`].
///
/// These are the values of keys named like API keys, tokens, passwords, secrets
/// and authorization headers anywhere (`authenticate._meta["api-key"]`, a
/// string or an object, among them), and every value of an `env` or `headers`
/// list (`[{name, value}]`, as `mcpServers` entries and `terminal/create` carry
/// them) or map.
pub fn redact(value: &mut Value) {
	match value {
		Value::Object(fields) => {
			for (key, value) in fields {
				if value.is_null() {
					continue;
				}
				if secret(key) {
					*value = Value::String(REDACTED.to_owned());
					continue;
				}
				if holds_values(key) {
					hide_values(value);
				}
				redact(value);
			}
		},
		Value::Array(items) => items.iter_mut().for_each(redact),
		_ => {},
	}
}

/// Whether [`redact`] would change `value`; walks it without allocating.
fn secrets(value: &Value) -> bool {
	match value {
		Value::Object(fields) => fields.iter().any(|(key, value)| {
			!value.is_null()
				&& (secret(key) || (holds_values(key) && has_values(value)) || secrets(value))
		}),
		Value::Array(items) => items.iter().any(secrets),
		_ => false,
	}
}

/// Whether `key` names a secret ([`SECRET_KEYS`]).
fn secret(key: &str) -> bool {
	SECRET_KEYS.iter().any(|name| same_name(key, name))
}

/// Whether `key` equals the lowercase `name` ignoring ASCII case, `-` and
/// `_`.
fn same_name(key: &str, name: &str) -> bool {
	let mut letters = key
		.bytes()
		.filter(|byte| !matches!(byte, b'-' | b'_'))
		.map(|byte| byte.to_ascii_lowercase());
	name.bytes().all(|byte| letters.next() == Some(byte)) && letters.next().is_none()
}

/// Whether `key` holds name/value pairs whose values are all hidden: `env`
/// and `headers`.
const fn holds_values(key: &str) -> bool {
	key.eq_ignore_ascii_case("env") || key.eq_ignore_ascii_case("headers")
}

/// Whether the pairs `value` holds have a value to hide.
fn has_values(value: &Value) -> bool {
	match value {
		Value::Object(map) => map.values().any(|value| !value.is_null()),
		Value::Array(items) => items
			.iter()
			.any(|item| item.get("value").is_some_and(|value| !value.is_null())),
		_ => false,
	}
}

/// Hides every value of a `[{name, value}]` list or a `{name: value}` map.
fn hide_values(value: &mut Value) {
	match value {
		Value::Object(map) => {
			for value in map.values_mut().filter(|value| !value.is_null()) {
				*value = Value::String(REDACTED.to_owned());
			}
		},
		Value::Array(items) => {
			for value in items
				.iter_mut()
				.filter_map(|item| item.get_mut("value"))
				.filter(|value| !value.is_null())
			{
				*value = Value::String(REDACTED.to_owned());
			}
		},
		_ => {},
	}
}

/// `text` cut at [`MAX_JSON`] bytes (on a character boundary) with a marker
/// saying how long it was.
fn clip(text: &str) -> String {
	if text.len() <= MAX_JSON {
		return text.to_owned();
	}
	let end = text.floor_char_boundary(MAX_JSON);
	let mut clipped = String::with_capacity(end + 40);
	clipped.push_str(&text[..end]);
	let _ = write!(clipped, " … [truncated: {} bytes]", text.len());
	clipped
}

/// Wakes the connection's caller on every recorded message until it drops;
/// from [`Client::watch_traffic`](crate::Client::watch_traffic). Several may
/// live at once.
#[derive(Debug)]
#[must_use = "the caller is woken only while the watch lives"]
pub struct Watch {
	/// The recorder's count of live watches, which this holds one of.
	watchers: Arc<AtomicUsize>,
}

impl Drop for Watch {
	fn drop(&mut self) {
		self.watchers.fetch_sub(1, Ordering::Relaxed);
	}
}

/// The connection's recorder: the last [`CAPACITY`] messages, and the
/// [`LOG_ENV`] file.
pub(crate) struct Recorder {
	/// Guarded together so the log keeps the ring's order.
	state:    Mutex<State>,
	/// How many [`Watch`]es live; recording wakes the caller while any do.
	watchers: Arc<AtomicUsize>,
	/// Pokes the caller.
	wake:     Wake,
}

/// What [`Recorder`] guards.
struct State {
	/// The kept messages, oldest first; the last is number `newest`.
	ring:   VecDeque<Message>,
	/// The number of the last message recorded; 0 before the first.
	newest: u64,
	/// Ordered records for the writer that owns the log file.
	log:    Option<flume::Sender<LogRecord>>,
	/// The agent's forms with secret fields not answered yet: the request's
	/// id and those fields' names.
	forms:  Vec<(Value, Vec<String>)>,
}

/// The names of the fields `form` (an `elicitation/create` request) marks
/// secret: `_meta.codex.isSecret`.
fn secret_fields(form: &Value) -> Vec<String> {
	form
		.pointer("/params/requestedSchema/properties")
		.and_then(Value::as_object)
		.into_iter()
		.flatten()
		.filter(|(_, schema)| {
			schema
				.pointer("/_meta/codex/isSecret")
				.and_then(Value::as_bool)
				== Some(true)
		})
		.map(|(name, _)| name.clone())
		.collect()
}

/// Work delivered in the same order as the recorder's ring.
#[derive(Debug)]
enum LogRecord {
	/// A redacted message to append.
	Message { at: Timestamp, direction: Direction, json: String },
	/// A test's fence after all previously queued writes.
	#[cfg(test)]
	Barrier(flume::Sender<()>),
}

/// The [`LOG_ENV`] file.
struct Log {
	/// Where it is, for the warning when a write fails.
	path: PathBuf,
	/// Opened for appending.
	file: File,
}

impl Recorder {
	/// A recorder appending to the file [`LOG_ENV`] names, when it is set;
	/// `wake` is called on every message while a [`Watch`] lives.
	pub(crate) fn from_env(wake: Wake) -> Self {
		Self::new(
			std::env::var_os(LOG_ENV)
				.filter(|path| !path.is_empty())
				.map(PathBuf::from),
			wake,
		)
	}

	/// A recorder appending to `log` too, when given (one it cannot open is
	/// warned about and left out); `wake` is called on every message while a
	/// [`Watch`] lives.
	pub(crate) fn new(log: Option<PathBuf>, wake: Wake) -> Self {
		let log = log.and_then(Log::start);
		Self {
			state: Mutex::new(State { ring: VecDeque::new(), newest: 0, log, forms: Vec::new() }),
			watchers: Arc::new(AtomicUsize::new(0)),
			wake,
		}
	}

	/// The secret fields message `value` answers: those of the agent's form it
	/// is the response to. A form that comes in is remembered until then.
	fn answered_secrets(&self, direction: Direction, value: &Value) -> Vec<String> {
		let Some(id) = value.get("id") else {
			return Vec::new();
		};
		match (direction, value.get("method").and_then(Value::as_str)) {
			(Direction::In, Some(method)) if method == ELICITATION => {
				let names = secret_fields(value);
				if !names.is_empty() {
					self.state.lock().forms.push((id.clone(), names));
				}
				Vec::new()
			},
			(Direction::Out, None) => {
				let forms = &mut self.state.lock().forms;
				forms
					.iter()
					.position(|(form, _)| form == id)
					.map_or_default(|at| forms.swap_remove(at).1)
			},
			_ => Vec::new(),
		}
	}

	/// Records `line`, read or written as `direction`, and wakes the caller
	/// while a [`Watch`] lives; `value` is the line parsed, `None` when it is
	/// not JSON.
	pub(crate) fn record(&self, direction: Direction, line: &[u8], value: Option<&Value>) {
		let at = Timestamp::now();
		let text = String::from_utf8_lossy(line);
		let (method, id, error) = value.map_or_default(|value| {
			let method = value
				.get("method")
				.and_then(Value::as_str)
				.map(str::to_owned);
			let id = value.get("id").filter(|id| !id.is_null()).cloned();
			let error = value.get("error").is_some_and(|error| !error.is_null());
			(method, id, error)
		});
		let answers = value.map_or_default(|value| self.answered_secrets(direction, value));
		let redacted = match value {
			Some(value) if !answers.is_empty() || secrets(value) => {
				let mut copy = value.clone();
				if let Some(content) = copy.pointer_mut("/result/content") {
					for name in &answers {
						if let Some(answer) = content.get_mut(name) {
							*answer = Value::String(REDACTED.to_owned());
						}
					}
				}
				redact(&mut copy);
				Cow::Owned(copy.to_string())
			},
			_ => text,
		};
		let message =
			Message { at, direction, method, id, error, bytes: line.len(), json: clip(&redacted) };
		let mut guard = self.state.lock();
		let state = &mut *guard;
		if let Some(log) = &state.log {
			// Enqueue under the ring's lock, so the file keeps the same order.
			// The writer never takes this lock or shares its file with the tasks.
			let json = if value.is_some() {
				redacted.into_owned()
			} else {
				Value::String(redacted.into_owned()).to_string()
			};
			if log
				.send(LogRecord::Message { at, direction, json })
				.is_err()
			{
				state.log = None;
			}
		}
		if state.ring.len() == CAPACITY {
			state.ring.pop_front();
		}
		state.ring.push_back(message);
		state.newest += 1;
		drop(guard);
		if self.watchers.load(Ordering::Relaxed) > 0 {
			self.wake.wake();
		}
	}

	/// The kept messages numbered after `after`, oldest first (all of them
	/// for 0, or when the ones right after it were already dropped), and
	/// the number of the last message recorded.
	pub(crate) fn since(&self, after: u64) -> (Vec<Message>, u64) {
		let state = self.state.lock();
		let kept = state.ring.len();
		let fresh = usize::try_from(state.newest.saturating_sub(after)).map_or(kept, |n| n.min(kept));
		(state.ring.range(kept - fresh..).cloned().collect(), state.newest)
	}

	/// A [`Watch`]: wakes the caller on every message until it drops.
	pub(crate) fn watch(&self) -> Watch {
		self.watchers.fetch_add(1, Ordering::Relaxed);
		Watch { watchers: Arc::clone(&self.watchers) }
	}
}

impl Log {
	/// Starts the sole file owner; dropping the queue drains its pending
	/// records.
	fn start(path: PathBuf) -> Option<flume::Sender<LogRecord>> {
		let (tx, rx) = flume::unbounded();
		let warned_path = path.clone();
		match Builder::new("acp-traffic", Qos::Background).spawn(move || {
			let file = match OpenOptions::new().create(true).append(true).open(&path) {
				Ok(file) => file,
				Err(error) => {
					tracing::warn!(%error, path = %path.display(), "couldn't open the ACP traffic log");
					return;
				},
			};
			let mut log = Self { path, file };
			for record in rx {
				match record {
					LogRecord::Message { at, direction, json } => {
						if let Err(error) = log.append(at, direction, &json) {
							tracing::warn!(%error, path = %log.path.display(), "couldn't write the ACP traffic log; stopped logging");
							return;
						}
					},
					#[cfg(test)]
					LogRecord::Barrier(done) => {
						let _ = done.send(());
					},
				}
			}
		}) {
			Ok(_) => Some(tx),
			Err(error) => {
				tracing::warn!(%error, path = %warned_path.display(), "couldn't start the ACP traffic log writer");
				None
			},
		}
	}

	/// Appends `{at, dir, json}` for a message, `json` being JSON text.
	fn append(&mut self, at: Timestamp, direction: Direction, json: &str) -> std::io::Result<()> {
		let mut line = String::with_capacity(json.len() + 64);
		let _ = write!(line, r#"{{"at":"{at}","dir":"{}","json":"#, direction.as_str());
		line.push_str(json);
		line.push_str("}\n");
		self.file.write_all(line.as_bytes())
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	/// `value` redacted, checking that [`secrets`] agrees on whether anything
	/// changed.
	fn redacted(mut value: Value) -> Value {
		let had = secrets(&value);
		let original = value.clone();
		redact(&mut value);
		assert_eq!(had, value != original, "secrets() disagrees with redact() on {original}");
		value
	}

	#[test]
	fn redacts_api_keys_in_authenticate() {
		let gemini = redacted(json!({ "jsonrpc": "2.0", "id": 3, "method": "authenticate",
			"params": { "methodId": "gemini-api-key", "_meta": { "api-key": "AIza-test" } } }));
		assert_eq!(gemini["params"]["_meta"]["api-key"], REDACTED);
		assert_eq!(gemini["params"]["methodId"], "gemini-api-key");

		let codex = redacted(json!({ "jsonrpc": "2.0", "id": 4, "method": "authenticate",
			"params": { "methodId": "api-key", "_meta": { "api-key": { "apiKey": "sk-test" } } } }));
		assert_eq!(codex["params"]["_meta"]["api-key"], REDACTED);
	}

	#[test]
	fn redacts_secret_keys_anywhere() {
		let value = redacted(json!({ "params": { "a": [{ "b": { "apiKey": "k1", "api_key": "k2",
			"Token": "t", "password": 1234, "client_secret": "s", "Authorization": "Bearer x",
			"name": "kept", "inputTokens": 12, "token": null } }] } }));
		let inner = &value["params"]["a"][0]["b"];
		for key in ["apiKey", "api_key", "Token", "password", "client_secret", "Authorization"] {
			assert_eq!(inner[key], REDACTED, "{key}");
		}
		assert_eq!(inner["name"], "kept");
		assert_eq!(inner["inputTokens"], 12);
		assert_eq!(inner["token"], Value::Null);
	}

	#[test]
	fn redacts_mcp_server_env_and_headers() {
		let value = redacted(json!({ "method": "session/new", "params": { "cwd": "/w",
			"mcpServers": [
				{ "name": "gh", "command": "gh-mcp", "args": ["--stdio"],
					"env": [{ "name": "GITHUB_PAT", "value": "ghp_x" }] },
				{ "type": "http", "name": "web", "url": "https://mcp.example.com",
					"headers": [{ "name": "X-Custom", "value": "abc" }] },
				{ "name": "map", "command": "m", "env": { "KEY": "v" }, "headers": { "X-Key": "w" } }
			] } }));
		let servers = &value["params"]["mcpServers"];
		assert_eq!(servers[0]["env"][0], json!({ "name": "GITHUB_PAT", "value": REDACTED }));
		assert_eq!(servers[0]["args"], json!(["--stdio"]));
		assert_eq!(servers[1]["headers"][0], json!({ "name": "X-Custom", "value": REDACTED }));
		assert_eq!(servers[1]["url"], "https://mcp.example.com");
		assert_eq!(servers[2]["env"], json!({ "KEY": REDACTED }));
		assert_eq!(servers[2]["headers"], json!({ "X-Key": REDACTED }));
	}

	#[test]
	fn leaves_messages_without_secrets_alone() {
		let chunk = json!({ "jsonrpc": "2.0", "method": "session/update", "params": {
			"sessionId": "s", "update": { "sessionUpdate": "agent_message_chunk",
				"content": { "type": "text", "text": "token password secret" } } } });
		assert!(!secrets(&chunk));
		assert_eq!(redacted(chunk.clone()), chunk);
	}

	/// `value` as a recorded line.
	fn record(recorder: &Recorder, direction: Direction, value: &Value) {
		recorder.record(direction, value.to_string().as_bytes(), Some(value));
	}

	/// A recorder without a log whose wake does nothing.
	fn recorder() -> Recorder {
		Recorder::new(None, Wake::Noop)
	}

	/// Every kept message.
	fn kept(recorder: &Recorder) -> Vec<Message> {
		recorder.since(0).0
	}

	/// The ids of `messages`.
	fn ids(messages: &[Message]) -> Vec<Option<Value>> {
		messages.iter().map(|message| message.id.clone()).collect()
	}

	/// A response to request `id`.
	fn response(id: usize) -> Value {
		json!({ "jsonrpc": "2.0", "id": id, "result": {} })
	}

	#[test]
	fn since_a_cursor_returns_only_newer_messages() {
		let recorder = recorder();
		assert_eq!(recorder.since(0), (Vec::new(), 0));
		for id in 0..3 {
			record(&recorder, Direction::In, &response(id));
		}
		let (all, newest) = recorder.since(0);
		assert_eq!((ids(&all), newest), (vec![Some(json!(0)), Some(json!(1)), Some(json!(2))], 3));
		record(&recorder, Direction::Out, &response(3));
		let (fresh, newest) = recorder.since(3);
		assert_eq!((ids(&fresh), newest), (vec![Some(json!(3))], 4));
		assert_eq!(recorder.since(4), (Vec::new(), 4));
	}

	#[test]
	fn a_cursor_older_than_the_ring_gets_what_is_kept() {
		let recorder = recorder();
		for id in 0..CAPACITY + 10 {
			record(&recorder, Direction::In, &response(id));
		}
		// Messages 1..=10 were dropped: a cursor at 3 gets all that is kept.
		let (fresh, newest) = recorder.since(3);
		assert_eq!(newest, u64::try_from(CAPACITY + 10).unwrap());
		assert_eq!(fresh.len(), CAPACITY);
		assert_eq!(fresh[0].id, Some(json!(10)));
		// One within the ring gets just what came after it.
		let (fresh, _) = recorder.since(newest - 2);
		assert_eq!(ids(&fresh), [Some(json!(CAPACITY + 8)), Some(json!(CAPACITY + 9))]);
	}

	#[test]
	fn a_watch_wakes_on_every_message_until_it_drops() {
		let woken = Arc::new(AtomicUsize::new(0));
		let counter = Arc::clone(&woken);
		let recorder = Recorder::new(
			None,
			Wake::new(move || {
				counter.fetch_add(1, Ordering::Relaxed);
			}),
		);
		record(&recorder, Direction::Out, &response(0));
		assert_eq!(woken.load(Ordering::Relaxed), 0, "nobody watches yet");
		let watch = recorder.watch();
		record(&recorder, Direction::Out, &response(1));
		assert_eq!(woken.load(Ordering::Relaxed), 1, "an outgoing message wakes the watcher");
		drop(watch);
		record(&recorder, Direction::Out, &response(2));
		recorder.record(Direction::In, b"not json", None);
		assert_eq!(woken.load(Ordering::Relaxed), 1, "a dropped watch wakes no more");
	}

	#[test]
	fn records_what_each_message_is() {
		let recorder = recorder();
		record(
			&recorder,
			Direction::Out,
			&json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {} }),
		);
		record(
			&recorder,
			Direction::In,
			&json!({ "jsonrpc": "2.0", "id": 0, "error": { "code": -32603, "message": "no" } }),
		);
		record(&recorder, Direction::In, &json!({ "jsonrpc": "2.0", "method": "session/update" }));
		recorder.record(Direction::In, b"Debugger listening", None);
		let kept = kept(&recorder);
		assert_eq!(kept.len(), 4);
		assert_eq!(
			(kept[0].direction, kept[0].method.as_deref(), kept[0].id.clone(), kept[0].error),
			(Direction::Out, Some("initialize"), Some(json!(0)), false)
		);
		assert_eq!((kept[1].method.as_deref(), kept[1].error), (None, true));
		assert_eq!((kept[2].id.clone(), kept[2].error), (None, false));
		assert_eq!(kept[3].json, "Debugger listening");
		assert_eq!(kept[3].bytes, 18);
	}

	#[test]
	fn stores_secrets_redacted() {
		let recorder = recorder();
		let auth = json!({ "jsonrpc": "2.0", "id": 1, "method": "authenticate",
			"params": { "methodId": "gemini-api-key", "_meta": { "api-key": "AIza-test" } } });
		let line = auth.to_string();
		recorder.record(Direction::Out, line.as_bytes(), Some(&auth));
		let kept = kept(&recorder);
		assert!(!kept[0].json.contains("AIza-test"));
		assert!(kept[0].json.contains(REDACTED));
		assert_eq!(kept[0].bytes, line.len());
	}

	#[test]
	fn hides_what_the_user_typed_in_secret_form_fields() {
		let recorder = recorder();
		let ask = |id: usize, secret: bool| {
			let meta = json!({ "codex": { "isSecret": secret } });
			let form = json!({ "jsonrpc": "2.0", "id": id, "method": "elicitation/create",
				"params": { "requestedSchema": { "properties": {
					"question_0": { "type": "string", "_meta": meta },
					"question_1": { "type": "string" } } } } });
			record(&recorder, Direction::In, &form);
		};
		let answer = |id: usize| {
			let reply = json!({ "jsonrpc": "2.0", "id": id, "result": { "action": "accept",
				"content": { "question_0": "sk-fake", "question_1": "plain" } } });
			record(&recorder, Direction::Out, &reply);
			let shown = kept(&recorder).pop().unwrap().json;
			serde_json::from_str::<Value>(&shown).unwrap()["result"]["content"].clone()
		};
		ask(1, true);
		ask(2, false);
		let plain = json!({ "question_0": "sk-fake", "question_1": "plain" });
		assert_eq!(answer(2), plain);
		assert_eq!(answer(1), json!({ "question_0": REDACTED, "question_1": "plain" }));
		// An id the agent uses again names another form.
		ask(1, false);
		assert_eq!(answer(1), plain);
	}

	#[test]
	fn truncates_long_messages_with_a_marker() {
		let recorder = recorder();
		let big = json!({ "jsonrpc": "2.0", "id": 2, "result": { "content": "é".repeat(MAX_JSON) } });
		let line = big.to_string();
		recorder.record(Direction::In, line.as_bytes(), Some(&big));
		let kept = &kept(&recorder)[0];
		assert_eq!(kept.bytes, line.len());
		let marker = format!(" … [truncated: {} bytes]", line.len());
		assert!(kept.json.ends_with(&marker));
		let body = kept.json.len() - marker.len();
		assert!(body <= MAX_JSON && body > MAX_JSON - 4);
		assert!(line.starts_with(&kept.json[..body]));
	}

	#[test]
	fn keeps_the_last_messages() {
		let recorder = recorder();
		for id in 0..CAPACITY + 5 {
			record(&recorder, Direction::In, &response(id));
		}
		let kept = kept(&recorder);
		assert_eq!(kept.len(), CAPACITY);
		assert_eq!(kept[0].id, Some(json!(5)));
		assert_eq!(kept[CAPACITY - 1].id, Some(json!(CAPACITY + 4)));
	}

	#[test]
	fn streams_redacted_messages_to_the_log() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("acp.jsonl");
		let recorder = Recorder::new(Some(path.clone()), Wake::Noop);
		let auth = json!({ "jsonrpc": "2.0", "id": 1, "method": "authenticate",
			"params": { "methodId": "api-key", "_meta": { "api-key": { "apiKey": "sk-test" } } } });
		record(&recorder, Direction::Out, &auth);
		recorder.record(Direction::In, b"not json", None);
		let (done, written) = flume::bounded(1);
		recorder
			.state
			.lock()
			.log
			.as_ref()
			.unwrap()
			.send(LogRecord::Barrier(done))
			.unwrap();
		written.recv().unwrap();
		let written = std::fs::read_to_string(&path).unwrap();
		assert!(!written.contains("sk-test"));
		let lines: Vec<Value> = written
			.lines()
			.map(|line| serde_json::from_str(line).unwrap())
			.collect();
		assert_eq!(lines.len(), 2);
		assert_eq!(lines[0]["dir"], "out");
		assert_eq!(lines[0]["json"]["method"], "authenticate");
		assert_eq!(lines[0]["json"]["params"]["_meta"]["api-key"], REDACTED);
		assert!(
			lines[0]["at"]
				.as_str()
				.unwrap()
				.parse::<Timestamp>()
				.is_ok()
		);
		assert_eq!(lines[1], json!({ "at": lines[1]["at"], "dir": "in", "json": "not json" }));
	}
}
