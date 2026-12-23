//! Which sign each agent chat wears ([`Sign`]): an object on a colored tile
//! that tells it from the other chats on its tab, in the `@` list, on the
//! chip in a prompt and on the messages it sends to others.
//!
//! A chat gets one as it first shows here, unlike those of the other open
//! chats. It goes by the chat (`<agent>:<session>`), not by the block, so a
//! resumed chat has it again; the user may change it.

use std::path::PathBuf;

use stencil_i18n::tr;
use tern_icons::{HUES, Sign, THINGS};

/// The most chats whose sign is kept; the ones longest without a change are
/// forgotten first.
const KEPT: usize = 1000;

/// The signs given, on disk but in a headless session.
pub struct Signs {
	/// Chat and sign, the latest given last.
	given: Vec<(String, Sign)>,
	file:  Option<PathBuf>,
}

impl Signs {
	/// The signs the last window left; `ephemeral` ones start empty and are
	/// kept in memory.
	pub fn open(ephemeral: bool) -> Self {
		#[cfg(native)]
		let dir = (!ephemeral).then(crate::daemon::state_dir).flatten();
		#[cfg(not(native))]
		let dir = {
			let _ = ephemeral;
			None::<PathBuf>
		};
		Self::at(dir.map(|dir| dir.join("signs.json")))
	}

	fn at(file: Option<PathBuf>) -> Self {
		let mut signs = Self { given: Vec::new(), file };
		signs.read();
		signs
	}

	/// Takes what another window gave since. A file that does not read leaves
	/// what is known here.
	fn read(&mut self) {
		let Some(text) = self.file.as_ref().and_then(|file| std::fs::read(file).ok()) else {
			return;
		};
		match serde_json::from_slice::<Vec<(String, String)>>(&text) {
			Ok(kept) => {
				self.given = kept
					.into_iter()
					.filter_map(|(chat, sign)| Some((chat, Sign::named(&sign)?)))
					.collect();
			},
			Err(error) => tracing::warn!(%error, "cannot read the chats' signs"),
		}
	}

	/// The sign of `chat`: the one it had, unless one of `others` wears that
	/// now, else a new one.
	pub fn give(&mut self, chat: &str, others: &[Sign]) -> Sign {
		self.read();
		let had = self.given.iter().find(|(of, _)| of == chat);
		if let Some(&(_, sign)) = had
			&& !others.contains(&sign)
		{
			return sign;
		}
		let sign = pick(chat, others);
		self.keep(chat, sign);
		sign
	}

	/// Has `chat` wear `sign` from now on.
	pub fn set(&mut self, chat: &str, sign: Sign) {
		self.read();
		self.keep(chat, sign);
	}

	fn keep(&mut self, chat: &str, sign: Sign) {
		self.given.retain(|(of, _)| of != chat);
		self.given.push((chat.to_owned(), sign));
		let over = self.given.len().saturating_sub(KEPT);
		self.given.drain(..over);
		let Some(file) = &self.file else {
			return;
		};
		let kept: Vec<(&str, &str)> = self
			.given
			.iter()
			.map(|(chat, sign)| (chat.as_str(), sign.name()))
			.collect();
		// Another window reads the old list or the new one, never half of it.
		let half = file.with_added_extension(std::process::id().to_string());
		let saved = serde_json::to_vec(&kept)
			.map_err(std::io::Error::other)
			.and_then(|text| std::fs::write(&half, text))
			.and_then(|()| std::fs::rename(&half, file));
		if let Err(error) = saved {
			tracing::warn!(%error, "cannot keep the chats' signs");
		}
	}
}

/// A sign for `chat` unlike `others`: an object none of them shows while
/// there is one, in the color the fewest of them wear. Where to start goes by
/// the chat, so that chats of different days differ too.
fn pick(chat: &str, others: &[Sign]) -> Sign {
	let seed = (stencil_hash::stable_hash(chat.as_bytes()) >> 16) as usize;
	let wear = |hue: usize| others.iter().filter(|sign| sign.hue() == hue).count();
	let hue = (0..HUES.len())
		.map(|step| (seed / THINGS.len() + step) % HUES.len())
		.min_by_key(|&hue| wear(hue))
		.unwrap_or_default();
	let start = seed % THINGS.len();
	let things = (start..start + THINGS.len()).map(|thing| Sign::new(thing, hue));
	things
		.clone()
		.find(|sign| others.iter().all(|other| other.thing() != sign.thing()))
		.or_else(|| {
			things
				.chain(Sign::all())
				.find(|sign| !others.contains(sign))
		})
		.unwrap_or_else(|| Sign::new(start, hue))
}

/// `sign` in words: its object, then its color.
pub fn label(sign: Sign) -> String {
	let thing = match sign.thing_name() {
		"anchor" => tr!("core.signs.anchor"),
		"apple" => tr!("core.signs.apple"),
		"boat" => tr!("core.signs.boat"),
		"cherry" => tr!("core.signs.cherry"),
		"crown" => tr!("core.signs.crown"),
		"cup" => tr!("core.signs.cup"),
		"flower" => tr!("core.signs.flower"),
		"gem" => tr!("core.signs.gem"),
		"ghost" => tr!("core.signs.ghost"),
		"gift" => tr!("core.signs.gift"),
		"glasses" => tr!("core.signs.glasses"),
		"guitar" => tr!("core.signs.guitar"),
		"headphones" => tr!("core.signs.headphones"),
		"key" => tr!("core.signs.key"),
		"leaf" => tr!("core.signs.leaf"),
		"mountain" => tr!("core.signs.mountain"),
		"pizza" => tr!("core.signs.pizza"),
		"plane" => tr!("core.signs.plane"),
		"rocket" => tr!("core.signs.rocket"),
		"shirt" => tr!("core.signs.shirt"),
		"tent" => tr!("core.signs.tent"),
		"tree" => tr!("core.signs.tree"),
		"trophy" => tr!("core.signs.trophy"),
		_ => tr!("core.signs.umbrella"),
	};
	let color = match sign.hue_name() {
		"teal" => tr!("core.signs.color_teal"),
		"pink" => tr!("core.signs.color_pink"),
		"olive" => tr!("core.signs.color_olive"),
		"brown" => tr!("core.signs.color_brown"),
		_ => tr!("core.signs.color_slate"),
	};
	tr!("core.signs.label", thing = thing.as_ref(), color = color.as_ref()).into()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn open_chats_show_different_objects_and_spread_over_the_colors() {
		let mut worn = Vec::new();
		for n in 0..THINGS.len() {
			worn.push(pick(&format!("claude:{n}"), &worn));
		}
		let mut things: Vec<usize> = worn.iter().map(|sign| sign.thing()).collect();
		things.sort_unstable();
		things.dedup();
		assert_eq!(things.len(), THINGS.len());
		for hue in 0..HUES.len() {
			let wear = worn.iter().filter(|sign| sign.hue() == hue).count();
			assert!((4..=5).contains(&wear), "{hue}: {wear}");
		}
		// More chats than objects: still no two alike.
		while worn.len() < THINGS.len() * HUES.len() {
			let sign = pick(&format!("claude:{}", worn.len()), &worn);
			assert!(!worn.contains(&sign));
			worn.push(sign);
		}
	}

	#[test]
	fn a_chat_has_its_sign_again_after_a_restart_unless_an_open_one_took_it() {
		let dir = tempfile::tempdir().unwrap();
		let file = dir.path().join("signs.json");
		let mut window = Signs::at(Some(file.clone()));
		let sign = window.give("claude:a", &[]);
		let mut later = Signs::at(Some(file.clone()));
		assert_eq!(later.give("claude:a", &[]), sign);
		let other = later.give("claude:a", &[sign]);
		assert_ne!(other, sign);
		// The first window hears of what the other one gave.
		assert_eq!(window.give("claude:a", &[]), other);
		later.set("claude:a", sign);
		assert_eq!(Signs::at(Some(file)).give("claude:a", &[]), sign);
	}

	#[test]
	fn every_sign_is_told_from_the_others_in_words() {
		let mut labels: Vec<String> = Sign::all().map(label).collect();
		labels.sort_unstable();
		labels.dedup();
		assert_eq!(labels.len(), THINGS.len() * HUES.len());
	}

	#[test]
	fn a_broken_file_gives_new_signs() {
		let dir = tempfile::tempdir().unwrap();
		let file = dir.path().join("signs.json");
		std::fs::write(&file, "[[\"claude:a\"").unwrap();
		let mut signs = Signs::at(Some(file.clone()));
		let sign = signs.give("claude:a", &[]);
		assert_eq!(Signs::at(Some(file)).give("claude:a", &[]), sign);
	}
}
