//! A chat's sign: an object on a colored tile (`sign-<hue>-<thing>`), which
//! tells it from the other chats wherever it is named.

use std::sync::LazyLock;

use crate::{
	Icon,
	signs::{HUES, THINGS},
};

/// One object in one color.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Sign {
	thing: u8,
	hue:   u8,
}

impl Sign {
	/// The sign with the `thing`th object in the `hue`th color, each counted
	/// round.
	#[must_use]
	pub const fn new(thing: usize, hue: usize) -> Self {
		Self { thing: (thing % THINGS.len()) as u8, hue: (hue % HUES.len()) as u8 }
	}

	/// Every sign, object by object.
	pub fn all() -> impl Iterator<Item = Self> {
		(0..THINGS.len()).flat_map(|thing| (0..HUES.len()).map(move |hue| Self::new(thing, hue)))
	}

	/// Its place among the objects.
	#[must_use]
	pub const fn thing(self) -> usize {
		self.thing as usize
	}

	/// Its place among the colors.
	#[must_use]
	pub const fn hue(self) -> usize {
		self.hue as usize
	}

	/// The object's name (`anchor`).
	#[must_use]
	pub const fn thing_name(self) -> &'static str {
		THINGS[self.thing()]
	}

	/// The color's name (`teal`).
	#[must_use]
	pub const fn hue_name(self) -> &'static str {
		HUES[self.hue()].0
	}

	/// Its drawing.
	#[must_use]
	pub fn icon(self) -> Icon {
		static ICONS: LazyLock<Vec<Icon>> = LazyLock::new(|| {
			Sign::all()
				.map(|sign| {
					let name = format!("sign-{}-{}", sign.hue_name(), sign.thing_name());
					let at = Icon::ALL.binary_search_by(|icon| icon.name().cmp(&name));
					Icon::ALL[at.expect("the build script draws every sign")]
				})
				.collect()
		});
		ICONS[self.thing() * HUES.len() + self.hue()]
	}

	/// What it is stored and sent as: its [`Self::icon`]'s name.
	#[must_use]
	pub fn name(self) -> &'static str {
		self.icon().name()
	}

	/// The sign called `name` ([`Self::name`]).
	#[must_use]
	pub fn named(name: &str) -> Option<Self> {
		let (hue, thing) = name.strip_prefix("sign-")?.split_once('-')?;
		let hue = HUES.iter().position(|(known, _)| *known == hue)?;
		let thing = THINGS.iter().position(|known| *known == thing)?;
		Some(Self::new(thing, hue))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn every_sign_has_a_drawing_of_its_own_and_reads_back_from_its_name() {
		let mut names = Vec::new();
		for sign in Sign::all() {
			assert_eq!(Sign::named(sign.name()), Some(sign));
			names.push(sign.name());
		}
		names.sort_unstable();
		names.dedup();
		assert_eq!(names.len(), HUES.len() * THINGS.len());
		assert_eq!(Sign::named("sign-red-anchor"), None);
	}
}
