//! What the agent sends: `session/update`s, answers, its requests and
//! notifications, and its exit.

use std::time::Instant;

use serde_json::Value;
use stencil_acp::{
	Event, RpcError, acp,
	catalog::Source,
	ext::{self, cursor},
};

use super::{
	App, LastRun, Turn, Ui, params,
	requests::{Cancel, Pending, Scope, Sheet, Waiting, withdrawn_error},
};
use crate::{
	agy,
	model::{CardAction, ToolStatus},
	osc,
	overlay::Feed,
	overlays::{auth, picker, roster::Roster},
	peers, todo,
	transcript::{self, End, now_ms},
};

/// The stderr lines an exit card shows.
const STDERR_LINES: usize = 20;

/// The answer that allows a call of Tern's own tools ([`todo`]) without asking
/// the user: they only show them a list or keep a note for them. `None` for any
/// other call. A request may name one the `transcript` knows by its id alone.
pub(super) fn own_tool_allowed(
	transcript: &transcript::Transcript,
	request: &acp::RequestPermissionRequest,
) -> Option<acp::RequestPermissionOutcome> {
	let call = &request.tool_call;
	let fields = &call.fields;
	let known = transcript.tool(&call.tool_call_id.0);
	let given = fields
		.name
		.as_deref()
		.or_else(|| known.and_then(|tool| tool.given.as_deref()));
	let title = fields
		.title
		.as_deref()
		.or_else(|| known.map(|tool| tool.title.as_str()));
	let input = fields
		.raw_input
		.as_ref()
		.or_else(|| known.and_then(|tool| tool.raw_input.as_ref()));
	// A shell call's title is its command, whatever that says.
	let shell = fields
		.kind
		.as_ref()
		.or_else(|| known.map(|tool| &tool.kind))
		== Some(&acp::ToolKind::Execute);
	let ours = transcript.is_todo_call(&call.tool_call_id.0)
		|| (todo::is_ours(fields.name.as_deref(), fields.title.as_deref())
			&& todo::of_call(fields.raw_input.as_ref()).is_some())
		|| (!shell && todo::keeps_problems(given, title, input));
	let once = request
		.options
		.iter()
		.find(|o| ours && o.kind == acp::PermissionOptionKind::AllowOnce)?;
	Some(acp::RequestPermissionOutcome::Selected(acp::SelectedPermissionOutcome::new(
		once.option_id.clone(),
	)))
}

/// Where a `session/update` goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
	/// The open (or opening) session's transcript.
	Open,
	/// A subagent's or Codex collab thread's card.
	Thread,
	/// A subagent's card if one claims it, else the session being created.
	Either,
}

/// The owner [`Transcript::subagent`](transcript::Transcript::subagent) takes
/// for a spawn announced on session `envelope`: `None` for the open (or
/// opening) session, or for any session while one is being created, else the
/// subagent session that spawned it.
pub(super) fn owner<'a>(
	envelope: &'a acp::SessionId,
	open: Option<&acp::SessionId>,
	opening: Option<&acp::SessionId>,
) -> Option<&'a str> {
	let root = match (open, opening) {
		(None, None) => true,
		_ => open == Some(envelope) || opening == Some(envelope),
	};
	(!root).then_some(&*envelope.0)
}

/// Whether Qwen's turn event with `params` is about the `open` session: one
/// naming another session (or any while none is open) isn't; one naming
/// none is taken as ours.
pub(super) fn turn_is_ours(params: &Value, open: Option<&acp::SessionId>) -> bool {
	params
		.get("sessionId")
		.and_then(Value::as_str)
		.is_none_or(|id| open.is_some_and(|open| &*open.0 == id))
}

impl App {
	/// Takes the agent's events.
	pub(super) fn poll(&mut self, ui: &mut Ui) {
		let Some(client) = &mut self.agent.client else {
			return;
		};
		let events = client.poll();
		let mut changed = !events.is_empty();
		for event in events {
			self.screen.dirty = true;
			self.event(ui, event);
		}
		if let Some((parent, observer)) = &self.session.observer {
			for update in observer.updates() {
				self.transcript.observe(&parent.0, update, now_ms());
				self.screen.dirty = true;
				changed = true;
			}
		}
		if changed && self.overlays.contains(Roster::KEY) {
			self
				.overlays
				.feed(Roster::KEY, Feed::Agents(self.transcript.subagents()));
		}
		if changed
			&& self.overlays.contains(picker::MENU)
			&& let Some(mode) = self.mode_name().map(str::to_owned)
		{
			self.overlays.feed(picker::MENU, Feed::Mode(mode));
		}
		self.refresh_log();
		self.show_waiting();
		self.sync_status(ui);
	}

	/// One event from the agent.
	pub(super) fn event(&mut self, ui: &mut Ui, event: Event) {
		match event {
			Event::Update(note) => {
				let now = now_ms();
				let tern = &mut ui.tern;
				let mut blob = |bytes: Vec<u8>, mime: &str| {
					tern
						.blob(bytes, Some(mime))
						.map_err(|err| tracing::warn!(%err, "an image didn't upload"))
						.ok()
				};
				match self.route(&note.session_id) {
					Route::Open => {},
					Route::Thread => {
						// A subagent's or Codex collab agent's thread lands under
						// its card.
						self
							.transcript
							.apply_thread(&note.session_id.0, note.update, now, &mut blob);
						return;
					},
					Route::Either => {
						if self.transcript.apply_thread(
							&note.session_id.0,
							note.update.clone(),
							now,
							&mut blob,
						) {
							return;
						}
					},
				}
				let agy_call =
					if self.launch.agent.id == "agy" && self.launch.agent.source == Source::BuiltIn {
						match &note.update {
							acp::SessionUpdate::ToolCall(c) => Some(c.tool_call_id.clone()),
							acp::SessionUpdate::ToolCallUpdate(u) => Some(u.tool_call_id.clone()),
							_ => None,
						}
					} else {
						None
					};
				let call = match &note.update {
					acp::SessionUpdate::ToolCall(c) => Some(c.tool_call_id.clone()),
					acp::SessionUpdate::ToolCallUpdate(u) => Some(u.tool_call_id.clone()),
					_ => None,
				};
				let compacted = match &note.update {
					acp::SessionUpdate::CompactionUpdate(update)
						if matches!(update.status, acp::CompactionStatus::Completed) =>
					{
						Some(update.compaction_id.0.to_string())
					},
					_ => None,
				};
				let effect = self.transcript.apply(note.update, now, &mut blob);
				if let Some(call) = call {
					self.announce_letter(ui, &call.0);
				}
				// A load replays the compactions of the session being opened.
				if let Some(id) = compacted
					&& self.launch.member
					&& self.session.id.as_ref() == Some(&note.session_id)
				{
					self.compacted(ui, id);
				}
				if effect == transcript::Effect::Commands {
					self.draft.completion.commands_changed();
				}
				if let Some(id) = agy_call
					&& let Some(call) = self.transcript.agy_launch(&id.0)
				{
					self.observe_launch(&note.session_id, call, now);
				}
				if effect == transcript::Effect::Title
					&& let Some(title) = self.transcript.session.title.clone()
				{
					ui.raw(&osc::title(&title));
					// A load's replay titles the session being opened.
					if self.session.id.as_ref() == Some(&note.session_id) {
						self.index_session(Some(&title));
					}
				}
			},
			Event::Answer { id, result } => {
				if let Some(request) = self.requests.answered(id) {
					self.answer(ui, request, result);
				}
			},
			Event::Permission { id, request }
				if let Some(outcome) = own_tool_allowed(&self.transcript, &request) =>
			{
				if let Some(client) = &self.agent.client {
					client.respond(id, Ok(params(&acp::RequestPermissionResponse::new(outcome))));
				}
			},
			Event::Permission { id, request } if let Some(alone) = &self.launch.alone => {
				let outcome = alone.answer(&self.transcript, &request);
				tracing::info!(?outcome, "a permission was answered for a user who is not there");
				if let Some(client) = &self.agent.client {
					client.respond(id, Ok(params(&acp::RequestPermissionResponse::new(outcome))));
				}
			},
			Event::Elicitation { id, .. } if self.launch.alone.is_some() => {
				let declined = acp::CreateElicitationResponse::new(acp::ElicitationAction::Decline);
				if let Some(client) = &self.agent.client {
					client.respond(id, Ok(params(&declined)));
				}
			},
			Event::Permission { id, request } => {
				self.asked(Waiting::Permission(id, Box::new(request)));
			},
			Event::Elicitation { id, request, order } => match request.mode {
				acp::ElicitationMode::Form(form) => {
					self.asked(Waiting::Ask(id, request.message, Box::new(form), order));
				},
				acp::ElicitationMode::Url(url) => {
					self.asked(Waiting::Link(id, request.message, Box::new(url)));
				},
				_ => {
					if let Some(client) = &self.agent.client {
						client.respond(
							id,
							Err(RpcError {
								code:    RpcError::INVALID_PARAMS,
								message: stencil_i18n::tr!(
									"app_events.tern_doesn_t_know_this_elicitation_mode"
								)
								.into_owned(),
								data:    None,
							}),
						);
					}
				},
			},
			Event::ElicitationComplete { elicitation_id } => {
				self.elicitation_complete(&elicitation_id);
			},
			Event::CancelRequest { id } => self.withdrawn(&id),
			Event::Request { id, method, params } => self.agent_request(ui, id, &method, &params),
			Event::Notification { method, params } => self.agent_notification(ui, &method, &params),
			Event::AuthStatus(status) => {
				if self
					.sign_in
					.account
					.as_ref()
					.is_some_and(|old| *old != status)
				{
					self.transcript.session.limits = transcript::Limits::default();
					self.agent.quota.limits = None;
				}
				self.sign_in.account = Some(status);
			},
			Event::QuotaStatus(status) => {
				self.agent.quota.limits = Some(transcript::Limits::from_quota(&status));
			},
			Event::Subagent { session_id, update } => {
				let owner = owner(&session_id, self.session.id.as_ref(), self.session.opening.as_ref());
				self.transcript.subagent(owner, update, now_ms());
			},
			Event::Terminal { id } => self.transcript.terminal_changed(&id),
			Event::Closed { status, stderr } => self.closed(ui, status, &stderr),
		}
	}

	/// Where updates for `session` go: the open session's and the one being
	/// opened onto the screen; while a new or forked session awaits its
	/// answer, unknown ids may be it; everything else is a subagent's or a
	/// collab agent's thread.
	fn route(&self, session: &acp::SessionId) -> Route {
		if self.session.id.as_ref() == Some(session) || self.session.opening.as_ref() == Some(session)
		{
			return Route::Open;
		}
		if self.session.opening.is_some() {
			return Route::Thread;
		}
		let creating = self.session.id.is_none()
			|| self
				.requests
				.in_flight(|p| matches!(p, Pending::New(..) | Pending::Fork));
		if creating {
			Route::Either
		} else {
			Route::Thread
		}
	}

	/// `elicitation/complete`: the URL flow `elicitation` finished. Its sheet
	/// closes (or its request leaves the queue), accepted first when the user
	/// hadn't answered.
	fn elicitation_complete(&mut self, elicitation: &str) {
		let accept = || {
			params(&acp::CreateElicitationResponse::new(acp::ElicitationAction::Accept(
				acp::ElicitationAcceptAction::new(),
			)))
		};
		let client = self.agent.client.as_ref();
		self
			.requests
			.complete_link(&mut self.overlays, elicitation, |id| {
				if let Some(client) = client {
					client.respond(id.clone(), Ok(accept()));
				}
			});
	}

	/// `$/cancel_request`: the agent withdrew request `id`; its sheet closes
	/// (or it leaves the queue) and it is answered `-32800`, unless the user
	/// already answered it (a URL sheet past Continue).
	fn withdrawn(&mut self, id: &Value) {
		self.end_requests(
			|request, _| request == id,
			|sheet| sheet.owed().then(|| Err(withdrawn_error())),
		);
	}

	/// The user cancelled `cancel`: the agent requests it scopes close and
	/// are answered `cancel` (cancelled for permissions and Cursor's asks).
	pub(super) fn cancel_scoped(&mut self, cancel: &Cancel<'_>) {
		self.end_requests(|_, scope| scope.ends(cancel), |sheet| sheet.cancelled().map(Ok));
	}

	/// Closes the sheets (and drops the queued agent requests) `ends`
	/// picks, answering each with `answer` unless it gives `None`; a plan
	/// ended this way shows cancelled.
	fn end_requests(
		&mut self,
		ends: impl Fn(&Value, &Scope) -> bool,
		answer: impl Fn(&Sheet) -> Option<Result<Value, RpcError>>,
	) {
		let now = now_ms();
		let client = self.agent.client.as_ref();
		let transcript = &mut self.transcript;
		let end = |id: &Value, sheet: &Sheet| {
			if let Sheet::Plan { tool_call } = sheet {
				transcript.cursor_plan_outcome(tool_call, &cursor::PlanOutcome::Cancelled, now);
			}
			if let (Some(client), Some(result)) = (client, answer(sheet)) {
				client.respond(id.clone(), result);
			}
		};
		self.requests.end(&mut self.overlays, ends, end);
	}

	/// Tells Tern which session call `id` sent a message to, once it is sent
	/// and that is another Claude Code session: its window shows it on the way.
	/// Replayed calls run in no turn and stay quiet.
	fn announce_letter(&mut self, ui: &mut Ui, id: &str) {
		if self.prompts.turn.is_none() || self.prompts.letters.contains(id) {
			return;
		}
		let Some(tool) = self.transcript.tool(id) else {
			return;
		};
		if tool.given.as_deref() != Some("SendMessage") || tool.status != ToolStatus::Done {
			return;
		}
		let to = tool
			.raw_input
			.as_ref()
			.and_then(|input| input.get("to")?.as_str())
			.and_then(peers::session);
		self.prompts.letters.insert(id.to_owned());
		if let Some(session) = to {
			let count = self.prompts.letters.len();
			ui.raw(&osc::user_var(osc::SENT_VAR, &format!("{count} claude:{session}")));
		}
	}

	/// An agent request the host doesn't serve: Cursor's blocking asks wait
	/// for their sheets (a plan shows its card at once); Qwen's
	/// `_qwencode/start_turn` asking to run a background turn of the open
	/// session is admitted unless a turn runs (one of another session never
	/// is); anything else is answered `METHOD_NOT_FOUND`.
	fn agent_request(&mut self, ui: &mut Ui, id: Value, method: &str, params: &Value) {
		if let Some(turn) = ext::AgentTurn::parse(method, params) {
			let ours = turn_is_ours(params, self.session.id.as_ref());
			if !ours {
				tracing::debug!(method, "a turn event of another session; refused");
			}
			let accepted = ours && (!turn.start || self.prompts.turn.is_none());
			if let Some(client) = &self.agent.client {
				client.respond(id, Ok(serde_json::json!({ "accepted": accepted })));
			}
			if accepted {
				self.agent_turn(ui, &turn);
			}
			return;
		}
		let waiting = match method {
			cursor::ASK_QUESTION => cursor::AskQuestion::parse(params)
				.map(|question| Waiting::CursorAsk(id.clone(), Box::new(question))),
			cursor::CREATE_PLAN => cursor::CreatePlan::parse(params).map(|plan| {
				self.transcript.cursor_plan(&plan, now_ms());
				Waiting::CursorPlan(id.clone(), Box::new(plan))
			}),
			_ => {
				tracing::debug!(method, "the agent asked for a method Tern doesn't serve");
				if let Some(client) = &self.agent.client {
					client.respond(
						id,
						Err(RpcError {
							code:    RpcError::METHOD_NOT_FOUND,
							message: stencil_i18n::tr!("app_events.method_unsupported", method = method),
							data:    None,
						}),
					);
				}
				return;
			},
		};
		if let Some(waiting) = waiting {
			self.asked(waiting);
		} else {
			tracing::warn!(method, "the agent sent a request Tern couldn't read");
			if let Some(client) = &self.agent.client {
				client.respond(
					id,
					Err(RpcError {
						code:    RpcError::INVALID_PARAMS,
						message: stencil_i18n::tr!("app_events.invalid_method", method = method),
						data:    None,
					}),
				);
			}
		}
	}

	/// An agent notification other than `session/update`: Cursor's todos,
	/// tasks and images land in the transcript; Qwen's
	/// `_qwencode/start_turn`/`end_turn` bracket a turn the agent started.
	fn agent_notification(&mut self, ui: &mut Ui, method: &str, params: &Value) {
		let now = now_ms();
		match method {
			cursor::UPDATE_TODOS => {
				if let Some(update) = cursor::UpdateTodos::parse(params) {
					self.transcript.todos(update, now);
				} else {
					tracing::debug!(method, "an agent notification didn't parse");
				}
			},
			cursor::TASK => {
				if let Some(task) = cursor::Task::parse(params) {
					self.transcript.cursor_task(task, now);
				} else {
					tracing::debug!(method, "an agent notification didn't parse");
				}
			},
			cursor::GENERATE_IMAGE => {
				let Some(image) = cursor::GenerateImage::parse(params) else {
					tracing::debug!(method, "an agent notification didn't parse");
					return;
				};
				let tern = &mut ui.tern;
				let mut blob = |bytes: Vec<u8>, mime: &str| {
					tern
						.blob(bytes, Some(mime))
						.map_err(|err| tracing::warn!(%err, "an image didn't upload"))
						.ok()
				};
				self.transcript.generated_image(image, now, &mut blob);
			},
			_ => {
				if let Some(turn) = ext::AgentTurn::parse(method, params) {
					if turn_is_ours(params, self.session.id.as_ref()) {
						self.agent_turn(ui, &turn);
					} else {
						tracing::debug!(method, "a turn event of another session; ignored");
					}
				} else {
					tracing::debug!(method, "an agent notification Tern doesn't handle");
				}
			},
		}
	}

	/// Qwen's `_qwencode/start_turn` opens a live turn without a user card
	/// (only when no turn runs); `_qwencode/end_turn` closes it.
	fn agent_turn(&mut self, ui: &mut Ui, turn: &ext::AgentTurn) {
		if turn.start {
			if self.prompts.turn.is_some() {
				tracing::debug!(source = %turn.source, "the agent started a turn while one runs");
				return;
			}
			self.transcript.agent_turn(&turn.source, now_ms());
			self.prompts.turn = Some(Turn {
				started:   Instant::now(),
				age:       None,
				stopping:  false,
				preempted: false,
				agent:     true,
			});
			ui.raw(osc::BUSY);
		} else if self.prompts.turn.as_ref().is_some_and(|t| t.agent) {
			let settled = match turn.reason.as_deref() {
				Some("cancelled") => (osc::State::Idle, None),
				_ => (osc::State::Done, None),
			};
			self.end_agent_turn(ui, settled);
		}
	}

	/// The agent's own turn ended, settling the program status as
	/// `settled`: the transcript closes it, then the queue drains.
	pub(super) fn end_agent_turn(&mut self, ui: &mut Ui, settled: (osc::State, Option<String>)) {
		self.transcript.end_agent_turn(now_ms());
		self.prompts.turn = None;
		self.status.settled = Some(settled);
		ui.raw(osc::IDLE);
		self.drain_queue(ui);
	}

	/// A completed launcher is not a completed task. Follow its own records,
	/// without loading or sending a prompt to the child's ACP session.
	fn observe_launch(&mut self, parent: &acp::SessionId, call: String, now: u64) {
		if self
			.session
			.observer
			.as_ref()
			.is_none_or(|(id, _)| id != parent)
		{
			self.session.observer =
				agy::Observer::start(&parent.0, self.wake()).map(|observer| (parent.clone(), observer));
		}
		if let Some((_, observer)) = &self.session.observer {
			observer.track(call);
		} else {
			self.transcript.observe(
				&parent.0,
				agy::Update {
					call,
					session: String::new(),
					status: ToolStatus::Pending,
					steps: Vec::new(),
				},
				now,
			);
		}
	}

	/// The agent exited: an exit card with its stderr tail and Restart.
	fn closed(&mut self, ui: &mut Ui, status: Option<std::process::ExitStatus>, stderr: &[String]) {
		if let Some(client) = self.agent.client.take() {
			let (traffic, _) = client.traffic_since(0);
			self.agent.last_run = Some(LastRun { traffic, stderr: stderr.to_vec() });
		}
		self.agent.ended = true;
		self.agent.log_view = None;
		self.agent.quota = super::Quota::default();
		self.requests.clear(&mut self.overlays);
		self.revert_picks();
		self.overlays.close(auth::KEY);
		// A restarted agent is asked again; nothing waits on this one.
		self.sign_in.owed = false;
		self.sign_in.offer = None;
		// A session that was opening won't: the chat a load set aside comes
		// back, and the move waiting for it is off.
		if let Some(kept) = self.session.kept.take() {
			self.transcript.put_back(kept);
		}
		self.session.opening = None;
		self.session.moving = None;
		// An unanswered steer may never have reached the turn: it goes again
		// once the agent is back.
		if let Some(steer) = self.prompts.steering.take() {
			steer.requeue(&mut self.prompts.queue);
		}
		if self.prompts.turn.take().is_some() {
			self.transcript.end_turn(End::Interrupted, now_ms());
			ui.raw(osc::IDLE);
		}
		self.session.observer = None;
		self.screen.child = None;
		self.transcript.agent_gone(now_ms());
		self.status.clear(ui);
		let status = status.map_or_else(|| "killed".to_owned(), |s| s.to_string());
		let tail = stderr[stderr.len().saturating_sub(STDERR_LINES)..].join("\n");
		self.transcript.error(
			stencil_i18n::tr!("app_events.agent_exited", agent = self.name(), status = status),
			None,
			tail,
			vec![CardAction::Restart],
		);
	}
}
