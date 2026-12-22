use super::*;

const LEAD: u64 = 1;
const ANN: u64 = 2;
const BOB: u64 = 3;
const REVIEWER: u64 = 4;

fn team() -> Team {
	Team::new("ship it".into(), vec![
		(LEAD, "Lead".into(), Role::Lead),
		(ANN, "Ann".into(), Role::Builder),
		(BOB, "Bob".into(), Role::Builder),
		(REVIEWER, "Reviewer".into(), Role::Reviewer),
	])
	.expect("a whole team")
}

fn add(team: &mut Team, to: &str, files: &str) {
	let files = files.split(',').map(str::to_owned).collect();
	team
		.act(LEAD, Act::Add { to: to.into(), files, text: "do it".into() })
		.expect("the lead adds");
}

fn note(task: u32) -> (u32, String) {
	(task, "because".into())
}

fn done(team: &mut Team, pane: u64, task: u32) -> Result<String, String> {
	let (task, note) = note(task);
	team.act(pane, Act::Done { task, note })
}

fn pass(team: &mut Team, pane: u64, task: u32) -> Result<String, String> {
	let (task, note) = note(task);
	team.act(pane, Act::Pass { task, note })
}

fn reject(team: &mut Team, task: u32) {
	let (task, note) = note(task);
	team
		.act(REVIEWER, Act::Reject { task, note })
		.expect("in review");
}

fn states(team: &Team) -> Vec<TaskState> {
	team.tasks.iter().map(|t| t.state).collect()
}

/// A team whose lead has heard the goal, with approved tasks.
fn running(tasks: &[(&str, &str)]) -> Team {
	let mut team = team();
	assert!(team.next_prompt(0).expect("the goal").contains("ship it"));
	team.observe(0, false);
	for (to, files) in tasks {
		add(&mut team, to, files);
	}
	team.act(LEAD, Act::Ready).expect("a plan");
	team.approve_plan();
	team
}

#[test]
fn nothing_starts_before_the_user_approves_later_tasks_included() {
	let mut team = team();
	add(&mut team, "ann", "a");
	team.approve_plan();
	assert_eq!(states(&team), [TaskState::Proposed], "the plan is not complete yet");
	team.act(LEAD, Act::Ready).expect("a plan");
	assert!(team.next_prompt(1).is_none());
	team.approve_plan();
	assert_eq!(states(&team), [TaskState::Working]);
	assert!(team.next_prompt(1).expect("the task").contains("do it"));

	add(&mut team, "Bob", "b");
	team.act(LEAD, Act::Ready).expect("a plan");
	assert_eq!(states(&team), [TaskState::Working, TaskState::Proposed]);
	assert!(team.awaits_approval() && team.next_prompt(2).is_none());
}

#[test]
fn a_task_is_passed_by_the_reviewer_and_the_lead_closes_the_team() {
	let mut team = running(&[("Ann", "a")]);
	assert!(done(&mut team, BOB, 1).is_err(), "not Bob's");
	done(&mut team, ANN, 1).expect("Ann's");
	assert!(pass(&mut team, ANN, 1).is_err(), "no one passes their own work");
	pass(&mut team, REVIEWER, 1).expect("in review");
	assert!(pass(&mut team, REVIEWER, 1).is_err(), "already done");
	assert_eq!(states(&team), [TaskState::Done]);
	while team.next_prompt(1).is_some() || team.next_prompt(3).is_some() {}
	assert_eq!(team.phase, Phase::Running);
	assert!(team.next_prompt(0).is_some());
	assert_eq!(team.phase, Phase::Finished);
	assert!(
		team
			.act(ANN, Act::Send { to: "Bob".into(), text: "hi".into() })
			.is_err()
	);
}

#[test]
fn tasks_on_the_same_files_take_turns_until_the_review_is_over() {
	let mut team =
		running(&[("Ann", "src/view"), ("Bob", "./src/view/a.rs"), ("Bob", "src/viewer")]);
	let held = [TaskState::Working, TaskState::Todo, TaskState::Working];
	assert_eq!(states(&team), held, "Bob takes the free one");
	done(&mut team, BOB, 3).expect("Bob's");
	done(&mut team, ANN, 1).expect("Ann's");
	assert_eq!(team.tasks[1].state, TaskState::Todo, "the review may send Ann back");
	pass(&mut team, REVIEWER, 1).expect("in review");
	assert_eq!(team.tasks[1].state, TaskState::Working);
}

#[test]
fn a_task_sent_back_too_often_waits_for_the_user() {
	let mut team = running(&[("Ann", "a")]);
	for _ in 0..MAX_ROUNDS {
		done(&mut team, ANN, 1).expect("Ann's");
		reject(&mut team, 1);
		assert_eq!(states(&team), [TaskState::Working]);
		assert!(
			team.members[1]
				.queue
				.back()
				.expect("the review")
				.contains("because")
		);
	}
	done(&mut team, ANN, 1).expect("Ann's");
	reject(&mut team, 1);
	assert_eq!(states(&team), [TaskState::Blocked]);
	team.unblock(1, "use the old table");
	assert_eq!(states(&team), [TaskState::Working]);
	assert!(
		team.members[1]
			.queue
			.back()
			.expect("a word")
			.contains("use the old table")
	);
}

#[test]
fn agents_that_only_talk_are_stopped_and_messages_name_their_sender() {
	let mut team = running(&[("Ann", "a")]);
	let send = |team: &mut Team| team.act(ANN, Act::Send { to: "Bob".into(), text: "hi".into() });
	for _ in 0..MAX_CHATTER {
		send(&mut team).expect("a few are fine");
	}
	assert!(send(&mut team).is_err());
	let heard = team.next_prompt(2).expect("the message");
	assert!(heard.contains("from Ann") && heard.contains("not from the user"));
	done(&mut team, ANN, 1).expect("Ann's");
	send(&mut team).expect("the task moved on");
}

#[test]
fn a_builder_that_ends_its_turn_silently_is_reminded_once() {
	let mut team = running(&[("Ann", "a")]);
	let turn = |team: &mut Team| {
		let prompt = team.next_prompt(1).expect("something to do");
		team.observe(1, true);
		team.observe(1, false);
		prompt
	};
	turn(&mut team);
	assert!(turn(&mut team).contains("still open"));
	assert_eq!(states(&team), [TaskState::Blocked]);
}

#[test]
fn a_quiet_team_rouses_its_lead_once_then_waits_for_the_user() {
	let mut team = running(&[("Ann", "a")]);
	team.next_prompt(1).expect("the task");
	team
		.act(ANN, Act::Send { to: "Lead".into(), text: "which one?".into() })
		.expect("a question");
	team.observe(1, false);
	assert!(!team.watch(), "the question is on its way");
	for quiet in ["which one?", "went quiet"] {
		assert!(team.next_prompt(0).expect("a prompt").contains(quiet));
		assert!(!team.watch(), "the lead works");
		team.observe(0, false);
		assert!(team.watch());
	}
	assert!(team.stalled && !team.watch());
}

#[test]
fn a_paused_or_stopped_team_hands_nothing_over() {
	let mut team = running(&[("Ann", "a")]);
	team.set_paused(true);
	assert!(team.next_prompt(1).is_none());
	team.set_paused(false);
	assert_eq!(team.phase, Phase::Running);
	assert!(team.next_prompt(1).is_some());
	team.stop();
	team.set_paused(false);
	assert_eq!(team.phase, Phase::Stopped);
	assert!(done(&mut team, ANN, 1).is_err());
}

#[test]
fn the_tasks_of_an_agent_that_ended_wait_for_the_user() {
	let mut team = running(&[("Ann", "a"), ("Bob", "a")]);
	team.left(1);
	assert_eq!(states(&team), [TaskState::Blocked, TaskState::Working], "its files are free");
	team.unblock(1, "");
	assert_eq!(team.tasks[0].state, TaskState::Blocked, "nobody is there to do it");
}

#[test]
fn a_task_taken_out_of_the_plan_never_starts_and_keeps_its_number() {
	let mut team = team();
	add(&mut team, "Ann", "a");
	add(&mut team, "Bob", "b");
	team.drop_task(2);
	add(&mut team, "Bob", "c");
	team.act(LEAD, Act::Ready).expect("a plan");
	team.approve_plan();
	assert_eq!(team.tasks.iter().map(|t| t.id).collect::<Vec<_>>(), [1, 3]);
	assert!(done(&mut team, BOB, 2).is_err());
}

/// Plays every member's turns to the end: each hears what is queued for it and
/// ends its turn.
fn settle(team: &mut Team) {
	for _ in 0..20 {
		for at in 0..team.members.len() {
			team.next_prompt(at);
			team.observe(at, false);
		}
		team.watch();
	}
}

#[test]
fn a_team_ends_once_the_user_takes_out_the_last_open_task() {
	let mut team = running(&[("Ann", "a")]);
	add(&mut team, "Bob", "b");
	team.act(LEAD, Act::Ready).expect("a plan");
	done(&mut team, ANN, 1).expect("Ann's");
	pass(&mut team, REVIEWER, 1).expect("in review");
	assert!(team.awaits_approval(), "the second task waits for the user");
	team.drop_task(2);
	settle(&mut team);
	assert_eq!(team.phase, Phase::Finished);
}

#[test]
fn a_message_still_on_its_way_does_not_keep_a_team_from_ending() {
	let mut team = running(&[("Ann", "a")]);
	done(&mut team, ANN, 1).expect("Ann's");
	team
		.act(REVIEWER, Act::Send { to: "Bob".into(), text: "fyi".into() })
		.expect("a message");
	pass(&mut team, REVIEWER, 1).expect("in review");
	assert!(team.next_prompt(0).is_some());
	assert_eq!(team.phase, Phase::Finished);
}

#[test]
fn a_lead_whose_whole_plan_was_taken_out_plans_again() {
	let mut team = team();
	team.next_prompt(0).expect("the goal");
	add(&mut team, "Ann", "a");
	team.act(LEAD, Act::Ready).expect("a plan");
	team.observe(0, false);
	team.drop_task(1);
	assert!(team.next_prompt(0).is_some(), "it hears of it");
	add(&mut team, "Ann", "b");
	assert!(!team.awaits_approval(), "the new plan is not complete yet");
	team.act(LEAD, Act::Ready).expect("a plan");
	assert!(team.awaits_approval());
}

#[test]
fn a_team_without_its_lead_ends_with_its_tasks() {
	let mut team = running(&[("Ann", "a")]);
	team.left(0);
	done(&mut team, ANN, 1).expect("Ann's");
	pass(&mut team, REVIEWER, 1).expect("in review");
	assert_eq!(team.phase, Phase::Finished, "nobody is left to sum it up");
}

#[test]
fn a_team_whose_lead_left_before_the_plan_waits_for_the_user() {
	let mut team = team();
	team.left(0);
	settle(&mut team);
	assert!(team.stalled, "nobody is left to plan");
}

#[test]
fn work_nobody_is_left_to_check_waits_for_the_user() {
	let mut team = running(&[("Ann", "a")]);
	team.left(3);
	done(&mut team, ANN, 1).expect("Ann's");
	assert_eq!(states(&team), [TaskState::Blocked]);
	team.unblock(1, "");
	assert_eq!(states(&team), [TaskState::Blocked], "it would only come back");
}

#[test]
fn a_task_nobody_can_go_on_with_can_be_taken_out() {
	let mut team = running(&[("Ann", "a"), ("Bob", "b")]);
	done(&mut team, BOB, 2).expect("Bob's");
	pass(&mut team, REVIEWER, 2).expect("in review");
	team.left(1);
	team.drop_task(1);
	settle(&mut team);
	assert_eq!(team.phase, Phase::Finished);
}

#[test]
fn what_members_hand_each_other_is_noted_as_letters() {
	let mut team = running(&[("Ann", "a")]);
	assert_eq!(std::mem::take(&mut team.letters), [(LEAD, ANN)], "the task");
	done(&mut team, ANN, 1).expect("handed in");
	reject(&mut team, 1);
	assert_eq!(
		std::mem::take(&mut team.letters),
		[(ANN, REVIEWER), (REVIEWER, ANN)],
		"its review and back; taking it up again is no new letter"
	);
	team
		.act(ANN, Act::Send { to: "Bob".into(), text: "which port?".into() })
		.expect("sent");
	assert_eq!(team.letters, [(ANN, BOB)]);
}
