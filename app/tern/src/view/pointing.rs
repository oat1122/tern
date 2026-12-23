//! Shows which chat the `@` list of another one stands on: its block while that
//! shows, else its tab, wears `data-pointed` (stage.css, tabs.css), so the user
//! sees which one it is before choosing it ([`Session::pointed`]).
//!
//! [`Session::pointed`]: crate::session::Session::pointed

use stencil_ui::{Document, NodeId};

use super::{
	Tern,
	reactive::{self, Change, Phase, Reaction},
	vtabs,
};

struct View;

impl Reaction for View {
	type Props = ();

	const PHASE: Phase = Phase::Effects;

	fn react(app: &mut Tern, _: NodeId, _: &(), _: Change) {
		let pointed = app.session.pointed();
		let at = pointed.and_then(|pane| app.session.tab_of(pane));
		let shows = at == Some(app.session.nav.active);
		let tab = at
			.filter(|_| !shows)
			.map(|index| app.session.tabs[index].id);
		for (id, node) in vtabs::tab_nodes(app) {
			mark(&mut app.ui, node, tab == Some(id));
		}
		let panes: Vec<u64> = app.session.panes.iter().map(|pane| pane.id).collect();
		for pane in panes {
			if let Some(root) = app.stage.pane_root(pane) {
				mark(&mut app.ui, root, shows && pointed == Some(pane));
			}
		}
	}
}

/// Follows the chats' `@` lists while `owner` (the tab bar) lives.
pub(super) fn install(app: &mut Tern, owner: NodeId) {
	reactive::install::<View>(&mut app.ui, owner, ());
}

fn mark(ui: &mut Document, node: NodeId, on: bool) {
	let marked = ui.attr(node, "data-pointed").is_some();
	if on && !marked {
		ui.set_attr(node, "data-pointed", "");
	} else if marked && !on {
		ui.remove_attr(node, "data-pointed");
	}
}
