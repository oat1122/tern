//! A team that works while nobody watches: when it starts, what it may do
//! without asking, and who goes on when an agent's plan is used up.
//!
//! Nobody is there to answer, so nothing here waits for the user: a round that
//! was missed is skipped ([`job`]), a task that may not go on is put aside
//! ([`guard`]), and one agent's work goes to another ([`handoff`]).

#[cfg(desktop)]
pub mod changes;
pub mod guard;
#[cfg(desktop)]
pub mod handoff;
#[cfg(desktop)]
pub mod job;
#[cfg(desktop)]
pub mod store;
