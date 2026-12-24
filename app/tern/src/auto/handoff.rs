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

/// How much of its plan an agent says it used
/// (`tern_acp_plan`), in percent, and when the plan starts
/// over: by the window of the plan that keeps it longest, of those used beyond
/// the [`RESERVE`], else by the fullest one. Windows that started over since
/// don't count.
pub fn read(said: &str, now: Timestamp) -> (f32, Option<Timestamp>) {
	let windows = said.split_whitespace().filter_map(window);
	let open = windows.filter(|(_, resets)| resets.is_none_or(|at| at > now));
	let over = |used: f32| used >= 100.0 - RESERVE;
	open
		.max_by(|a, b| {
			let (a_over, b_over) = (over(a.0), over(b.0));
			let longest = a.1.cmp(&b.1);
			let fullest = a.0.total_cmp(&b.0);
			a_over
				.cmp(&b_over)
				.then(if a_over { longest } else { fullest })
		})
		.unwrap_or_default()
}

/// One window of a plan, `<used>@<resets>`.
fn window(word: &str) -> Option<(f32, Option<Timestamp>)> {
	let (used, resets) = word.split_once('@')?;
	let resets = resets
		.parse()
		.ok()
		.and_then(|at| Timestamp::from_second(at).ok());
	Some((used.parse().ok()?, resets))
}

/// Until when an agent can do nothing at all: its last turn was turned down
/// for its plan (`tern_acp_plan` starts with `spent`, then when to try again).
/// A plan that is only full may still work, on units the user pays for.
pub fn spent(said: &str, now: Timestamp) -> Option<Timestamp> {
	let windows = said.strip_prefix("spent ")?.split_whitespace();
	let mut full = windows
		.filter_map(window)
		.filter(|(used, _)| *used >= 100.0)
		.filter_map(|(_, resets)| resets);
	let again = full.next()?;
	// What the plan itself says is better than a guess.
	full
		.filter(|at| *at > now)
		.max()
		.or(Some(again))
		.filter(|at| *at > now)
}

/// An agent whose plan is used up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spent {
	/// Its id (`claude`).
	pub agent: String,
	/// When it can work again.
	pub until: Timestamp,
	/// Its program ended or asks for a sign-in, which no plan brings back.
	fell:      bool,
	/// It works again, though it still says that its plan is used up.
	tried:     bool,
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
	/// over at `resets`; it is `busy` with a turn. Whether it has to hand its
	/// work over. What it says only changes with a turn, so one that does not
	/// say when it starts over gets a turn after each rest.
	pub fn used(
		&mut self,
		agent: &str,
		used: f32,
		resets: Option<Timestamp>,
		busy: bool,
		now: Timestamp,
	) -> bool {
		if used < 100.0 - RESERVE {
			return false;
		}
		let rested = self
			.spent
			.iter_mut()
			.find(|s| s.agent == agent && s.until <= now);
		if resets.is_none()
			&& let Some(rested) = rested
			&& (busy || !rested.tried)
		{
			rested.tried |= busy;
			return false;
		}
		self.ran_out(agent, resets, now);
		true
	}

	/// The program of agent `agent` ended, or it asks for something nobody is
	/// there to give.
	pub fn fell(&mut self, agent: &str, now: Timestamp) {
		self.ran_out(agent, None, now);
		if let Some(spent) = self.spent.iter_mut().find(|s| s.agent == agent) {
			spent.fell = true;
		}
	}

	/// Agent `agent` cannot work before `resets`. One that does not say when
	/// rests on until it was to try again.
	pub fn ran_out(&mut self, agent: &str, resets: Option<Timestamp>, now: Timestamp) {
		if resets.is_none() && self.rests(agent, now).is_some() {
			return;
		}
		let until = resets.filter(|&at| at > now).unwrap_or(now + UNKNOWN);
		self.spent.retain(|s| s.agent != agent);
		let agent = agent.to_owned();
		self
			.spent
			.push(Spent { agent, until, fell: false, tried: false });
	}

	/// Until when agent `agent` cannot work; `None`: it can.
	pub fn rests(&self, agent: &str, now: Timestamp) -> Option<Timestamp> {
		let mut spent = self.spent.iter();
		let spent = spent.find(|s| s.agent == agent && s.until > now)?;
		Some(spent.until)
	}

	/// The first of `agents`, best first, that can work now. `apart` are the
	/// agents on the other side of the review: nobody checks their own work.
	pub fn next(&self, agents: &[String], apart: &[&str], now: Timestamp) -> Next {
		let others = || agents.iter().filter(|a| !apart.contains(&a.as_str()));
		if let Some(agent) = others().find(|a| self.rests(a, now).is_none()) {
			return Next::Agent(agent.clone());
		}
		others()
			.filter_map(|a| self.rests(a, now))
			.min()
			.map_or(Next::Nobody, Next::Rest)
	}

	/// The one of `agents` that is back first once its plan starts over, to
	/// take a seat where another one cannot work at all; `apart` as in
	/// [`Self::next`].
	pub fn back(&self, agents: &[String], apart: &[&str], now: Timestamp) -> Option<String> {
		let resting = self.spent.iter().filter(|s| s.until > now && !s.fell);
		resting
			.filter(|s| agents.contains(&s.agent) && !apart.contains(&s.agent.as_str()))
			.min_by_key(|s| s.until)
			.map(|s| s.agent.clone())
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
		assert!(!plans.used("claude", 69.0, Some(at(60)), true, at(0)));
		assert_eq!(plans.next(&agents(), &[], at(0)), Next::Agent("claude".into()));
		assert!(plans.used("claude", 70.0, Some(at(60)), true, at(0)), "the rest is the user's");
		assert_eq!(plans.next(&agents(), &[], at(0)), Next::Agent("codex".into()));
		assert_eq!(plans.next(&agents(), &[], at(60)), Next::Agent("claude".into()));
	}

	#[test]
	fn nobody_checks_their_own_work_after_a_change_of_hands() {
		let mut plans = Plans::default();
		plans.ran_out("claude", Some(at(60)), at(0));
		assert_eq!(plans.next(&agents(), &["codex"], at(0)), Next::Agent("omp".into()));
	}

	#[test]
	fn an_agent_that_never_says_when_its_plan_starts_over_gets_a_turn_after_each_hour() {
		let mut plans = Plans::default();
		let mut rests = |busy, minute| plans.used("codex", 100.0, None, busy, at(minute));
		assert!(rests(true, 0));
		assert!(rests(false, 59));
		assert!(!rests(false, 61), "it may try");
		assert!(!rests(true, 62));
		assert!(!rests(true, 70), "its turn is not cut short");
		assert!(rests(false, 71), "that was no help");
		assert!(rests(false, 130));
		assert!(!rests(false, 132));
	}

	#[test]
	fn a_seat_goes_back_to_an_agent_that_only_rests_not_to_one_that_fell() {
		let mut plans = Plans::default();
		plans.ran_out("codex", Some(at(200)), at(0));
		plans.fell("claude", at(0));
		assert_eq!(plans.next(&agents()[..2], &[], at(1)), Next::Rest(at(60)));
		assert_eq!(plans.back(&agents(), &[], at(1)).as_deref(), Some("codex"));
		assert_eq!(plans.back(&agents(), &["codex"], at(1)), None, "it reviews");
		plans.fell("codex", at(2));
		assert_eq!(plans.back(&agents(), &[], at(3)), None);
	}

	#[test]
	fn with_every_plan_used_up_it_rests_until_the_first_is_back() {
		let mut plans = Plans::default();
		plans.ran_out("claude", Some(at(300)), at(0));
		plans.ran_out("codex", Some(at(90)), at(0));
		// One that says no time, or one gone by, is tried again in an hour.
		plans.ran_out("omp", Some(at(-5)), at(40));
		plans.ran_out("omp", None, at(50));
		assert_eq!(plans.next(&agents(), &[], at(40)), Next::Rest(at(90)));
		assert_eq!(plans.next(&agents(), &["codex"], at(40)), Next::Rest(at(100)));
		assert_eq!(plans.next(&["codex".into()], &["codex"], at(40)), Next::Nobody);
	}

	#[test]
	fn only_a_turn_that_was_turned_down_makes_an_agent_spent() {
		let unix = |minute| at(minute).as_second();
		assert_eq!(spent(&format!("100@{}", unix(60)), at(0)), None, "it may have paid units");
		let said = format!("spent 100@{} 75@{}", unix(60), unix(9000));
		assert_eq!(spent(&said, at(0)), Some(at(60)));
		assert_eq!(spent(&said, at(61)), None, "it tries again");
		let said = format!("spent 100@{} 100@{}", unix(60), unix(9000));
		assert_eq!(spent(&said, at(61)), Some(at(9000)), "the plan knows better");
	}

	#[test]
	fn the_window_of_the_plan_that_holds_longest_counts() {
		let said = |windows: &[(u32, i64)]| {
			let words = windows
				.iter()
				.map(|(used, m)| format!("{used}@{}", at(*m).as_second()));
			words.collect::<Vec<_>>().join(" ")
		};
		assert_eq!(read(&said(&[(40, 60), (55, 900)]), at(0)), (55.0, Some(at(900))));
		assert_eq!(read(&said(&[(90, 60), (75, 900)]), at(0)), (75.0, Some(at(900))));
		assert_eq!(read(&said(&[(90, 60), (20, 900)]), at(61)), (20.0, Some(at(900))), "over");
		assert_eq!(read("100@- 8@-", at(0)), (100.0, None));
		assert_eq!(read("", at(0)), (0.0, None));
	}
}
