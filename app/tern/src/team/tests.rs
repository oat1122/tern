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
	assert!(team.live(), "the lead has yet to take it up");
	team.taken(0);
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
				.text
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
			.text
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
fn the_user_is_heard_in_a_paused_team_and_before_the_others() {
	let mut team = running(&[("Ann", "a")]);
	let send = Act::Send { to: "Lead".into(), text: "which one?".into() };
	team.act(ANN, send).expect("a question");
	team.set_paused(true);
	assert!(team.next_prompt(0).is_none(), "Ann waits for the user to resume");
	assert!(team.say("all done?") && team.say("and the tests?"));
	for said in ["all done?", "and the tests?"] {
		let heard = team.next_prompt(0).expect("the user's words");
		assert!(heard.contains(said) && heard.contains("is paused"), "{heard}");
		team.observe(0, false);
	}
	assert!(team.next_prompt(0).is_none() && team.next_prompt(1).is_none());
	assert!(team.say("go on then"));
	team.set_paused(false);
	let heard = team.next_prompt(0).expect("the user's words");
	assert!(heard.contains("go on then") && !heard.contains("is paused"), "{heard}");
	assert!(team.next_prompt(0).expect("Ann's").contains("which one?"));
}

#[test]
fn a_team_that_only_talks_pauses_and_says_why_one_that_gets_tasks_done_does_not() {
	let mut team = running(&[("Ann", "a"), ("Bob", "b")]);
	let talk = |team: &mut Team, times: u32| {
		for _ in 0..times {
			let send = Act::Send { to: USER.into(), text: "still at it".into() };
			team.act(ANN, send).expect("the user may always be told");
		}
	};
	talk(&mut team, MAX_MESSAGES - 1);
	done(&mut team, ANN, 1).expect("Ann's");
	pass(&mut team, REVIEWER, 1).expect("in review");
	talk(&mut team, MAX_MESSAGES - 1);
	assert!(team.next_prompt(0).is_none(), "a task was done in between");
	talk(&mut team, 1);
	let asked = team.next_prompt(0).expect("the lead is to see to it");
	assert!(asked.contains("no task got done"), "{asked}");
	assert_eq!(team.phase, Phase::Running);
	talk(&mut team, MAX_MESSAGES + 2);
	assert_eq!(team.phase, Phase::Paused);
	assert_eq!(team.calls_user(), Some(Need::Paused));
	let told = team.log.iter().filter(|line| line.said == Said::Talked);
	assert_eq!(told.count(), 1);
}

/// The user types in the chat of the lead, which then works.
fn typed(team: &mut Team) {
	team.observe(0, false);
	team.observe(0, true);
}

#[test]
fn the_lead_lets_a_paused_team_go_on_once_the_user_spoke_to_it() {
	let resume = || Act::Resume { task: None, note: String::new() };
	for by_user in [true, false] {
		let mut team = running(&[("Ann", "a")]);
		typed(&mut team);
		if by_user {
			team.set_paused(true);
		} else {
			team.unsaved();
		}
		assert!(team.act(LEAD, resume()).is_err(), "its turn is from before the pause");
		let send = Act::Send { to: "Ann".into(), text: "go on".into() };
		let told = team.act(LEAD, send).expect("a letter");
		assert!(told.contains("tern team resume"), "it hears what to do: {told}");
		assert!(team.text(Some(LEAD)).contains("is paused"));
		typed(&mut team);
		assert!(team.act(ANN, resume()).is_err(), "a builder doesn't decide that");
		assert_eq!(team.phase, Phase::Paused);
		team.act(LEAD, resume()).expect("the user wants it");
		assert_eq!(team.phase, Phase::Running);
		assert!(team.next_prompt(1).is_some(), "Ann hears the lead");
		assert!(!team.text(Some(LEAD)).contains("is paused"));
	}
	// What the user writes in the room counts too.
	let mut team = running(&[("Ann", "a")]);
	team.set_paused(true);
	assert!(team.say("go on") && team.next_prompt(0).is_some());
	team.act(LEAD, resume()).expect("the user wants it");
	assert_eq!(team.phase, Phase::Running);
}

#[test]
fn the_lead_hands_a_stuck_task_what_the_user_told_it() {
	let mut team = running(&[("Ann", "a")]);
	let stuck = Act::Block { task: 1, note: "which logo?".into() };
	typed(&mut team);
	team.act(ANN, stuck).expect("its own task");
	team.observe(1, false);
	assert!(team.text(Some(LEAD)).contains("which logo?"));
	let go = || Act::Resume { task: Some(1), note: "the old one".into() };
	assert!(team.act(LEAD, go()).is_err(), "the user has said nothing yet");
	typed(&mut team);
	team.act(LEAD, go()).expect("they told it");
	assert_eq!(team.tasks[0].state, TaskState::Working);
	let heard: Vec<String> = std::iter::from_fn(|| team.next_prompt(1)).collect();
	assert!(heard.iter().any(|text| text.contains("the old one")), "{heard:?}");
	assert!(team.act(LEAD, go()).is_err(), "it is no longer stuck");
}

#[test]
fn what_the_user_does_for_a_team_that_paused_by_itself_gets_it_going() {
	let mut team = running(&[("Ann", "a")]);
	add(&mut team, "Bob", "b");
	team.act(LEAD, Act::Ready).expect("a plan");
	team.unsaved();
	team.approve_plan();
	assert_eq!(states(&team), [TaskState::Working, TaskState::Working]);

	team
		.act(ANN, Act::Block { task: 1, note: "which one?".into() })
		.expect("its own task");
	team.unsaved();
	team.unblock(1, "the blue one");
	assert_eq!(team.phase, Phase::Running);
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
	let ids = |tasks: &[Task]| tasks.iter().map(|t| t.id).collect::<Vec<_>>();
	assert_eq!((ids(&team.tasks), ids(&team.removed)), (vec![1, 3], vec![2]));
	assert!(done(&mut team, BOB, 2).is_err());
}

#[test]
fn the_lead_takes_back_a_task_nobody_approved_and_the_team_can_end() {
	let mut team = running(&[("Ann", "a")]);
	add(&mut team, "Bob", "b");
	team.act(LEAD, Act::Ready).expect("a plan");
	let take = |task| Act::Drop { task, note: "I did it myself".into() };
	assert!(team.act(BOB, take(2)).is_err(), "only the lead");
	assert!(team.act(LEAD, take(1)).is_err(), "the user approved it");
	team.act(LEAD, take(2)).expect("not approved yet");
	assert_eq!(states(&team), [TaskState::Working]);
	assert_eq!(team.log.last().map(|line| line.said), Some(Said::Dropped(2)));
	let kept = team.removed.last().expect("it stays on record");
	assert_eq!((kept.id, kept.note.as_str()), (2, "I did it myself"));
	assert_eq!(team.needs_user(), None);
	done(&mut team, ANN, 1).expect("Ann's");
	pass(&mut team, REVIEWER, 1).expect("in review");
	settle(&mut team);
	assert_eq!(team.phase, Phase::Finished);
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
	assert!(team.live(), "the lead has yet to take it up");
	team.taken(0);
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

#[test]
fn the_chat_tells_who_said_what_to_whom() {
	let mut team = running(&[("Ann", "a")]);
	let send = |to: &str| Act::Send { to: to.into(), text: "hm?".into() };
	team.act(ANN, send("Bob")).expect("a member");
	team.act(ANN, send("user")).expect("the user");
	done(&mut team, ANN, 1).expect("hers");
	reject(&mut team, 1);
	team.reported(BOB, "the build is red");
	team.reported(99, "of someone else");
	let said: Vec<_> = team
		.log
		.iter()
		.map(|line| (line.from, line.to, line.said))
		.collect();
	assert_eq!(said, [
		(None, Some(0), Said::Words),
		(Some(0), Some(1), Said::Task(1)),
		(Some(0), None, Said::Plan),
		(None, None, Said::Approved),
		(Some(1), Some(2), Said::Words),
		(Some(1), None, Said::Words),
		(Some(1), Some(3), Said::Done(1)),
		(Some(3), Some(1), Said::Back(1)),
		(Some(2), None, Said::Problem),
	]);
	assert!(team.members[2].queue[0].text.contains("hm?"));
}

#[test]
fn a_task_that_stops_without_a_word_is_told_in_the_chat() {
	let mut team = running(&[("Ann", "a")]);
	team.left(1);
	let line = team.log.last().expect("it stopped");
	assert_eq!((line.from, line.to, line.said), (Some(1), None, Said::Blocked(1)));
	assert!(!line.text.is_empty(), "and why");
}

#[test]
fn a_member_reads_a_letter_only_from_when_it_gets_it_until_its_next_word() {
	let mut team = running(&[("Ann", "a")]);
	team.next_prompt(1).expect("her task");
	team
		.act(BOB, Act::Send { to: "Ann".into(), text: "which port?".into() })
		.expect("sent");
	assert!(!team.answers(1), "she is still at her task");
	team.observe(1, false);
	team.next_prompt(1).expect("the letter");
	assert!(team.answers(1));
	done(&mut team, ANN, 1).expect("hers");
	reject(&mut team, 1);
	team.next_prompt(1).expect("the review");
	assert!(!team.answers(1), "back at her task");
}

#[test]
fn a_finished_team_hears_the_leads_last_word_and_nothing_else() {
	let mut team = running(&[("Ann", "a")]);
	done(&mut team, ANN, 1).expect("hers");
	pass(&mut team, REVIEWER, 1).expect("in review");
	assert!(team.say("mention the README"));
	settle(&mut team);
	assert_eq!(team.phase, Phase::Finished);
	assert!(!team.answers(0), "it only sums up");
	let send = |to: &str| Act::Send { to: to.into(), text: "all done".into() };
	team.act(LEAD, send("User")).expect("the user reads it");
	assert_eq!(team.log.last().map(|line| line.text.as_str()), Some("all done"));
	team
		.act(LEAD, send("Ann"))
		.expect_err("nobody works any more");
	assert_eq!(team.phase, Phase::Finished);
}

#[test]
fn a_plan_handed_in_twice_is_told_once() {
	let mut team = team();
	add(&mut team, "Ann", "a");
	for _ in 0..2 {
		team.act(LEAD, Act::Ready).expect("the plan is whole");
	}
	let plans = team.log.iter().filter(|line| line.said == Said::Plan);
	assert_eq!(plans.count(), 1);
}

#[test]
fn a_goal_an_agent_set_is_not_told_as_the_users() {
	let mut team = team();
	team.brief_lead();
	assert_eq!((team.log[0].from, team.log[0].to), (Some(0), None));
	assert!(team.members[0].reply.contains("ship it"));
}

#[test]
fn the_user_writes_to_the_lead_or_to_who_is_left() {
	let mut team = running(&[("Ann", "a")]);
	assert!(team.say(" use tabs \n"));
	let heard = team.next_prompt(0).expect("the lead hears it");
	assert!(heard.contains("use tabs") && heard.contains("tern team send User"), "{heard}");
	assert!(team.answers(0) && !team.answers(3));
	team.left(0);
	assert!(team.say("and you?"));
	assert!(
		team.members[1]
			.queue
			.iter()
			.any(|word| word.text.ends_with("and you?"))
	);
	assert!(!team.say("  "));
	team.stop();
	assert!(!team.say("too late"));
}

#[test]
fn an_agent_that_is_back_hears_what_changed_in_the_folder() {
	let mut team = running(&[("Ann", "a")]);
	team.begun(|_| Some("old".into()));
	team.next_prompt(1).expect("the task");
	team.taken(1);
	let changed = (0..MAX_CHANGED + 2).map(|n| format!("f{n}")).collect();
	team.settled(1, false, false, &Tree { head: Some("new".into()), changed });
	let told = team.next_prompt(1).expect("a word");
	assert!(told.contains("at commit new now; it was at old"), "{told}");
	assert!(told.contains("f0, f1") && told.contains("and 2 more"), "{told}");
	assert!(told.contains("do it"));

	// One that waits for an answer, or has a word of the team's before it,
	// knows how to go on.
	team.taken(1);
	team
		.act(ANN, Act::Send { to: "Bob".into(), text: "which?".into() })
		.expect("a question");
	team.settled(1, false, false, &Tree::default());
	assert!(team.next_prompt(1).is_none());
}

#[test]
fn a_report_that_arrived_may_be_made_again() {
	let mut team = running(&[("Ann", "a")]);
	done(&mut team, ANN, 1).expect("Ann's");
	done(&mut team, ANN, 1).expect("she cannot know");
	let told = |team: &Team| {
		let lines = team.log.iter();
		lines.filter(|line| line.said == Said::Done(1)).count()
	};
	assert_eq!((states(&team), told(&team)), (vec![TaskState::Review], 1));
	assert!(done(&mut team, BOB, 1).is_err(), "not Bob's");
	reject(&mut team, 1);
	pass(&mut team, REVIEWER, 1).expect_err("back in Ann's hands");
}

#[test]
fn what_is_on_record_of_a_task_reaches_whoever_goes_on_with_it() {
	let mut team = running(&[("Ann", "a")]);
	team.next_prompt(1).expect("the task");
	team.taken(1);
	team.out = "out".into();
	let notes = [(Kind::Decided, "tabs"), (Kind::Failed, "spaces"), (Kind::Next, "measure")];
	for (kind, text) in notes {
		let note = Act::Note { task: 1, kind, text: text.into() };
		team.act(ANN, note.clone()).expect("her task");
		team.act(BOB, note).expect_err("not Bob's");
	}
	let mut logs = Vec::new();
	for code in 0..7 {
		let log = team.act(ANN, Act::Check { task: 1 }).expect("her task");
		logs.push(log.clone());
		let (cmd, log) = (format!("test {code}"), Some(log.into()));
		team
			.act(ANN, Act::Checked { task: 1, cmd, code, tail: "end".into(), log })
			.expect("her task");
	}
	let kept: Vec<_> = team.tasks[0]
		.checks
		.iter()
		.map(|check| check.code)
		.collect();
	assert_eq!(kept, [2, 3, 4, 5, 6]);
	assert_eq!(logs[5..], logs[..2], "the files are used again");
	logs.truncate(5);
	logs.dedup();
	assert_eq!(logs.len(), 5, "each kept check has its own");

	let mine = format!("{}gpu", machine(team.id, 1));
	let other = format!("{}gpu", machine(team.id, 11));
	let names = ["t0-1-x", &other, &mine];
	assert!(team.machines(&names) && !team.machines(&names));

	let told = |prompt: Option<String>| {
		let prompt = prompt.expect("a brief");
		let all = ["tabs", "spaces", "measure", "`test 6`: exit code 6", mine.as_str(), "do it"];
		assert!(all.iter().all(|part| prompt.contains(part)), "{prompt}");
	};
	// Another agent in Ann's place, the reviewer, and Ann once it came back.
	team.settled(1, true, false, &Tree::default());
	told(team.next_prompt(1));
	done(&mut team, ANN, 1).expect("Ann's");
	told(team.next_prompt(3));
	team
		.act(ANN, Act::Check { task: 1 })
		.expect_err("it is out of her hands");
	reject(&mut team, 1);
	told(team.next_prompt(1));
}

mod alone {
	use super::*;
	use crate::{
		auto::guard::Stop,
		team::alone::{Alone, Talk, Work, fits},
	};

	/// A team by itself that may change `src`, with this plan handed in.
	fn alone(tasks: &[(&str, &str)]) -> Team {
		let mut team = team().by_itself(Alone::new(1, vec!["src".into()]));
		hears(&mut team, LEAD, "ship it");
		for (to, files) in tasks {
			add(&mut team, to, files);
		}
		team.act(LEAD, Act::Ready).expect("a plan");
		assert!(team.see_to_itself());
		team
	}

	/// The agent in block `pane` hears something with `words` in it and ends its
	/// turn.
	fn hears(team: &mut Team, pane: u64, words: &str) {
		let at = team.member_of(pane).expect("a member");
		let prompt = team.next_prompt(at).expect("something to hear");
		assert!(prompt.contains(words), "{prompt}");
		team.taken(at);
		team.observe(at, false);
	}

	fn block(team: &mut Team, pane: u64, task: u32) {
		let (task, note) = note(task);
		team.act(pane, Act::Block { task, note }).expect("its task");
		team.see_to_itself();
	}

	/// The same as [`alone`], in a repository on `branch`.
	fn on(branch: &str, tasks: &[(&str, &str)]) -> Team {
		let mut team = alone(tasks);
		let alone = team.alone.as_mut().expect("by itself");
		(alone.base, alone.head) = (Some("tree".into()), Some("commit".into()));
		alone.branch = Some(branch.into());
		team
	}

	/// The builder in block `pane` does `task`, whose changes are fine.
	fn passes(team: &mut Team, pane: u64, task: u32) {
		done(team, pane, task).expect("its task");
		pass(team, REVIEWER, task).expect("in review");
		assert!(team.looked_at(task, 1, Vec::new(), &[]));
	}

	/// The whole folder of `team` is looked over: these paths `changed`.
	fn over(team: &mut Team, changed: &[&str]) {
		let plan = team.to_look_over().expect("every task is through");
		let changed: Vec<String> = changed.iter().map(|&path| path.into()).collect();
		let paths = Team::finished(&team.tasks, &changed);
		let paths = paths.into_iter().cloned().collect();
		team.looked_over(plan, Some((changed, Work { paths, tree: "tree".into() })));
	}

	/// What the lead hears next.
	fn lead_hears(team: &mut Team) -> String {
		let said = team.next_prompt(0).expect("something to hear");
		team.taken(0);
		team.observe(0, false);
		said
	}

	fn aside(team: &Team) -> Vec<u32> {
		team.left_for_user().map(|(task, _)| task.id).collect()
	}

	#[test]
	fn what_was_approved_beforehand_starts_and_the_rest_is_left() {
		let mut team = alone(&[("Ann", "src/a"), ("Bob", "deploy/b"), ("Bob", "src/../x")]);
		assert_eq!(team.tasks[0].state, TaskState::Working);
		assert_eq!(aside(&team), [2, 3]);
		assert_eq!(team.needs_user(), None, "nobody is there");
		done(&mut team, ANN, 1).expect("its task");
		pass(&mut team, REVIEWER, 1).expect("in review");
		hears(&mut team, LEAD, "Left for the user");
		assert_eq!(team.phase, Phase::Finished);
	}

	#[test]
	fn a_task_naming_no_files_keeps_to_what_was_approved() {
		let team = alone(&[("Ann", "")]);
		assert_eq!(team.tasks[0].files, ["src"]);
		assert_eq!(team.tasks[0].state, TaskState::Working);
	}

	#[test]
	fn a_stuck_task_is_talked_over_once_and_left_the_second_time() {
		let mut team = alone(&[("Ann", "src/a"), ("Bob", "src/b")]);
		let go = |task| Act::Go { task, note: "the short way".into() };
		block(&mut team, ANN, 1);
		assert!(team.act(LEAD, go(1)).is_err(), "it hears the reviewer first");
		let advice = Act::Advise { task: 1, text: "leave it out".into() };
		hears(&mut team, REVIEWER, "because");
		team.act(REVIEWER, advice).expect("it was asked");
		hears(&mut team, LEAD, "leave it out");
		assert!(team.act(ANN, go(1)).is_err(), "only the lead decides");
		team.act(LEAD, go(1)).expect("it was asked");
		assert_eq!(states(&team), [TaskState::Working; 2]);
		let ann = &team.members[1].queue;
		assert!(ann.iter().any(|word| word.text.contains("the short way")));
		assert_eq!(team.tasks[0].decided, ["the short way"]);

		block(&mut team, ANN, 1);
		assert_eq!(aside(&team), [1]);
		assert_eq!(team.tasks[1].state, TaskState::Working, "the others go on");
	}

	#[test]
	fn agents_that_say_nothing_leave_it_to_the_user() {
		let mut team = alone(&[("Ann", "src/a"), ("Bob", "src/b")]);
		block(&mut team, ANN, 1);
		assert!(!team.see_to_itself(), "the reviewer has yet to hear it");
		hears(&mut team, REVIEWER, "because");
		assert!(team.see_to_itself());
		assert!(!team.see_to_itself(), "the lead has yet to hear it");
		hears(&mut team, LEAD, "because");
		assert!(team.see_to_itself());
		assert_eq!(aside(&team), [1]);
	}

	#[test]
	fn a_change_nobody_approved_goes_back_once() {
		let mut team = alone(&[("Ann", "src/a"), ("Bob", "src/b")]);
		let stops = || vec![Stop::FewerTests(2)];
		done(&mut team, ANN, 1).expect("its task");
		assert!(team.looked_at(1, 1, Vec::new(), &[]));
		assert_eq!(team.tasks[0].state, TaskState::Review);
		assert!(team.looked_at(1, 1, stops(), &[]));
		assert_eq!(team.tasks[0].state, TaskState::Working);
		assert!(
			team.members[1]
				.queue
				.back()
				.expect("a brief")
				.text
				.contains("2 tests fewer")
		);
		done(&mut team, ANN, 1).expect("its task");
		// The reviewer may be faster than git.
		pass(&mut team, REVIEWER, 1).expect("in review");
		assert!(team.looked_at(1, 2, stops(), &[]));
		assert_eq!(aside(&team), [1]);
	}

	#[test]
	fn a_team_that_talks_without_end_sums_up_what_it_has() {
		let mut team = alone(&[("Ann", "src/a"), ("Bob", "src/b")]);
		let talk = |team: &mut Team| {
			for _ in 0..MAX_MESSAGES {
				let send = Act::Send { to: USER.into(), text: "hm".into() };
				team.act(BOB, send).expect("a word");
			}
		};
		talk(&mut team);
		hears(&mut team, LEAD, "with as many again the work ends");
		done(&mut team, ANN, 1).expect("its task");
		pass(&mut team, REVIEWER, 1).expect("in review");
		talk(&mut team);
		hears(&mut team, LEAD, "no task got done");
		assert_eq!(team.phase, Phase::Running, "it got on in between");
		talk(&mut team);
		assert!(team.see_to_itself());
		assert_eq!(aside(&team), [2]);
		hears(&mut team, LEAD, "Left for the user");
		assert_eq!(team.phase, Phase::Finished);
	}

	#[test]
	fn a_lead_that_waits_for_an_answer_is_told_to_decide() {
		let mut team = team().by_itself(Alone::new(1, Vec::new()));
		hears(&mut team, LEAD, "Nobody is there while you work");
		assert!(team.watch());
		hears(&mut team, LEAD, "Decide yourself");
		assert!(team.watch());
		assert!(team.see_to_itself());
		assert_eq!(team.phase, Phase::Finished, "there is nothing to sum up");
	}

	#[test]
	fn a_task_is_not_through_before_its_changes_were_looked_at() {
		let mut team = alone(&[("Ann", "src/a")]);
		team.alone.as_mut().expect("by itself").base = Some("tree".into());
		done(&mut team, ANN, 1).expect("its task");
		pass(&mut team, REVIEWER, 1).expect("in review");
		assert_eq!(team.unseen(), [(1, 1)]);
		assert_eq!(team.next_prompt(0), None, "the lead does not sum up yet");
		assert!(team.looked_at(1, 1, Vec::new(), &[]));
		assert_eq!(team.unseen(), []);
		assert_eq!(team.next_prompt(0), None, "nor before the whole folder was");
		over(&mut team, &["src/a"]);
		hears(&mut team, LEAD, "Every task passed review");
		assert_eq!(team.phase, Phase::Finished);
	}

	#[test]
	fn only_agents_that_ask_first_work_with_nobody_there() {
		let alone = Alone::new(1, vec!["src".into()]);
		assert_eq!(alone.flag("claude"), " --alone=src --mode=default");
		assert_eq!(alone.flag("codex"), " --alone=src --mode=read-only");
		assert!(fits("tern acp claude --model sonnet") && fits("tern acp codex"));
		for other in ["omp", "claude", "tern acp agy", "tern acp"] {
			assert!(!fits(other), "{other}");
		}
	}

	#[test]
	fn the_lead_merges_the_finished_tasks_files_and_no_other_until_git_shows_it() {
		let mut team = on("main", &[("Ann", "src/a"), ("Bob", "src/b")]);
		passes(&mut team, ANN, 1);
		team.tasks[1].talk = Talk::Over;
		block(&mut team, BOB, 2);
		assert_eq!(aside(&team), [2]);
		over(&mut team, &["src/a/x.rs", "src/b/half.rs"]);
		let said = lead_hears(&mut team);
		assert!(said.contains("no other: src/a/x.rs. Then"), "{said}");
		assert!(said.contains("into `main` with `--no-ff`"), "{said}");
		assert!(said.contains("Files: src/b"), "{said}");
		assert_eq!(team.phase, Phase::Finished);
		let unmerged = |team: &Team| team.alone.as_ref().expect("by itself").unmerged;
		assert!(unmerged(&team), "it only heard that it should");
		team.merged(true);
		assert!(!unmerged(&team));
	}

	#[test]
	fn a_branch_that_is_not_the_main_one_gets_nothing_merged() {
		let mut team = on("feat/x", &[("Ann", "src/a")]);
		passes(&mut team, ANN, 1);
		over(&mut team, &["src/a"]);
		let said = lead_hears(&mut team);
		assert!(said.contains("Do NOT merge") && said.contains("back to `feat/x`"), "{said}");
	}

	#[test]
	fn what_no_task_names_goes_back_once_and_then_keeps_the_work_out_of_main() {
		let mut team = on("main", &[("Ann", "src/a")]);
		team.alone.as_mut().expect("by itself").before = vec!["notes.txt".into()];
		let changed = ["src/a", "notes.txt", "package.json"].map(String::from);
		done(&mut team, ANN, 1).expect("its task");
		assert!(team.looked_at(1, 1, Vec::new(), &changed));
		assert_eq!(team.tasks[0].state, TaskState::Working);
		let ann = team.members[1].queue.back().expect("a brief");
		assert!(ann.text.contains("names package.json, but"), "{}", ann.text);

		done(&mut team, ANN, 1).expect("its task");
		assert!(team.looked_at(1, 2, Vec::new(), &changed));
		assert_eq!(team.tasks[0].state, TaskState::Review, "it may not be hers");
		pass(&mut team, REVIEWER, 1).expect("in review");
		over(&mut team, &["src/a", "notes.txt", "package.json"]);
		let said = lead_hears(&mut team);
		assert!(said.contains("Do NOT merge") && said.contains("package.json changed"), "{said}");
		assert_eq!(team.alone.expect("by itself").strays, ["package.json"]);
	}

	#[test]
	fn a_file_the_user_was_at_is_not_committed_with_the_work() {
		let mut team = on("main", &[("Ann", "src/a,src/b")]);
		team.alone.as_mut().expect("by itself").before = vec!["src/b".into()];
		passes(&mut team, ANN, 1);
		over(&mut team, &["src/a", "src/b"]);
		let said = lead_hears(&mut team);
		assert!(said.contains("no other: src/a. Then") && said.contains("Do NOT merge"), "{said}");
	}

	#[test]
	fn a_lead_that_is_gone_merged_nothing() {
		let mut team = on("main", &[("Ann", "src/a")]);
		team.left(0);
		passes(&mut team, ANN, 1);
		over(&mut team, &["src/a"]);
		assert_eq!(team.phase, Phase::Finished);
		assert!(team.alone.expect("by itself").unmerged);
	}

	#[test]
	fn a_team_that_cannot_be_written_down_ends_and_one_that_lost_a_member_waits() {
		let mut team = alone(&[("Ann", "src/a")]);
		team.unsaved();
		assert!(team.see_to_itself());
		assert_eq!(team.phase, Phase::Finished);
		assert_eq!(aside(&team), [1]);

		let mut team = alone(&[("Ann", "src/a")]);
		let gone = |team: &mut Team| {
			team.members[1].settled = false;
			team.away();
			assert!(!team.see_to_itself(), "she may come back");
			assert_eq!(team.phase, Phase::Paused);
		};
		gone(&mut team);
		team.members[1].settled = true;
		assert!(team.see_to_itself());
		assert_eq!(team.phase, Phase::Running);
		gone(&mut team);
		team.alone.as_mut().expect("by itself").paused = Some((Said::Away, 0));
		assert!(team.see_to_itself());
		assert_eq!(aside(&team), [1], "not all night");
	}

	#[test]
	fn a_team_that_lost_a_member_is_woken_by_neither_its_plan_nor_its_lead() {
		let lost = |team: &mut Team| {
			team.members[1].settled = false;
			team.away();
		};
		let mut team = team().by_itself(Alone::new(1, vec!["src".into()]));
		hears(&mut team, LEAD, "ship it");
		add(&mut team, "Ann", "src/a");
		lost(&mut team);
		team.act(LEAD, Act::Ready).expect("a plan");
		assert!(!team.see_to_itself());
		assert_eq!((team.phase, team.tasks[0].state), (Phase::Paused, TaskState::Proposed));
		// A turn its program began by itself is not the user's word.
		typed(&mut team);
		let resume = Act::Resume { task: None, note: String::new() };
		assert!(team.act(LEAD, resume).is_err());

		let mut team = alone(&[("Ann", "src/a")]);
		block(&mut team, ANN, 1);
		team.tasks[0].talk = Talk::Lead;
		lost(&mut team);
		let go = Act::Go { task: 1, note: "the short way".into() };
		team.act(LEAD, go).expect("it was asked");
		assert_eq!(team.phase, Phase::Paused);
		team.members[1].settled = true;
		assert!(team.see_to_itself());
		assert_eq!(team.tasks[0].state, TaskState::Working);
	}

	#[test]
	fn a_colab_machine_with_another_name_counts_but_is_not_shut_down() {
		let mut team = alone(&[("Ann", "src/a")]);
		team.alone.as_mut().expect("by itself").units.most = 1.0;
		let others = ["the-users", "t0beef-1-gpu", "train"];
		assert!(team.spends(&others[..2], 2, 6.0, 0).is_empty());
		assert!(team.spends(&others, 3, 6.0, 60).is_empty());
		assert!(team.spends(&others, 3, 6.0, 3660).is_empty());
		assert!(team.spends(&others, 3, 6.0, 7260).is_empty(), "it may be the user's");
		let alone = team.alone.as_ref().expect("by itself");
		assert!(alone.units.spent > 6.0, "{:?}", alone.units);
		assert_eq!(alone.others, ["train"]);
		hears(&mut team, LEAD, "these machines still run: train.");
	}

	#[test]
	fn a_look_at_an_older_hand_in_says_nothing_of_this_one() {
		let mut team = alone(&[("Ann", "src/a")]);
		team.alone.as_mut().expect("by itself").base = Some("tree".into());
		done(&mut team, ANN, 1).expect("its task");
		reject(&mut team, 1);
		done(&mut team, ANN, 1).expect("its task");
		assert!(team.looked_at(1, 1, vec![Stop::FewerTests(1)], &[]));
		assert_eq!(team.tasks[0].state, TaskState::Review);
		assert_eq!(team.unseen(), [(1, 2)]);
	}

	#[test]
	fn a_member_that_forgot_its_task_reads_it_with_its_record() {
		let mut team = alone(&[("Ann", "src/a")]);
		hears(&mut team, ANN, "do it");
		let tried = Act::Note { task: 1, kind: Kind::Failed, text: "a cache".into() };
		team.act(ANN, tried).expect("its task");
		let reads = |pane| team.text(Some(pane));
		assert!(reads(ANN).contains("src/a") && reads(ANN).contains("a cache"));
		assert!(!reads(LEAD).contains("a cache"), "another's task");
	}

	#[test]
	fn another_agent_goes_on_from_what_is_on_record() {
		let mut team = alone(&[("Ann", "src/a")]);
		hears(&mut team, ANN, "do it");
		let decided = Act::Note { task: 1, kind: Kind::Decided, text: "tabs".into() };
		team.act(ANN, decided).expect("its task");
		let (cmd, tail) = (String::from("npm test"), String::from("2 of 9 fail\n"));
		let log = Some("/elsewhere/1-0.log".into());
		let checked = Act::Checked { task: 1, cmd, code: 1, tail, log };
		team.act(ANN, checked).expect("its task");
		team.members[1].session = Some("claude:1".into());
		team.hand_over(1, "tern acp codex --alone=src".into(), "codex");
		assert_eq!(team.members[1].session, None, "a new chat");
		team.settled(1, true, false, &Tree::default());
		let said = team.next_prompt(1).expect("something to hear");
		assert!(said.contains("tabs") && said.contains("2 of 9 fail"), "{said}");
		assert!(!said.contains("/elsewhere"), "it may read nothing there: {said}");
	}

	#[test]
	fn a_round_nobody_can_go_on_with_leaves_what_is_open() {
		let mut team = alone(&[("Ann", "src/a"), ("Bob", "src/b")]);
		done(&mut team, ANN, 1).expect("its task");
		pass(&mut team, REVIEWER, 1).expect("in review");
		team.give_up();
		assert_eq!(aside(&team), [2]);
		assert_eq!(team.phase, Phase::Finished);
		assert!(team.alone.expect("by itself").unmerged, "nobody merged the first one");
	}

	#[test]
	fn its_colab_machines_end_some_time_after_its_units_are_used_up() {
		let mut team = alone(&[("Ann", "src/a"), ("Bob", "src/b")]);
		team.alone.as_mut().expect("by itself").units.most = 10.0;
		let mine = format!("{}gpu", machine(team.id, 1));
		let mut spends = |names: &[&str], at: i64| team.spends(names, 2, 6.0, at);
		assert!(spends(&["other"], 0).is_empty());
		assert!(spends(&[&mine, "other"], 60).is_empty());
		assert!(spends(&[&mine, "other"], 3660).is_empty());
		// None of it ran for an hour: that costs it nothing.
		assert!(spends(&["other"], 5460).is_empty());
		assert!(spends(&[&mine, "other"], 9060).is_empty());
		let units = |team: &Team| team.alone.as_ref().expect("by itself").units;
		assert!((units(&team).spent - 6.2).abs() < 0.01, "{:?}", units(&team));
		assert!(units(&team).mixed, "another machine ran");

		let mut spends = |at: i64| team.spends(&[&mine, "other"], 2, 6.0, at);
		assert!(spends(12_660).is_empty(), "its results are to be fetched first");
		assert!(spends(12_900).is_empty());
		assert_eq!(spends(13_260), [mine.clone()]);
		let ann = &team.members[1].queue;
		assert!(ann.iter().any(|word| word.text.contains(&mine)));
	}

	#[test]
	fn a_user_who_is_back_can_pause_it() {
		let mut team = alone(&[("Ann", "src/a")]);
		team.set_paused(true);
		assert!(!team.see_to_itself());
		assert_eq!(team.needs_user(), Some(Need::Paused));
	}
}

/// A member called `name` as a lead wants it.
fn proposal(name: &str, part: &str) -> Proposal {
	Proposal {
		name:    name.into(),
		part:    part.into(),
		pick:    "agy:gemini-helium:low".into(),
		command: "tern acp agy --model=gemini-helium --effort=low".into(),
		runs:    "Antigravity · Gemini Helium · Low".into(),
		why:     "fast".into(),
	}
}

/// A team that is only its lead, which has heard the goal.
fn led() -> Team {
	let mut team = Team::led(LEAD, "ship it".into()).expect("a lead");
	assert!(
		team
			.next_prompt(0)
			.expect("the goal")
			.contains("tern team member")
	);
	team
}

#[test]
fn a_lead_that_starts_alone_has_its_members_and_tasks_approved_together() {
	let mut team = led();
	assert!(team.sound());
	team
		.propose(LEAD, proposal("Scout", "researcher"))
		.expect("a member");
	assert!(team.act(LEAD, Act::Ready).is_err(), "nothing to do yet");
	add(&mut team, "scout", "notes.md");
	let error = team.act(LEAD, Act::Ready).expect_err("nobody reviews");
	assert!(error.contains("--part reviewer"), "{error}");
	team
		.propose(LEAD, proposal("Eye", "Reviewer"))
		.expect("who reviews");
	assert!(team.propose(LEAD, proposal("Second", "reviewer")).is_err(), "one reviews");
	team
		.propose(LEAD, proposal("Extra", "tester"))
		.expect("a member");
	let error = team
		.act(LEAD, Act::Ready)
		.expect_err("Extra has nothing to do");
	assert!(error.contains("Extra"), "{error}");
	add(&mut team, "Extra", "tests");
	team.act(LEAD, Act::Ready).expect("a whole plan");

	assert!(team.awaits_approval() && team.sound());
	assert_eq!(team.there().count(), 1, "only the lead is there");
	let send = Act::Send { to: "Scout".into(), text: "hi".into() };
	assert!(team.act(LEAD, send).is_err(), "nobody hears it");
	// The user takes a task out, and nobody is left to do it.
	team.drop_task(2);
	team.approve_plan();
	let names: Vec<&str> = team.there().map(|(_, m)| m.name.as_str()).collect();
	assert_eq!(names, ["Lead", "Scout", "Eye"]);
	assert_eq!(states(&team), [TaskState::Working]);
	assert!(!team.text(Some(LEAD)).contains("Extra"));

	// One more later waits for the user again, and the work goes on.
	team
		.propose(LEAD, proposal("Extra", "tester"))
		.expect("it is wanted after all");
	add(&mut team, "Extra", "tests");
	team.act(LEAD, Act::Ready).expect("more of the plan");
	assert_eq!(states(&team), [TaskState::Working, TaskState::Proposed]);
	team.approve_plan();
	assert_eq!(team.there().count(), 4);
	assert_eq!(states(&team), [TaskState::Working, TaskState::Working]);
}

#[test]
fn a_member_can_be_changed_or_taken_back_until_the_user_approved_it() {
	let mut team = led();
	for name in ["Lead", "user", "two words", "7th", "a=b", ""] {
		assert!(team.propose(LEAD, proposal(name, "builder")).is_err(), "{name}");
	}
	assert!(team.propose(LEAD, proposal("Reviewer", "builder")).is_err(), "it would mislead");
	team
		.propose(LEAD, proposal("Web", "builder"))
		.expect("a member");
	let other = Proposal { runs: "Codex".into(), ..proposal("web", "designer") };
	team.propose(LEAD, other).expect("the same one, changed");
	let web: Vec<_> = team
		.proposed()
		.map(|(_, m)| (m.part.as_str(), m.runs.as_str()))
		.collect();
	assert_eq!(web, [("designer", "Codex")]);
	add(&mut team, "Web", "a");
	assert!(team.propose(LEAD, proposal("Web", "reviewer")).is_err(), "it would check its own work");
	team
		.propose(LEAD, proposal("Reviewer", "reviewer"))
		.expect("who reviews");
	team.act(LEAD, Act::Ready).expect("a whole plan");
	let dismiss = || Act::Dismiss { name: "Web".into(), note: "not needed".into() };
	team.act(LEAD, dismiss()).expect("not approved yet");
	assert!(team.tasks.is_empty() && !team.awaits_approval(), "its task goes with it");
	assert_eq!(team.proposed().count(), 1);

	team
		.propose(LEAD, proposal("Web", "builder"))
		.expect("again");
	add(&mut team, "Web", "a");
	team.act(LEAD, Act::Ready).expect("a whole plan");
	team.approve_plan();
	assert!(team.act(LEAD, dismiss()).is_err(), "the user approved it");
	assert!(team.propose(LEAD, proposal("Web", "tester")).is_err());
}

#[test]
fn what_a_builder_would_add_is_the_leads_to_decide() {
	let mut team = running(&[("Ann", "a")]);
	let more =
		Act::Add { to: "Bob".into(), files: vec!["b".into()], text: "fix the menu".into() };
	team.act(ANN, more).expect("it proposes");
	team
		.propose(ANN, proposal("Scout", "researcher"))
		.expect("it proposes");
	assert_eq!((team.tasks.len(), team.proposed().count()), (1, 0));
	let heard: Vec<String> = std::iter::from_fn(|| team.next_prompt(0)).collect();
	assert!(heard[0].contains("fix the menu") && heard[0].contains("from Ann"), "{heard:?}");
	assert!(heard[1].contains("agy:gemini-helium:low"), "{heard:?}");
	// It waits for no answer, so it still has to report on its own task.
	team.next_prompt(1).expect("its task");
	team.observe(1, false);
	assert!(
		team
			.next_prompt(1)
			.expect("a reminder")
			.contains("still open")
	);
}

#[test]
fn a_builder_takes_another_file_unless_somebody_works_on_it() {
	let mut team = running(&[("Ann", "src/a"), ("Bob", "src/b"), ("Bob", "src/c")]);
	let take = |file: &str, agreed| {
		let (files, note) = (vec![file.to_owned()], "the types moved".into());
		Act::Take { task: 1, files, agreed, note }
	};
	assert!(team.act(BOB, take("src/d", false)).is_err(), "not Bob's task");
	team
		.act(ANN, take("src/c/x.rs", false))
		.expect("nobody is on it yet");
	assert_eq!(team.tasks[0].files, ["src/a", "src/c/x.rs"]);
	let error = team
		.act(ANN, take("src/b/y.rs", false))
		.expect_err("Bob is on it");
	assert!(error.contains("Bob") && error.contains("--agreed"), "{error}");
	team
		.act(ANN, take("src/b/y.rs", true))
		.expect("they agreed");
	// What it took holds back the tasks that name it.
	done(&mut team, BOB, 2).expect("Bob's");
	pass(&mut team, REVIEWER, 2).expect("in review");
	assert_eq!(team.tasks[2].state, TaskState::Todo);
}

#[test]
fn a_lead_does_a_task_of_its_own_that_another_agent_checks() {
	let mut team = running(&[("Lead", "a"), ("Ann", "b")]);
	assert_eq!(states(&team), [TaskState::Working, TaskState::Working]);
	assert!(team.next_prompt(0).expect("its task").contains("task 1"));
	done(&mut team, LEAD, 1).expect("the lead's");
	assert!(pass(&mut team, LEAD, 1).is_err(), "no one passes their own work");
	pass(&mut team, REVIEWER, 1).expect("in review");
	assert!(team.letters.iter().all(|(from, to)| from != to), "nothing flies to itself");
}

#[test]
fn the_lead_commits_what_passed_in_one_turn_and_the_last_with_its_summary() {
	let mut team = running(&[("Ann", "a"), ("Bob", "b"), ("Ann", "c")]);
	let head = |team: &mut Team| team.begun(|_| Some("0123456789".into()));
	head(&mut team);
	for (pane, task) in [(ANN, 1), (BOB, 2)] {
		done(&mut team, pane, task).expect("theirs");
		pass(&mut team, REVIEWER, task).expect("in review");
	}
	head(&mut team);
	let word = team.next_prompt(0).expect("what to commit");
	assert!(word.contains("Task 1:") && word.contains("Task 2:"), "{word}");
	assert!(team.next_prompt(0).is_none(), "it is woken once for both");
	let committed = |task, commit: &str| Act::Committed { task, commit: commit.into() };
	team.act(LEAD, committed(1, "abc1234")).expect("a commit");
	assert_eq!(team.tasks[0].commit.as_deref(), Some("abc1234"));
	assert!(team.act(LEAD, committed(2, "done!")).is_err(), "no commit");
	assert!(team.act(LEAD, committed(3, "abc1234")).is_err(), "it has not passed");
	assert!(team.act(ANN, committed(2, "abc1234")).is_err(), "only the lead");

	done(&mut team, ANN, 3).expect("Ann's");
	pass(&mut team, REVIEWER, 3).expect("in review");
	let last = team.next_prompt(0).expect("the end");
	assert!(last.contains("Task 3:") && last.contains("Every task passed review"), "{last}");
	team.taken(0);
	assert_eq!(team.phase, Phase::Finished);
	team
		.act(LEAD, committed(3, "def5678"))
		.expect("it commits as it sums up");
}

#[test]
fn outside_a_repository_nobody_is_told_to_commit() {
	let mut team = running(&[("Ann", "a"), ("Bob", "b")]);
	team.begun(|_| None);
	done(&mut team, ANN, 1).expect("Ann's");
	pass(&mut team, REVIEWER, 1).expect("in review");
	assert!(team.next_prompt(0).is_none());
}

#[test]
fn what_a_member_was_silent_on_goes_to_the_agent_that_takes_its_place() {
	let mut team = running(&[("Ann", "a"), ("Ann", "b.png")]);
	for _ in 0..2 {
		while team.next_prompt(1).is_some() {}
		team.observe(1, true);
		team.observe(1, false);
	}
	assert_eq!(states(&team), [TaskState::Blocked, TaskState::Working]);
	assert!(team.needs(1));

	team.swap(1, "tern acp claude".into(), "Claude Code", false);
	assert_eq!(states(&team), [TaskState::Todo, TaskState::Working]);
	assert_eq!(team.needs_user(), None);
	let lead: Vec<_> = team.members[0]
		.queue
		.iter()
		.map(|word| &word.text)
		.collect();
	assert!(lead.iter().any(|text| text.contains("CANNOT make them")), "{lead:?}");
}
