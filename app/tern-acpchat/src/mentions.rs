//! Other chats named in a prompt, as the composer's `@` writes them:
//! `[name](chat://<block>/<sign>)`. The name is for whoever reads, the block's
//! number says which chat is meant even when two share a name, and the sign is
//! what Tern draws it with. The text holds all of it, so the prompt history,
//! the queue and a reopened chat show the same chip.

use std::{borrow::Cow, ops::Range};

/// What stands between a chat's name and its block's number.
const LINK: &str = "](chat://";
/// The most characters of a chat's name a prompt carries.
const NAME: usize = 40;

/// A chat named in a prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mention<'a> {
	/// Its bytes in the text.
	pub range: Range<usize>,
	pub name:  &'a str,
	/// The number of the block it runs in.
	pub block: u64,
	/// The sign it wore when it was named.
	pub sign:  &'a str,
}

/// How a prompt names the chat `name` with `sign` in block `block`.
pub fn token(name: &str, block: u64, sign: &str) -> String {
	format!("[{}{LINK}{block}/{sign})", short(name))
}

/// `name` in one line without what Markdown would read, [`NAME`] characters at
/// most.
pub fn short(name: &str) -> String {
	let plain: String = name
		.chars()
		.map(|c| if c.is_control() { ' ' } else { c })
		.filter(|c| !matches!(c, '[' | ']' | '(' | ')' | '<' | '>' | '*' | '`' | '\\'))
		.collect();
	let mut name = plain.split_whitespace().collect::<Vec<_>>().join(" ");
	if name.is_empty() {
		return "?".to_owned();
	}
	if let Some((at, _)) = name.char_indices().nth(NAME) {
		name.truncate(at);
		name.truncate(name.trim_end().len());
		name.push('…');
	}
	name
}

/// The chats `text` names, in order.
pub fn find(text: &str) -> impl Iterator<Item = Mention<'_>> {
	text.match_indices(LINK).filter_map(|(at, _)| {
		let start = text[..at].rfind('[')?;
		let name = &text[start + 1..at];
		if name.is_empty() || name.contains([']', '\n']) {
			return None;
		}
		let link = &text[at + LINK.len()..];
		let link = &link[..link.find(')')?];
		let (block, sign) = link.split_once('/')?;
		if sign.is_empty()
			|| !sign
				.bytes()
				.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
		{
			return None;
		}
		Some(Mention {
			range: start..at + LINK.len() + link.len() + 1,
			name,
			block: block.parse().ok()?,
			sign,
		})
	})
}

/// The chat named across byte `at` of `text`, not merely up to or from it.
pub fn across(text: &str, at: usize) -> Option<Range<usize>> {
	find(text)
		.map(|mention| mention.range)
		.find(|range| range.start < at && at < range.end)
}

/// `text` for a plain line: each chat as `@name`.
pub fn plain(text: &str) -> Cow<'_, str> {
	let mut out = String::new();
	let mut at = 0;
	for mention in find(text) {
		out.push_str(&text[at..mention.range.start]);
		out.push('@');
		out.push_str(mention.name);
		at = mention.range.end;
	}
	if at == 0 {
		return Cow::Borrowed(text);
	}
	out.push_str(&text[at..]);
	Cow::Owned(out)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_named_chat_reads_back_and_nothing_else_does() {
		let fix = token("แก้ [ปุ่ม]\n(ตอบกลับ)", 8_589_934_592, "sign-teal-anchor");
		let text = format!("ส่งให้{fix} และ [เว็บ](https://a.b/c) [x](chat://9) ด้วย");
		let found: Vec<_> = find(&text).collect();
		assert_eq!(found.len(), 1);
		assert_eq!(
			(found[0].name, found[0].block, found[0].sign),
			("แก้ ปุ่ม ตอบกลับ", 8_589_934_592, "sign-teal-anchor")
		);
		assert_eq!(&text[found[0].range.clone()], fix);
		assert_eq!(plain(&text), "ส่งให้@แก้ ปุ่ม ตอบกลับ และ [เว็บ](https://a.b/c) [x](chat://9) ด้วย");
		assert_eq!(across(&text, found[0].range.start), None);
		assert_eq!(across(&text, found[0].range.start + 1), Some(found[0].range.clone()));
	}

	#[test]
	fn a_long_name_is_cut_and_an_empty_one_still_names_something() {
		assert_eq!(short(&"ก".repeat(50)), format!("{}…", "ก".repeat(40)));
		assert_eq!(token("[]", 7, "sign-pink-leaf"), "[?](chat://7/sign-pink-leaf)");
	}
}
