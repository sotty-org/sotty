---
name: sotty
description: "Work with other coding agents running in Sotty terminal panes: list the panes and their agents, start a new agent in a tab, send it a task, wait until it finishes or needs a person, and read what it said and did. Use when you run inside Sotty (SOTTY_PANE_ID is set) and the user asks you to hand work to another agent, check on one, or coordinate several (\"ask the Codex tab to…\", \"start a Claude in a new tab and…\", \"what is the other agent doing\")."
---

# sotty

Sotty is a terminal for coding agents. Inside a Sotty pane, the `sotty` command
lets you see and drive the agents in other panes. It works only inside Sotty:
check that `SOTTY_PANE_ID` is set before you start.

Everything goes through the agent's terminal, the same way a person would use
it: `send` pastes a message and presses Enter, `chat` reads the agent's own
conversation log, `screen` reads its screen. Nothing is installed into any
agent's settings.

## Commands

| command | what it does |
|---|---|
| `sotty session list --agents` | panes running an agent: pane id, agent, state, directory, title (`--json` for all fields) |
| `sotty run [--cwd DIR] -- <command>...` | open a new tab next to yours (it does not take focus) and run the command there once the shell is ready; prints the new pane id |
| `sotty send <pane> <text>` | send a message to the agent in that pane; returns after Enter was pressed. `sotty send <pane> -` reads the message from stdin (up to 16 KB) |
| `sotty wait <pane> --until done` | wait until that agent finishes the turn you started with `send` (also `--until blocked`, `--until idle`, `--timeout SECONDS`, default 30 minutes) |
| `sotty chat <pane> [--last N]` | the last N (default 20) entries of the agent's conversation: `user:`, `agent:`, `tool:`, `result:`, `done` lines (`--json` for full entries). Claude Code and Codex only |
| `sotty screen <pane>` | the text on that pane's screen, for any program |
| `sotty interrupt <pane>` | press Escape in that agent, which stops its current turn |

A pane argument is the full pane id or a prefix that matches only one pane.

## Handing off a task

```sh
id=$(sotty run --cwd "$PWD" -- codex)       # or: claude
sotty wait "$id" --until idle --timeout 60  # until the agent is up
sotty send "$id" "Add a regression test for the date parser, then stop."
sotty wait "$id" --until done --timeout 1800
sotty chat "$id" --last 5
```

To give work to an agent that is already open, find it with
`sotty session list --agents` and skip `run`.

## How `wait` decides

- After a `send`, only a state that began after the message counts, so the
  previous turn's `done` never ends the wait. On a pane you never sent to,
  `wait` looks at the current state.
- Exit codes: `0` reached the state; `2` the agent settled on another state
  and will not get there by itself — it became `blocked` (it asks a person
  something: the question and options are printed), `error`, `idle` (it was
  interrupted), quit, or reports no status at all; `124` timed out; `1` any
  other error.
- `--until idle` also waits while the agent has not started or reported
  yet, so it is the way to wait for a tab `run` just opened. It still exits
  2 if the agent it saw quits; an agent that never reports a state makes it
  wait until `--timeout`.
- `wait` needs the agent to report its state; Claude Code and Codex do. For
  an agent that reports nothing, waiting for `done` exits 2 with
  `no status`: check on it with `chat` or `screen` instead.

## Rules

- When `wait` exits 2 with `blocked`, tell the user what the agent is asking
  and let them answer in that pane. Never answer another agent's permission
  or question prompt yourself, and do not use `send` to get around one.
- Sotty refuses to type into your own pane, into a pane whose agent has quit,
  into an agent that is waiting on a prompt, into a pane someone is typing in
  or still has a draft in (retry later), into a pane a message is still being
  sent to, and into a pane a phone is controlling.
- Send whole, self-contained tasks. The other agent does not see your
  conversation.
- Read with `chat` before `screen`: it is shorter and has the full replies.
