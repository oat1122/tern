//! A team that works while nobody watches: what it may do without asking, and
//! when it has to put a task aside instead.
//!
//! [`guard`] reads what a task changed. Tern does that itself, so a task never
//! passes on an agent's word alone.

pub mod guard;
