//! Dictionary boundaries from CoreFoundation's tokenizer, which every Apple
//! text field moves and wraps by.

use objc2_core_foundation::{
	CFOptionFlags, CFRange, CFString, CFStringTokenizer, CFStringTokenizerTokenType,
	kCFStringTokenizerUnitLineBreak, kCFStringTokenizerUnitWordBoundary,
};

/// Byte offsets where the dictionary's words start in `text`, ascending.
pub(super) fn word_starts(text: &str) -> Vec<usize> {
	starts(text, kCFStringTokenizerUnitWordBoundary)
}

/// Byte offsets where `text` may start a new line, ascending.
pub(super) fn line_starts(text: &str) -> Vec<usize> {
	starts(text, kCFStringTokenizerUnitLineBreak)
}

/// Byte offsets where the tokenizer's `unit`s start in `text`, ascending.
fn starts(text: &str, unit: CFOptionFlags) -> Vec<usize> {
	let Ok(length) = isize::try_from(text.encode_utf16().count()) else {
		return Vec::new();
	};
	let string = CFString::from_str(text);
	let range = CFRange { location: 0, length };
	// SAFETY: the string is given and `range` is all of it; a null allocator
	// and locale are the documented defaults.
	let tokenizer = unsafe { CFStringTokenizer::new(None, Some(&string), range, unit, None) };
	let Some(tokenizer) = tokenizer else {
		return Vec::new();
	};
	let mut out = Vec::new();
	// Tokens come in order, in UTF-16 units: one walk maps them to bytes.
	let mut chars = text.char_indices();
	let mut units = 0;
	while tokenizer.advance_to_next_token() != CFStringTokenizerTokenType::None {
		let start = usize::try_from(tokenizer.current_token_range().location).unwrap_or(0);
		while units < start
			&& let Some((_, c)) = chars.next()
		{
			units += c.len_utf16();
		}
		out.push(chars.offset());
	}
	out
}
