//! The subagents an agent runs, as its omp surface shows them: the `agent`
//! rows of the Task cards in its transcript (`main`) and the agent cards of
//! omp's tray in its dock (`omp.tray.card`, `item = "agent"`). An agent is
//! known by its id: the name its row shows, nesting drawn as `A>B` read as
//! `A.B` (what omp's `focus:<id>` takes), or the `ref` of its tray card. A
//! `tern acp` chat's row says its own `ref`, as several of its agents may go
//! by one name, and shows what it did when asked (`agent.show`).

use serde_json::Value;
use stencil_term::{
	Document, Kind, Node,
	surface::{EpochId, SurfaceId},
};

/// How many of a subagent's latest tool events its card lists.
const EVENTS: usize = 3;

/// A subagent the document shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::view) struct Found {
	/// Its id.
	pub id:         String,
	/// The name it shows under (its row's `name`, else its id).
	pub name:       String,
	/// The node that shows it: its row, else its tray card; the thread to
	/// its card starts there.
	pub node:       String,
	/// The subagent that runs it, for a nested one (`A` of `A.B`).
	pub parent:     Option<String>,
	/// What it was asked, on one line.
	pub task:       String,
	/// Its status (`running`, `done`, `failed`, …).
	pub status:     String,
	/// Its whole assignment (`omp.task.assignment`), when the row holds it.
	pub assignment: Option<String>,
	/// The tool it runs now and what for.
	pub tool:       Option<(String, String)>,
	/// Its latest tool events (`omp.agent.ev`): state (`ok`, `err`, `run`),
	/// tool and target, oldest first.
	pub events:     Vec<(String, String, String)>,
	/// How many tools it called.
	pub tools:      Option<u64>,
	/// How long it ran or has run (ms): `took`, else `age`.
	pub ms:         Option<f64>,
	/// When it started (wall-clock ms), while it runs and its host says.
	pub at:         Option<f64>,
	/// Its row takes `agent.show`; else the composer takes `focus:<id>`.
	pub shows:      bool,
}

impl Found {
	/// Whether it still works.
	pub fn live(&self) -> bool {
		matches!(self.status.as_str(), "running" | "pending")
	}
}

/// What tells whether a surface's subagents may have changed: the surface
/// and the revisions of its `main` and `dock` subtrees (a document read anew
/// at the same sequence is another revision).
pub(in crate::view) type Stamp = (SurfaceId, Option<EpochId>, Option<EpochId>);

/// The stamp of the document of surface `key`.
pub(in crate::view) fn stamp(key: SurfaceId, doc: &Document) -> Stamp {
	let of = |region: &str| doc.get(region).map(|n| doc.subtree_epoch(n));
	(key, of("main"), of("dock"))
}

/// The subagents `doc` shows, in order of first mention: each row's latest
/// state, then the tray's agents no row names.
pub(in crate::view) fn discover(doc: &Document) -> Vec<Found> {
	let mut out: Vec<Found> = Vec::new();
	if let Some(main) = doc.get("main") {
		let mut stack = vec![main];
		while let Some(node) = stack.pop() {
			if node.kind() == Kind::Agent {
				if let Some(mut found) = row(doc, node) {
					match out.iter_mut().find(|f| f.id == found.id) {
						Some(f) => {
							// A later call about it need not repeat what it was asked.
							if found.task.is_empty() && found.assignment.is_none() {
								found.task = std::mem::take(&mut f.task);
								found.assignment = f.assignment.take();
							}
							*f = found;
						},
						None => out.push(found),
					}
				}
				continue;
			}
			let at = stack.len();
			stack.extend(doc.children(node));
			stack[at..].reverse();
		}
	}
	let tray = doc
		.get("dock")
		.and_then(|dock| doc.children(dock).find(|n| role(n) == Some("omp.tray")));
	for card in tray.into_iter().flat_map(|t| doc.children(t)) {
		if role(card) != Some("omp.tray.card") || str_of(card, "item") != Some("agent") {
			continue;
		}
		let Some(id) = str_of(card, "ref").filter(|r| !r.is_empty()) else {
			continue;
		};
		if out.iter().any(|f| f.id == id) {
			continue;
		}
		out.push(Found {
			id: id.to_owned(),
			name: id.to_owned(),
			node: card.id().to_owned(),
			parent: parent_of(id),
			task: first(doc, card, |n| role(n) == Some("omp.tray.doing"))
				.map_or_default(|n| leaf_text(doc, n)),
			status: str_of(card, "status").unwrap_or("running").to_owned(),
			..Found::default()
		});
	}
	out
}

/// The subagent an `agent` row shows; `None` without a name.
fn row(doc: &Document, node: &Node) -> Option<Found> {
	let name = str_of(node, "name").filter(|n| !n.is_empty())?;
	let own = str_of(node, "ref").filter(|r| !r.is_empty());
	let id = own.map_or_else(|| name.replace('>', "."), str::to_owned);
	let stats = node.prop("stats");
	let stat = |key: &str| stats.and_then(|s| s.get(key)).and_then(Value::as_f64);
	let tool = node.prop("tool").and_then(|t| {
		let name = t.get("name").and_then(Value::as_str)?;
		let intent = t.get("intent").map_or_default(plain);
		Some((name.to_owned(), intent))
	});
	let assignment = first(doc, node, |n| role(n) == Some("omp.task.assignment"))
		.map(Node::text)
		.filter(|t| !t.is_empty())
		.map(str::to_owned);
	let mut events: Vec<(String, String, String)> =
		first(doc, node, |n| role(n) == Some("omp.agent.tail"))
			.into_iter()
			.flat_map(|tail| doc.children(tail))
			.filter(|ev| role(ev) == Some("omp.agent.ev"))
			.map(|ev| {
				let mut texts = doc
					.children(ev)
					.filter(|n| n.kind() == Kind::Text)
					.map(|n| leaf_text(doc, n));
				let tool = texts.next().unwrap_or_default();
				let target = texts.next().unwrap_or_default();
				(str_of(ev, "state").unwrap_or("ok").to_owned(), tool, target)
			})
			.collect();
	events.drain(..events.len().saturating_sub(EVENTS));
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a count")]
	let tools = stat("tools").map(|n| n.max(0.0) as u64);
	Some(Found {
		parent: parent_of(&id).filter(|_| own.is_none()),
		shows: own.is_some(),
		node: node.id().to_owned(),
		name: name.to_owned(),
		task: node.prop("task").map_or_default(plain),
		status: str_of(node, "status").unwrap_or("pending").to_owned(),
		assignment,
		tool,
		events,
		tools,
		ms: stat("took").or_else(|| stat("age")),
		at: node.prop("at").and_then(Value::as_f64),
		id,
	})
}

/// The parent of nested agent `id` (`A` of `A.B`).
fn parent_of(id: &str) -> Option<String> {
	id.rsplit_once('.').map(|(parent, _)| parent.to_owned())
}

/// A node's `role`.
fn role(node: &Node) -> Option<&str> {
	str_of(node, "role")
}

/// A node's string prop `key`.
fn str_of<'a>(node: &'a Node, key: &str) -> Option<&'a str> {
	node.prop(key).and_then(Value::as_str)
}

/// The first node under `node` (itself excluded), depth first, that `pick`
/// takes.
fn first<'a>(doc: &'a Document, node: &'a Node, pick: impl Fn(&Node) -> bool) -> Option<&'a Node> {
	let mut stack: Vec<&Node> = doc.children(node).collect();
	stack.reverse();
	while let Some(n) = stack.pop() {
		if pick(n) {
			return Some(n);
		}
		let at = stack.len();
		stack.extend(doc.children(n));
		stack[at..].reverse();
	}
	None
}

/// The text a node and what it holds show, on one line.
fn leaf_text(doc: &Document, node: &Node) -> String {
	let own = node
		.prop("spans")
		.map(plain)
		.or_else(|| node.prop("text").map(plain))
		.unwrap_or_default();
	let kids: Vec<String> = doc
		.children(node)
		.map(|n| leaf_text(doc, n))
		.filter(|t| !t.is_empty())
		.collect();
	if kids.is_empty() {
		own
	} else if own.is_empty() {
		kids.join(" ")
	} else {
		format!("{own} {}", kids.join(" "))
	}
}

/// A text prop as plain text: a string, or spans (`{ t }` each).
fn plain(v: &Value) -> String {
	match v {
		Value::String(s) => s.split_whitespace().collect::<Vec<_>>().join(" "),
		Value::Array(spans) => spans
			.iter()
			.map(|s| match s {
				Value::String(t) => t.as_str(),
				_ => s.get("t").and_then(Value::as_str).unwrap_or_default(),
			})
			.collect(),
		Value::Object(o) => o.get("spans").map_or_default(plain),
		_ => String::new(),
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;
	use stencil_term::{Config, Screen};

	use super::*;

	fn screen(main: Value, dock: Value) -> Screen {
		let mut screen = Screen::with_config(80, 24, Config { surfaces: true, ..Config::default() });
		let send = |screen: &mut Screen, verb: &str, body: Value| {
			screen.feed(format!("\x1b_tsp;{verb};{body}\x1b\\").as_bytes());
		};
		send(&mut screen, "o", json!({"id": "s1", "mode": "inline", "role": "omp.session"}));
		send(
			&mut screen,
			"f",
			json!({"sf": "s1", "s": 1, "ops": [
				["add", "main", "s1", null, {"id": "main", "k": "col", "c": main}],
				["add", "dock", "s1", null, {"id": "dock", "k": "col", "c": dock}],
			]}),
		);
		screen
	}

	#[test]
	fn task_rows_and_tray_cards_are_the_subagents_once_each() {
		let main = json!([
			{"id": "u", "k": "card", "p": {"role": "omp.user"}},
			{"id": "t", "k": "tool", "p": {"name": "task", "status": "running"}, "c": [
				{"id": "a1", "k": "agent", "p": {"name": "Map", "task": "Survey", "status": "running"}},
				{"id": "b", "k": "agent", "p": {
					"name": "Audit",
					"task": [{"t": "Review "}, {"t": "auth", "s": "code"}],
					"status": "running",
					"tool": {"name": "read", "intent": "Reading tokens.ts", "age": 900},
					"stats": {"tools": 4, "age": 9300}
				}, "c": [
					{"id": "b.0", "k": "md", "p": {"role": "omp.task.assignment", "text": "Review src/auth/"}},
					{"id": "b.tail", "k": "col", "p": {"role": "omp.agent.tail"}, "c": [
						{"id": "e0", "k": "row", "p": {"role": "omp.agent.ev", "state": "ok"}, "c": [
							{"id": "e0t", "k": "text", "p": {"text": "grep"}},
							{"id": "e0x", "k": "text", "p": {"text": "login"}}
						]},
						{"id": "e1", "k": "row", "p": {"role": "omp.agent.ev", "state": "run"}, "c": [
							{"id": "e1t", "k": "text", "p": {"text": "read"}},
							{"id": "e1x", "k": "text", "p": {"text": "tokens.ts"}}
						]}
					]}
				]},
				{"id": "n", "k": "agent", "p": {"name": "Audit>Trace", "status": "done", "stats": {"took": 4100, "age": 9000}}}
			]},
			{"id": "a2", "k": "agent", "p": {"name": "Map", "task": "Survey", "status": "done"}}
		]);
		let dock = json!([{"id": "tray", "k": "col", "p": {"role": "omp.tray"}, "c": [
			{"id": "c-map", "k": "col", "p": {"role": "omp.tray.card", "item": "agent", "ref": "Map", "status": "done"}},
			{"id": "c-lint", "k": "col", "p": {"role": "omp.tray.card", "item": "agent", "ref": "Lint", "status": "running"}, "c": [
				{"id": "d", "k": "text", "p": {"role": "omp.tray.doing", "text": "Linting"}}
			]},
			{"id": "c-job", "k": "col", "p": {"role": "omp.tray.card", "item": "job", "ref": "ci", "status": "running"}}
		]}]);
		let screen = screen(main, dock);
		let doc = screen.surfaces().live().expect("surface").doc();
		let found = discover(doc);
		let ids: Vec<&str> = found.iter().map(|f| f.id.as_str()).collect();
		assert_eq!(ids, ["Map", "Audit", "Audit.Trace", "Lint"]);
		// The latest row of an agent wins, where it is.
		assert_eq!((found[0].status.as_str(), found[0].node.as_str()), ("done", "a2"));
		let audit = &found[1];
		assert_eq!(audit.task, "Review auth");
		assert_eq!(audit.assignment.as_deref(), Some("Review src/auth/"));
		assert_eq!(audit.tool, Some(("read".into(), "Reading tokens.ts".into())));
		assert_eq!(audit.events.last(), Some(&("run".into(), "read".into(), "tokens.ts".into())));
		assert_eq!((audit.tools, audit.ms), (Some(4), Some(9300.0)));
		assert!(audit.live());
		let nested = &found[2];
		assert_eq!((nested.parent.as_deref(), nested.ms), (Some("Audit"), Some(4100.0)));
		assert!(!nested.live());
		let lint = &found[3];
		assert_eq!((lint.node.as_str(), lint.task.as_str()), ("c-lint", "Linting"));
	}

	#[test]
	fn agents_of_one_name_are_told_apart_by_their_ref() {
		let row = |id: &str, of: &str, status: &str, asked: Value| json!({"id": id, "k": "agent", "p": {"name": "Explore", "ref": of, "status": status}, "c": asked});
		let asked =
			json!([{"id": "q", "k": "md", "p": {"role": "omp.task.assignment", "text": "Audit it"}}]);
		let main = json!([
			row("a", "call.1", "running", asked),
			row("b", "call.2", "running", json!([])),
			row("c", "call.1", "done", json!([])),
		]);
		let screen = screen(main, json!([]));
		let found = discover(screen.surfaces().live().expect("surface").doc());
		let seen: Vec<_> = found
			.iter()
			.map(|f| (f.node.as_str(), f.status.as_str(), f.assignment.as_deref()))
			.collect();
		assert_eq!(seen, [("c", "done", Some("Audit it")), ("b", "running", None)]);
		assert!(found.iter().all(|f| f.shows && f.parent.is_none()));
	}

	#[test]
	fn a_plain_chat_has_no_subagents_and_its_stamp_follows_changes() {
		let mut screen =
			screen(json!([{"id": "u", "k": "card", "p": {"role": "omp.user"}}]), json!([]));
		let (key, before) = {
			let s = screen.surfaces().live().expect("surface");
			assert!(discover(s.doc()).is_empty());
			(s.key(), stamp(s.key(), s.doc()))
		};
		let body = json!({"sf": "s1", "s": 2, "ops": [
			["add", "x", "main", null, {"id": "x", "k": "agent", "p": {"name": "X", "status": "running"}}]
		]});
		screen.feed(format!("\x1b_tsp;f;{body}\x1b\\").as_bytes());
		let s = screen.surfaces().live().expect("surface");
		assert_ne!(stamp(key, s.doc()), before);
		assert_eq!(discover(s.doc()).len(), 1);
	}
}
