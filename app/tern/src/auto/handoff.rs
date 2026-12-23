//! Who takes over when an agent's plan is used up.
//!
//! Agents hand their work on well before their limit ([`RESERVE`]): the user
//! has some of each plan left in the morning, and they can still write down
//! where they are. The next one goes on from the
//! ledger and git, not from the chat.

use jiff::{SignedDuration, Timestamp};

/// How much of each plan is left for the user (percent).
pub const RESERVE: f32 = 30.0;
/// How long an agent rests that hit its limit without saying until when.
const UNKNOWN: SignedDuration = SignedDuration::from_hours(1);

/// An agent whose plan is used up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spent {
	/// Its id (`claude`).
	pub agent: String,
	/// When it can work again.
	pub until: Timestamp,
}

/// Who works on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
	/// This agent.
	Agent(String),
	/// Nobody before this time.
	Rest(Timestamp),
	/// Nobody, whenever: no other agent is installed.
	Nobody,
}

/// Which agents ran out of their plans, for the length of a job.
#[derive(Clone, Debug, Default)]
pub struct Plans {
	spent: Vec<Spent>,
}

impl Plans {
	/// Agent `agent` has `used` percent of its plan behind it, which starts
	/// over at `resets`. Whether it has to hand its work over.
	pub fn used(
		&mut self,
		agent: &str,
		used: f32,
		resets: Option<Timestamp>,
		now: Timestamp,
	) -> bool {
		if used < 100.0 - RESERVE {
			return false;
		}
		self.ran_out(agent, resets, now);
		true
	}

	/// Agent `agent` cannot work before `resets`.
	pub fn ran_out(&mut self, agent: &str, resets: Option<Timestamp>, now: Timestamp) {
		let until = resets.filter(|&at| at > now).unwrap_or(now + UNKNOWN);
		self.spent.retain(|s| s.agent != agent);
		self.spent.push(Spent { agent: agent.to_owned(), until });
	}

	/// The first of `agents`, best first, that can work now. `apart` is the
	/// agent on the other side of the review: nobody checks their own work.
	pub fn next(&self, agents: &[String], apart: Option<&str>, now: Timestamp) -> Next {
		let others = || agents.iter().filter(|a| Some(a.as_str()) != apart);
		let rests = |agent: &str| {
			self
				.spent
				.iter()
				.find(|s| s.agent == agent && s.until > now)
				.map(|s| s.until)
		};
		if let Some(agent) = others().find(|a| rests(a).is_none()) {
			return Next::Agent(agent.clone());
		}
		others()
			.filter_map(|a| rests(a))
			.min()
			.map_or(Next::Nobody, Next::Rest)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn at(minute: i64) -> Timestamp {
		Timestamp::from_second(1_800_000_000 + minute * 60).expect("a time")
	}

	fn agents() -> Vec<String> {
		["claude", "codex", "omp"].map(String::from).to_vec()
	}

	#[test]
	fn work_goes_to_the_next_agent_and_back_once_the_plan_starts_over() {
		let mut plans = Plans::default();
		assert!(!plans.used("claude", 69.0, Some(at(60)), at(0)));
		assert_eq!(plans.next(&agents(), None, at(0)), Next::Agent("claude".into()));
		assert!(plans.used("claude", 70.0, Some(at(60)), at(0)), "the rest is the user's");
		assert_eq!(plans.next(&agents(), None, at(0)), Next::Agent("codex".into()));
		assert_eq!(plans.next(&agents(), None, at(60)), Next::Agent("claude".into()));
	}

	#[test]
	fn nobody_checks_their_own_work_after_a_change_of_hands() {
		let mut plans = Plans::default();
		plans.ran_out("claude", Some(at(60)), at(0));
		assert_eq!(plans.next(&agents(), Some("codex"), at(0)), Next::Agent("omp".into()));
	}

	#[test]
	fn with_every_plan_used_up_it_rests_until_the_first_is_back() {
		let mut plans = Plans::default();
		plans.ran_out("claude", Some(at(300)), at(0));
		plans.ran_out("codex", Some(at(90)), at(0));
		// One that says no time, or one gone by, is tried again in an hour.
		plans.ran_out("omp", Some(at(-5)), at(40));
		assert_eq!(plans.next(&agents(), None, at(40)), Next::Rest(at(90)));
		assert_eq!(plans.next(&agents(), Some("codex"), at(40)), Next::Rest(at(100)));
		assert_eq!(plans.next(&["codex".into()], Some("codex"), at(40)), Next::Nobody);
	}
}
