---
description: "Senses: small readings that deliver what an agent perceives into its inbox, through MindIO, part of lwirth-agentics (`~/dev/agentics`). Use when working on a sense or adding one."
---

# senses

Each is its own small piece, built for Luis's own setup.
The domain senses.sh is Luis's, unused for now.

- A sense is a reading of MindIO (`~/dev/agentics/mindio`): a command its take runs at each step, listed in `mindio/readings` of the user's config directory, which does nothing without `MINDIO`; no harness knows a sense.
  It delivers through the crate `mindio`, without its command line, as `kind=reading`, which wakes no agent unless the agent's waking rules say so.
- A sense follows MindIO's rule for readings: it reports a change, not a clock, delivers only as a reading crosses a mark, and keeps its state, such as the mark told last, in a file of the agent's IO named after it.
- Each sense is a crate of the workspace, its command named after what it senses.

## Senses

- `clock`: the date and time, once 15 minutes have passed since it last told them, as MindIO's `AGENTS.md` says.
- `subscription-usage`: the usage windows of the user's subscriptions, each named `<access>/<window>` as model-subs named them (such as `claude-main-sub/5-hour`), told by the tenth as each crosses one, either way.
  - Its arguments say which access is read where (dothome's `agents/default.nix` gives them); it asks every source at once, at most every five minutes, and a source that fails is reported without forgetting what it told last.
  - Each source is an official client's own login, only read, never stored or logged, through what that client itself reads its usage from; nothing is spoofed or probed ("lieber keine tricks", Luis, 2026-12-14).
  - Claude: a login of Claude Code, found by its account (`oauthAccount.emailAddress` of `.claude.json`) among the config directories given, its token read from the macOS keychain or `.credentials.json`; asked from the endpoint Claude Code shows `/usage` from, `api.anthropic.com/api/oauth/usage`, undocumented. A setup-token is refused there (it lacks the scope `user:profile`), so each machine keeps a `/login` per Claude subscription. Nothing renews an idle login's token (`claude auth status` doesn't), so where one has expired the sense has Claude Code renew it by showing `/usage` in print mode, which takes no turn and costs nothing (tested 2026-12-14).
  - Codex: its app server, `codex app-server`, asked `account/rateLimits/read` over stdio as the Codex app asks it; Codex renews its own login.
  - Antigravity: `agy usage --json`, the CLI's own quota, per group of models.
- `agent-statuses`: the statuses of the other agents of the machine and of its peers' agents, asked at most every five minutes, told as they change; its first look tells them all, and how to set one's own (MindIO's "Status").
