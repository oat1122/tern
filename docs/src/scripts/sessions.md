# Sessions and Blocks

These commands group tabs into named sessions, switch between them, protect
work from closing, and choose what new terminal blocks run. Use them to set
up a workspace or give an agent block a predictable command in a script.

## Sessions

| Command | Does |
| --- | --- |
| `session new [<name>]` | Creates a session, switches to it and opens its first tab. |
| `session switch <name>` | Switches to the first session matching the name, ignoring ASCII letter case. |
| `session rename <name>` | Renames the current session. |
| `session close` | Requests closure of the current session and its tabs' programs. |
| `session lock` | Toggles the current session's lock. |
| `session end-on-success` | Makes the focused block end its session once its program exits with status 0, as `tern new … --end-on-success` starts one. |
| `sessions [<query>]` | Opens the palette's Sessions scope with the query filled in. |

Quote names and queries containing spaces. An omitted or blank new-session
name produces a unique random two-word name. New sessions start unlocked;
their first tab uses the new-tab directory and the `new-blocks` setting.
Explicit names need not be unique. Switching to an unknown name fails with
`no session named …`; switching and renaming require a nonempty name.
Unknown `session` subcommands fail. `session close`, `session lock` and
`session end-on-success` do not take arguments, though the parser ignores
trailing words for them. `session end-on-success` fails with `no focused
block` when the current session has no tab. A block marked so that exits
with any other status stays, its status shown, as any other; in a locked
session a success closes only the block.

Closing the current session goes back to the session the window showed
before it; when none of those is left, it selects the next session, or the
previous one if there is no next session. Closing the only session leaves
it present with no tabs. A lock refuses closure of the session, its tabs and its
blocks, showing a toast rather than failing the script. Toggle the lock
again to unlock it. Confirmation and unsaved-data questions can leave the
session open; a successful command reply does not mean it was closed.

`session close` and `sessions` settle for 450 ms without waiting for an
answer to a question or a palette choice. The other commands wait in real
time until visible program panes are at a prompt or have ended, then settle
for 450 ms. The normal 20-second timeout applies; a busy session can make
switching to it time out.

In `tern ctl state`, `sessions` lists each session's `name`, tab count and
`current` flag. `tabs`, `panes` and `focused` show the resulting workspace.
The lock is not exposed in state. `palette` holds the switcher's query and
`palette_scope` identifies its scope.

## Closing policy

| Command | Does |
| --- | --- |
| `confirm-close never\|running\|always` | Sets when closing a block, tab, session or window asks for confirmation. |

The default is `running`: ask when a program other than an idle shell would
end, including a running command, an editor or an agent mid-turn. Idle
shells and agents between turns close without asking. `always` asks every
time; `never` skips this confirmation. Invalid or missing values fail.

This does not bypass locks or questions about unsaved database or notebook
data. Use the harness's dialog commands to answer questions in headless
runs. The policy also applies to quitting. It is not exposed in
`tern ctl state`; observe the affected `sessions` and `tabs` after answering.
Setting it uses the same prompt wait and 450 ms settle as above.

## Shell and agent blocks

| Command | Does |
| --- | --- |
| `block shell\|agent` | Opens the explicitly chosen kind of block and focuses it. |
| `agent-command <command>` | Sets the command future agent blocks run through the login shell. `{fixtures}` is the file fixtures' directory, as `run` writes it. |
| `new-blocks shell\|agent\|ask` | Chooses what new tabs and splits open; `ask` opens a block chooser. |

A shell block opens beside the focused pane, in its directory; with no tab
open it gets a tab of its own. Agent blocks follow the agent-placement
preference: by default a new pane where the tab has room (automatic
placement, as other blocks), optionally a new tab or
replacement of the tab's only idle shell. Explicit `block` commands ignore
`new-blocks`.

With `ask`, a new tab or split opens a block chooser in the directory and on
the host the new block would start in: a filter over the block types
(terminal, agent, the New tab button's blocks, Carly, the current host's
plugin blocks). `type` filters, `key Enter` opens the selected one,
`key 1`…`key 9` the numbered one, and `key Escape` clears the filter, then
closes the chooser. The chosen block takes the chooser's place. State shows a
focused chooser's `label` as `New block`; reading the block reports kind
`chooser` with its `choices`.

New tabs and splits default to `shell`. The default agent command is `omp`;
set a deterministic command for screenshots instead of relying on an
installed agent. Changing `agent-command` does not restart existing blocks.
It requires nonempty text. `block` accepts only `shell` or `agent`,
`new-blocks` only `shell`, `agent` or `ask`; missing, extra or invalid words
fail.

These commands wait in real time for visible program panes to be at a
prompt or ended, then settle for 450 ms, with the normal 20-second timeout.
A command that keeps a program busy can therefore time out. None of this
family is restricted to desktop-only or headless-only use.

State shows the new block in `tabs[].panes`, `panes` and `focused` (including
its `label`, `running`, `prompt` and `error`). Neither the configured agent
command nor the new-block kind is exposed directly in `tern ctl state`.

## Reading agents

| Command | Does |
| --- | --- |
| `agents list` | Answers the window's agents as `agents`: the rows `cx.agents:list()` gives a plugin, whatever their session. |
| `agents get <agent>` | Answers one agent's row as `agent`, along with `wait` facts about its queued prompt and last reply. |
| `agents transcript <agent> [<last>]` | Answers the last messages of the agent's conversation as `messages`: 50 unless a count is given, at most 1000. |

An agent is named by its block id as `tern ls` shows it, `@focused`, a title
or a program name; a name of several words is quoted. Naming no block, or one
that runs no agent, fails. These commands change nothing and reply at once,
their answer merged into the reply line as the
[control protocol](control.md) merges an object result:

```text
$ tern ctl agents list
{"ok":true,"agents":[{"pane":7,"state":"idle","model":null,"title":"agent",…}]}
```

A scenario run by `tern shot` can run them, but shows their answer nowhere:
they are for control clients. `tern agents` asks them of a window and prints
the answer as text or JSON.

`tern agents --all-windows` asks local windows that accept control commands,
not browser tabs. Listing and transcript reads give each window 10 seconds to
answer. `tern agents wait AGENT --timeout SECONDS` gives the whole wait,
including every window reply, 30 seconds by default; expiry exits with 124.
It keeps waiting for the same block if its title changes, and fails if the
block closes. If the agent has a queued chat prompt, an idle snapshot with
the previous reply does not finish the wait. If Tern reports an old daemon,
run **Restart session daemon** from the command palette.

## Agent teams from a shell

The Agent team button starts a lead, one or two builders and a reviewer on one
goal. The lead's chat opens in a new tab with the team's room beside it, the
others share a tab of their own right after it, out of your way. The agents work
through one task list with `tern team`, run from their own shells; you read it
from any block with a bare `tern team`.

An agent can start a team too, and leads it: turn on **Team** in the **+** menu
of an ACP chat's composer and it knows it may. The team's room opens beside its
chat, with the lead alone in it. It looks into the work first, then proposes the
tasks together with who does them, up to six members beside itself. You approve
both at once, and only then do their blocks open, in a tab after the lead's.

`tern team agents` tells the lead what each installed agent is good at (Codex and
Antigravity make images, Claude doesn't) and which models and efforts it offers;
one that never had a chat is asked for them, which takes a few seconds. A member
runs `AGENT[:MODEL[:EFFORT]]`; a model may be a part of its name, as long as only
one matches. `--part` says what it is there for; the one that checks every task
is `reviewer`, and a team has exactly one.

```text
tern team agents                                       who can join, and what each is good at
tern team start "GOAL"                                 start a team and lead it
tern team                                              the members and tasks
tern team member Scout --part researcher --as agy:gemini-helium:low "WHY"   propose a member (lead)
tern team member Reviewer --part reviewer --as claude:opus:high "WHY"
tern team add --to Scout --files "src/a.rs,src/b/" "TEXT"   propose a task (lead)
tern team ready                                        hand the plan to you (lead)
tern team drop 1 "TEXT" | tern team drop Scout "TEXT"  take back what you did not approve yet (lead)
tern team take 1 --files "src/c.rs" "TEXT"             the task has to change this too (its builder)
tern team done 1 "TEXT"                                finished, review it (builder)
tern team pass 1 "TEXT" | tern team reject 1 "TEXT"    the review (reviewer)
tern team committed 1 COMMIT                           which commit it went into (lead)
tern team block 1 "TEXT"                               it needs you
tern team resume                                       the paused team goes on, as you told it (lead)
tern team resume 1 "TEXT"                              so does a stuck task, with what you said (lead)
tern team check 1 -- cargo test -p app                 run a check and keep how it came out
tern team note 1 decided "TEXT"                        for whoever goes on with it (or: failed, next)
tern team advise 1 "TEXT"                              while you are away: what to do about a stuck task (reviewer)
tern team go 1 "TEXT" | tern team skip 1 "TEXT"        while you are away: go on, or leave it for you (lead)
tern team send Builder "TEXT"                          a message to a member
tern team send User "TEXT"                             a message to you
```

The agents work as in any other chat, with their own subagents and workflows. The
lead may take a task itself (`--to Lead`), which is checked like the others. A
builder that has to change a file the plan doesn't name says so with `tern team
take`; if another task works on that file, the two settle it first, and it runs
the command again with `--agreed`. When a builder runs `tern team add` or `tern
team member`, the lead hears of it and decides what goes in the plan. In a git
repository the lead commits each task once it passed the review, only what that
task changed, and never pushes; your project's own rules come first.

In the team's room the members sit at their desks along the top, each with what
it does now and the model it runs; the one at work types, letters fly from one
to the other, and a click goes to its block. Below are what they told each
other, as a chat, and the tasks. What you write there goes to the lead, which
answers in the same chat. Once the plan is ready, the room lists it by who does
what, over the **Approve plan** button: each new member with what it is there for,
the agent, model and effort it runs and why, and its tasks; click a task to read
all of it and where its files are. Take out a member's last task and it doesn't
join. Only that button starts the work, not a word to the lead. A task
that is stuck says what it needs: type your answer in its row, and it goes on.

Agents that write each other 120 messages without finishing a task have the lead
look into it; after as many again the team pauses. It goes on when you press
**Resume**, approve a plan, answer a stuck task or tell the lead so, in the room
or in its own chat. The lead can only do that after you wrote to it.

The room is a block like any other: move it, zoom it or close it, the team goes
on. While it is out of sight and the team waits for you, a card stays at the top
right until you see to it: a plan is approved right there, and a task that is
stuck goes on with the answer you type. A toast and a dot on the button tell you
that someone wrote to you. All of them lead back to the room, opened again if
you closed it. It keeps the result of a team that ended until you close it or
the same lead starts another team.

Several teams can work at once, each with its own room and tab; an agent works in
one team at a time. A ring after the name of a lead's tab shows how much of its
team's work is done. The button then says how many teams there are and lists
them, those that wait for you first, with **Approve plan** beside a plan that is
ready. A bare `tern team` in a block outside every team shows all that are at
work.

A TEXT of `-` is read from standard input. Nothing starts before you approve
the plan, tasks and members the lead adds later included. Tasks that name the same file
never run at once. An agent hears a message between its turns, with its
sender's name and a note that it is not from you. A task sent back three
times, one whose builder ends its turn twice without reporting, and one whose
agent quit wait for you; so does the whole team after 120 messages without a
task getting done. A team that paused says why in the room; the lead still
answers what you write there, and **Resume** lets the others go on.

Tern keeps the work of every team as it goes, so each goes on by itself, its
room beside the lead, after Tern was closed or the computer restarted: each
agent takes its chat up again and hears what it has open and which files
changed. One whose chat is lost reads all there is about its task instead: what
was decided, what did not work, what came next and the last five checks. An
agent that crashes is started again once; if it crashes again before its task
gets on, the task waits for you. So does the team when Tern cannot tell whether
an agent got its last message. A team you stopped, or whose window you closed
for good, never starts again.

`tern team check` runs its command as it is, without a shell, prints what it
prints and exits as it does. The names of Google Colab machines the agents
start for a task begin with a mark of the team and the task, so that whoever
goes on with it finds them.

## Problems agents found

An agent that comes across an error outside its task can keep it on the
project's list instead of dropping it. While the project of the focused block
has open problems, a button in the tab bar shows their number; its panel tells
what is wrong and where, and starts an agent on one or on all of them. The
palette opens it too. `tern problem` works on the same list, the one of the
project the current folder is in:

```text
tern problem                                           the open problems (--all: the fixed ones too)
tern problem add --at src/a.rs:12 --note "TEXT" "TITLE"   keep one (--warning: it works, but not as it should)
tern problem fixed 3 "TEXT"                            mark one fixed, and say how
```

The same title at the same place counts as one problem seen again. The list is
kept in Tern, not in the project.

## Parking blocks from a shell

`tern park BLOCK` parks a block as Park pane does: it leaves its tab, its
program keeps running, and its card waits among its session's parked panes.
`tern unpark BLOCK [SESSION]` brings a parked block back in a new last tab of
SESSION, else of the session it was parked from, and the window shows it
there; `--no-focus` leaves the tab the window shows and its focus as they
are, for a script that moves a block where someone else will look at it.

```text
$ tern park nvim
$ tern unpark nvim work --no-focus --json
{"block":7}
```

BLOCK is named as for every `tern` command (an id, `@focused`, a title, a
program name, `SESSION/BLOCK`), parked blocks included; SESSION by id or
name. Parking lives in the window, so both commands hand
[`park block` and `park unpark`](terminal.md) to the window on this machine
that shows the sessions, as `tern ctl` does, and fail with its reason: a block
parked already, one that has its tab to itself, a block that is not parked.
With no such window they fail at once.

## Examples

Create sessions and filter the switcher, as in the sessions golden:

```text
ready
session rename "tern"
tab new
session new "website"
tab new
tab new
session new
run "printf 'deploying…\\n'"
session switch "website"
shot sessions-tabs
sessions "web"
shot sessions-filter
```

Open shell and agent blocks with the deterministic command used by the
blocks golden:

```text
ready
agent-command "printf '\\033[1m✻ Agent\\033[0m ready in %s\\n\\n> ' \"$PWD\"; sleep 600"
block shell
block agent
ready
shot blocks
```

## See also

- [Terminal and Panes](terminal.md): tabs, splits and prompt waits.
- [Tabs and Navigation](navigation.md): displaying and navigating session tabs.
- [Harness Commands](harness.md): answering dialogs and taking screenshots.
- [Scripts](index.md): syntax, timing and control endpoints.
- [Debugging](../guides/debugging.md): driving a window from a script.
