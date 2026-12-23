//! The frame around an agent team's tabs, in the tab bar and the vertical
//! list: a head with the team's name and how far its work is, then its tabs,
//! on one plate (`styles/tab-group.css`). [`super::progress`] says which tabs
//! stand in one ([`Jobs`]).
//!
//! The plate is drawn behind the head and each tab, as far as the next one:
//! the tabs stay children of their list and keep their drag, their motion and
//! their keys. The head is no tab: a press goes to the team's room, and the
//! pointer resting on it shows who does what ([`super::tabcard`]).
//!
//! [`Jobs`]: super::progress::Jobs

use stencil_i18n::tr;
use stencil_ui::{Document, EventKind, NodeId, Sheet, Tag, sheet, ui};

use super::{
	deck::Mark,
	progress::{Dial, Head},
	tabcard,
	tabdrag::List,
	team,
};

pub(super) const SHEET: Sheet = sheet!("../../styles/tab-group.css");

/// A child of a tab list: a team's head, or a tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Part {
	/// The head of the frame of a team, by its number.
	Head(u64),
	/// A tab, by its id.
	Tab(u64),
}

/// Where a tab stands in a team's frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Frame {
	/// In none.
	#[default]
	Out,
	/// In one, with another tab of it next.
	In,
	/// Last in one.
	End,
}

/// Where tab `tab` stands in the frame of `head`.
pub(super) fn frame(head: Option<&Head>, tab: u64) -> Frame {
	match head.map(|head| &head.group.tabs) {
		None => Frame::Out,
		Some(tabs) if tabs.last() == Some(&tab) => Frame::End,
		Some(_) => Frame::In,
	}
}

/// What stands in a tab list with tabs `tabs`: the head of each of `heads`
/// before the first tab of its frame, and the place of every tab in `tabs`.
pub(super) fn parts<'a>(
	tabs: impl IntoIterator<Item = u64>,
	heads: &[&'a Head],
) -> Vec<(Part, Result<usize, &'a Head>)> {
	let mut parts = Vec::new();
	for (i, tab) in tabs.into_iter().enumerate() {
		let first = |head: &&&Head| head.group.tabs.first() == Some(&tab);
		if let Some(head) = heads.iter().find(first) {
			parts.push((Part::Head(head.group.team), Err(*head)));
		}
		parts.push((Part::Tab(tab), Ok(i)));
	}
	parts
}

/// What a mounted head shows, in which language.
struct Shown {
	head:   Head,
	locale: u64,
}

/// The team whose head `node` is.
pub(super) fn team_of(doc: &Document, node: NodeId) -> Option<u64> {
	Some(doc.state::<Shown>(node)?.head.group.team)
}

/// The head right before tab button `tab` in its list.
pub(super) fn before(doc: &Document, tab: NodeId) -> Option<NodeId> {
	let list = doc.children(doc.parent(tab)?);
	let at = list.iter().position(|&node| node == tab)?;
	let node = *list.get(at.checked_sub(1)?)?;
	team_of(doc, node).map(|_| node)
}

pub(super) fn mount(doc: &mut Document, parent: NodeId, head: &Head, list: List) -> NodeId {
	let root = doc.create(Tag::Button);
	doc.append(parent, root);
	let team = head.group.team;
	// A press here is no press on the strip, which would drag the window.
	doc.on_event(root, EventKind::PointerDown, |_, ev| ev.stop());
	doc.on_event(root, EventKind::Click, move |doc, ev| {
		ev.stop();
		super::defer(doc, move |app| team::go(app, team));
	});
	tabcard::watch(doc, root, tabcard::About::Team(team), list);
	paint(doc, root, head);
	root
}

pub(super) fn patch(doc: &mut Document, root: NodeId, head: &Head) {
	let same = doc
		.state::<Shown>(root)
		.is_some_and(|shown| shown.head == *head && shown.locale == stencil_i18n::revision());
	if !same {
		paint(doc, root, head);
	}
}

fn paint(doc: &mut Document, root: NodeId, head: &Head) {
	let count = head.ring.count();
	let mut spoken = head.name.clone();
	let mut says = |words: &str| {
		spoken.push_str(", ");
		spoken.push_str(words);
	};
	if let Some((done, count)) = count {
		says(&tr!("stage.team.done_of", done = done, count = count));
	}
	if head.ring.plans {
		says(&tr!("stage.team.plans"));
	}
	if head.ring.trouble {
		says(&Mark::Waiting.label());
	}
	ui!(patch doc, root =>
		<button class="tn-tg" tabindex="-1" aria-label={spoken}>
			{Dial(&head.ring)}
			<span class="tn-tg-n">{&head.name}</span>
			if let Some((done, count)) = count {
				<span class="tn-tg-c">{format!("{done}/{count}")}</span>
			} else if head.ring.plans {
				<span class="tn-tg-c">{tr!("stage.team.plans")}</span>
			}
		</button>
	);
	doc.set_state(root, Shown { head: head.clone(), locale: stencil_i18n::revision() });
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{session::team_room::TeamTabs, view::progress::Ring};

	#[test]
	fn a_head_stands_before_the_first_tab_of_its_frame() {
		let head = |team, tabs: &[u64]| Head {
			group: TeamTabs { team, space: 0, tabs: tabs.to_vec() },
			name:  String::from("site"),
			ring:  Ring::default(),
		};
		let (one, two) = (head(7, &[2, 3]), head(8, &[4, 5]));
		let order: Vec<Part> = parts([1, 2, 3, 4, 5, 6], &[&two, &one])
			.into_iter()
			.map(|(part, _)| part)
			.collect();
		assert_eq!(order, [
			Part::Tab(1),
			Part::Head(7),
			Part::Tab(2),
			Part::Tab(3),
			Part::Head(8),
			Part::Tab(4),
			Part::Tab(5),
			Part::Tab(6),
		]);
		assert_eq!(frame(Some(&one), 2), Frame::In);
		assert_eq!(frame(Some(&one), 3), Frame::End);
		assert_eq!(frame(None, 1), Frame::Out);
	}
}
