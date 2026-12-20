# refrail

A lightweight cross-platform git viewer in the spirit of the JetBrains Git log, for a team whose code is written by AI agents. Requirements, phases and decisions live in [docs/PLAN.md](docs/PLAN.md); read it before starting a phase, and update it in the same commit when a decision changes or a phase is done.

## Invariants (never break these)

1. **Refs only.** refrail never writes the working tree or the index of a user checkout: no `checkout`, `switch`, `reset`, `rebase`, `merge`, `pull`, `stash`, `commit`, `cherry-pick`, `clean`, `restore`. Allowed writes are `fetch`, `push`, `update-ref` with an expected old value, branch and tag create/delete, and `git replay` piped into `update-ref --stdin`.
2. **A branch checked out in any worktree is never moved.** Block the operation and offer the Claude hand-off.
3. **git is spawned only through `src-tauri/src/git.rs`, and so are `gh` (asked once for its token), headless `claude -p` runs, and the terminal window a Claude hand-off opens.** It sets `GIT_TERMINAL_PROMPT=0`, `GCM_INTERACTIVE=never` and `GIT_OPTIONAL_LOCKS=0` (a `git status` must never take `index.lock` from an agent), turns askpass programs off (`GIT_ASKPASS` and `SSH_ASKPASS` removed, `SSH_ASKPASS_REQUIRE=never`), closes stdin or feeds it fixed bytes, hides the console window on Windows, applies a timeout and lets at most 4 local git processes run at once, plus at most 4 that talk to a remote (`Git::network`, used by fetch) so a slow remote never holds up the log. Background work never prompts.
4. **Every operation shows its exact git commands before running** and logs them to the Console tab.
5. **Every CI action is the author's click, confirmed.** A run, restart, cancel, approval, decline or deploy is sent only after a click and a confirmation naming the repo, the commit and (for a deploy) the target, showing the exact request; the Console logs it with the answer. Nothing CI-side runs on its own or in the background. A CI token goes only to its own host, over HTTPS (HTTP only to this machine), with no redirects.

## Commands

- `npm install` once.
- `npm run tauri dev`: run the app with hot reload.
- `npm run build`: type-check and build the UI into `dist/` (the Rust crate needs `dist/` to compile).
- `cargo test --manifest-path src-tauri/Cargo.toml` and `cargo clippy --manifest-path src-tauri/Cargo.toml -- -D warnings`.
- Read-only checks against real repos: `cargo run --release --manifest-path src-tauri/Cargo.toml --example graph_perf -- <repo>` (log, parse and layout timings), `--example lanes -- <repo> [rows] [offset]` (a stretch of the log drawn as lanes in text, to check a layout by eye), `--example discover -- <root>` (the repo tree the rail would show), `--example stats -- <repo> [more repos] [days|all]` (the Stats tab's summary cold and warm, and the branch boards, with an in-memory cache; several repos read as a project), `--example code -- <repo> [more repos]` (the Code insights: the first look, then the background blame until done; a full blame of a big repo takes minutes), `--example patterns -- <repo> [more repos] [days|all]` (the Patterns section: types, coupling, fixes, tests and rhythm, then churn, each cold and warm), `--example map -- <repo> [more repos]` (the code map: waits for the blame like `code`, then times the map and prints the tree's shape and the folder pairs changed together; `REFRAIL_MAP_DB=<file>` keeps the cache in that file, so a second run skips the blame), `--example github -- <repo> [commits] [branches...]` (open pull requests and the CI of the trunk's newest commits, or of the branches named, read from GitHub with your token), `--example ci_log -- <check page> [job id]` (one check's log as the app reads it: a GitHub Actions job with your GitHub token, or a Woodpecker pipeline with the token saved in the app) and `--example claude_check -- digest <repo> <days>` or `-- review <repo> <branch>` (the app's digest and review through your own Claude Code; read only for the repo, but it spends Claude usage).
- `REFRAIL_ROOTS` (a PATH-style list) overrides the hard-coded root folders (`C:\dev` on Windows, `~/dev` elsewhere).
- `REFRAIL_FETCH_MINUTES` sets the background fetch period (default 10, `0` turns it off); `REFRAIL_DATA` puts the SQLite store (`refrail.db`) in another folder than the app data directory. Together with `REFRAIL_ROOTS` they let a check run on throwaway repos with a local bare origin without touching your own unread state.
- GitHub: `GH_TOKEN` overrides the token, `REFRAIL_GITHUB_API` points refrail at another GraphQL endpoint, `REFRAIL_GITHUB_REST` at another REST host (for CI logs), and `git config refrail.github owner/name` names the GitHub repo of a checkout whose origin is not on github.com. A sandbox check sets them all, so a fake server answers and no real token leaves the machine.
- Open and Show in folder: `REFRAIL_OPEN_DRY` set makes them do everything but hand the file to the system (the Console says so), so a sandbox check starts none of your apps.
- Claude Code: `REFRAIL_CLAUDE` names the program refrail runs instead of `claude`. `cargo build --release --example fake_claude` builds a stand-in that answers with canned digests and reviews and logs every call to `FAKE_CLAUDE_LOG`, so a sandbox check spends nothing.
- refrail lives in the tray: closing the window leaves it running, and only one instance runs (launching it again shows the window). Quit from the tray menu, or stop `refrail.exe`, before a release build, which needs to overwrite the exe.

## Testing rules

- Tests that run git operations create throwaway repositories with a local bare "origin" in a temp directory. Never point a test at a real repository under `C:\dev` or anywhere else.
- The graph lane layout is tested on synthetic histories built in the test itself.

## Conventions

- Commit messages follow the team's style: `feat(scope): ...`, `fix(scope): ...`, `test(scope): ...`, `docs: ...`, `chore: ...`.
- Estimates are agent hours, not human days.
- UI text is English.
