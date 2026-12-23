//! An agent team's room in a window that runs no team, a phone's: a card that
//! says where to find it (`view/team.rs` draws it on a computer).

use stencil_i18n::tr;
use stencil_kit::Empty;
use tern_icons::Icon;

use super::{Tern, block::Factory};
use crate::{
	session::{Pane, Session},
	team::{Member, Need},
};

/// A team's room as a block.
pub(super) static FACTORY: Factory = Factory {
	accepts: |_, pane| pane.team().is_some(),
	prepare: None,
	mount:   |mut cx| {
		cx.chrome(Icon::Users, "team");
		let card = Empty::default()
			.icon(Icon::Users)
			.title(tr!("stage.team.elsewhere"))
			.body(tr!("stage.team.elsewhere_body"));
		Box::new(card.mount(cx.ui, cx.slots.body))
	},
	sync:    None,
	detach:  None,
	focus:   None,
	fit:     None,
	head:    None,
	phone:   None,
};

/// What block `pane` is called in the team it works for: no team here.
pub(super) const fn part_of(_: &Session, _: u64) -> Option<String> {
	None
}

/// What a member's agent runs as: no team here.
pub(super) const fn runs_as(_: &Pane, _: &Member) -> Option<(String, Option<String>)> {
	None
}

/// Goes to the room of team number `team`: no team here.
pub(super) const fn go(_: &mut Tern, _: u64) {}

/// Goes to the room of the team of block `pane`: no team here.
pub(super) const fn open(_: &mut Tern, _: u64) {}

/// The tasks behind `need` of the team of block `pane`: no team here.
pub(super) const fn waiting(_: &Session, _: u64, _: Need) -> Vec<String> {
	Vec::new()
}
