//! The text a host can find, independent of which nodes are mounted.

use std::{collections::HashSet, fmt::Write as _};

use serde_json::Value;

use super::{Kind, Node};

/// A node's own searchable text, including styled runs, structured lines and
/// data rows. An icon's title is its tooltip, which nothing draws.
#[must_use]
pub fn searchable_text(node: &Node) -> String {
	let mut text = node.text().to_owned();
	for key in ["spans", "head", "label", "detail", "value"] {
		if let Some(Value::Array(spans)) = node.prop(key) {
			append_spans(&mut text, spans);
		}
	}
	for key in ["title", "lines", "hunks"] {
		if let Some(value) = node.prop(key)
			&& (key != "title" || node.kind() != Kind::Icon)
		{
			append_lines(&mut text, value);
		}
	}
	for (_, row) in searchable_rows(node) {
		line(&mut text, &row);
	}
	text
}

fn line(text: &mut String, value: &str) {
	if !text.is_empty() {
		text.push('\n');
	}
	text.push_str(value);
}

fn append_lines(text: &mut String, value: &Value) {
	match value {
		Value::String(s) => line(text, s),
		Value::Array(items) => {
			for item in items {
				append_lines(text, item);
			}
		},
		Value::Object(fields) => {
			for key in ["title", "text", "lines", "hunks"] {
				if let Some(value) = fields.get(key) {
					append_lines(text, value);
				}
			}
		},
		_ => {},
	}
}

fn append_spans(text: &mut String, spans: &[Value]) {
	for span in spans {
		if let Some(t) = span.as_str().or_else(|| span.get("t")?.as_str()) {
			text.push_str(t);
		}
	}
}

fn plain(value: Option<&Value>) -> String {
	match value {
		Some(Value::String(s)) => s.clone(),
		Some(Value::Array(spans)) => {
			let mut text = String::new();
			append_spans(&mut text, spans);
			text
		},
		_ => String::new(),
	}
}

/// A table cell's plain text for Find and Copy row.
#[must_use]
pub fn cell_text(value: &Value) -> String {
	let Value::Object(fields) = value else {
		return match value {
			Value::Number(_) | Value::Bool(_) => value.to_string(),
			_ => plain(Some(value)),
		};
	};
	if let Some(meter) = fields.get("meter").and_then(Value::as_object) {
		let title = meter.get("title").and_then(Value::as_str);
		if let Some(title) = title.filter(|s| !s.is_empty()) {
			return title.to_owned();
		}
		let mut tip = String::new();
		let mut total = 0.0;
		let parts = meter.get("parts").and_then(Value::as_array);
		for part in parts.into_iter().flatten() {
			let v = part
				.get("value")
				.and_then(Value::as_f64)
				.unwrap_or_default()
				.clamp(0.0, 1.0 - total);
			total += v;
			if title.is_none()
				&& let Some(label) = part
					.get("label")
					.and_then(Value::as_str)
					.filter(|s| !s.is_empty())
			{
				if !tip.is_empty() {
					tip.push_str(" · ");
				}
				let _ = write!(tip, "{label} {:.0}%", v * 100.0);
			}
		}
		if tip.is_empty()
			&& let Some(v) = meter
				.get("value")
				.and_then(Value::as_f64)
				.or_else(|| parts.filter(|p| !p.is_empty()).map(|_| total))
		{
			let _ = write!(tip, "{}%", (v.clamp(0.0, 1.0) * 100.0).round());
		}
		return tip;
	}
	for key in ["badge", "button"] {
		if let Some(obj) = fields.get(key).and_then(Value::as_object) {
			return obj
				.get("text")
				.and_then(Value::as_str)
				.unwrap_or_default()
				.to_owned();
		}
	}
	if fields.get("spark").is_some_and(Value::is_object) {
		return String::new();
	}
	plain(fields.get("text").or_else(|| {
		(fields.len() == 1).then_some(())?;
		fields.values().next()?.get("text")
	}))
}

/// A data node's searchable rows in display order, with ids for virtual row
/// reveal.
#[must_use]
pub fn searchable_rows(node: &Node) -> Vec<(Option<&str>, String)> {
	let arr = |key: &str| {
		node
			.prop(key)
			.and_then(Value::as_array)
			.into_iter()
			.flatten()
	};
	let mut rows = Vec::new();
	match node.kind() {
		Kind::Kv => {
			for item in arr("items") {
				let [k, v] = ["k", "v"].map(|key| plain(item.get(key)));
				rows.push((None, format!("{k}\n{v}")));
			}
		},
		Kind::Table => {
			let cols: Vec<_> = arr("cols")
				.filter_map(|col| Some((col.get("id")?.as_str()?, col)))
				.collect();
			let heads: Vec<_> = cols.iter().map(|(_, col)| plain(col.get("head"))).collect();
			rows.push((None, heads.join("\n")));
			let mut seen = HashSet::new();
			for row in arr("rows") {
				let Some(id) = row
					.get("id")
					.and_then(Value::as_str)
					.filter(|id| seen.insert(*id))
				else {
					continue;
				};
				let cells = row.get("cells");
				let texts: Vec<_> = cols
					.iter()
					.map(|(key, _)| cells.and_then(|c| c.get(*key)).map_or_default(cell_text))
					.collect();
				rows.push((Some(id), texts.join("\n")));
			}
		},
		Kind::Tree => tree_rows(node.prop("nodes"), &mut HashSet::new(), &mut rows),
		_ => {},
	}
	rows
}

fn tree_rows<'a>(
	nodes: Option<&'a Value>,
	seen: &mut HashSet<&'a str>,
	rows: &mut Vec<(Option<&'a str>, String)>,
) {
	for node in nodes.and_then(Value::as_array).into_iter().flatten() {
		let Some(id) = node
			.get("id")
			.and_then(Value::as_str)
			.filter(|id| seen.insert(*id))
		else {
			continue;
		};
		rows.push((Some(id), plain(node.get("label"))));
		if node.get("open").and_then(Value::as_bool) == Some(true) {
			tree_rows(node.get("children"), seen, rows);
		}
	}
}
