# refrail: plan

refrail is a lightweight desktop git viewer for people whose code is written and run by AI agents. It keeps the one part of a JetBrains IDE still used every day, the Git log, and drops the rest: PyCharm holds about 3 GB of RAM to serve as a git viewer.

The requirements below were settled in an elicitation session on 2026-11-30. This file is the source of truth until the code supersedes it; when a decision changes, change it here in the same commit.

## Who and why

- **Users:** the author and the KSU24 team. Windows is the daily driver; macOS and Linux builds come from CI.
- **Why not Sublime Merge or Fork:** neither has a dashboard of unread origin commits across a folder of repos, one-click team flows like review finalize, or the exact look and muscle memory of the JetBrains log.

## Invariants

1. **Refs only.** refrail never writes the working tree or the index of a user checkout, because Claude sessions work in those folders.
   - Allowed writes: `fetch`, `push`, `update-ref` with the expected old value, branch and tag create/delete, `git replay` piped into `update-ref --stdin`.
   - Never: `checkout`, `switch`, `reset`, `rebase`, `merge`, `pull`, `stash`, `commit`, `cherry-pick`, `clean`, `restore`.
2. **A branch checked out in any worktree is never moved.** Operations on it are blocked and offer "Hand off to Claude" instead. This covers rebasing your own checked-out branch and fast-forwarding a checked-out `dev` (git itself refuses the latter).
3. **Background work never prompts.** `GIT_TERMINAL_PROMPT=0`, `GCM_INTERACTIVE=never`. An auth failure marks the repo with ⚠ until a manual fetch.
4. **Every operation shows its exact git commands before it runs** and logs them in the Console tab.

## Requirements

### Repositories

- Settings hold root folders. Each is scanned to depth 3 by default, skipping `node_modules`, `.venv`, `target`, `vendor`.
- A `.git` directory is a main repo. A `.git` file is a linked worktree or a submodule, grouped under its main repo through `git rev-parse --git-common-dir`. Worktrees outside the roots (Claude's, for example) come from `git worktree list --porcelain`.
- Worktrees nest under their repo in the rail, with their checked-out branch and a dirty marker.
- A watcher on `HEAD`, `refs/` and `packed-refs` updates the view live as agents commit.

### Unread

- Opening a repo stores a snapshot of all `refs/remotes/origin/*` tips.
- The rail badge counts commits reachable from the current origin tips and not from the snapshot (`git rev-list --count <tips> --not <snapshot>`), plus new, deleted and force-pushed branches (a force-push is an old tip that is not an ancestor of the new one).
- Unseen commits carry a "new" dot in the graph until the next open.

### Fetching and notifications

- refrail lives in the tray. Closing the window destroys the webview and keeps the Rust core running.
- Background `git fetch --prune` every N minutes (default 10), 4 repos at a time.
- OS notifications by rule: `origin/dev` moved; someone else pushed to a branch you authored or have locally; someone force-pushed your branch; CI failed on your branch.

### Log: the JetBrains look

- Layout: repo rail | branch tree (HEAD, Local, Remote, Tags, favorites) | tabs `Log` / `Stats` / `Diff: <file>` | details pane (changed-files tree, message, hashes, dates, "In N branches").
- Graph: colored lanes, ref labels inside the row, own commits in bold, long edges collapsed to arrows that jump to the other end, collapse of linear branches.
- Filters: branch, user, date, paths; text and hash search with regex and case toggles.
- Multi-select and keyboard navigation.
- A CI check column from GitHub.

### Diffs (unified only)

- A file in one commit.
- Several selected commits combined. A contiguous range is `git diff A^..B`. A non-contiguous selection shows, per file, the changes of each selected commit in order.
- A branch vs `origin/dev` from their merge-base (`git diff origin/dev...branch`), as a file tree.
- A diff opens as its own tab.

### Stats

- **Branch board:** remote branches active in the last N days with tip author, last commit, ahead/behind `origin/dev`, "contains the dev tip", PR number and CI status. The finalize button lives here.
- **Author activity:** commits per author per day over 7/30/90 days, honoring `.mailmap`.
- **`time:` totals:** the team ends commit messages with a line like `time: 0.2h`. Sum it per author per week and per branch (git trailer parsing, with a body-line fallback).
- **Hotspots:** most-changed paths, lines added and removed per period.
- Computed incrementally and cached per commit in SQLite.

### Operations

- **Review finalize (strict).** After a fresh fetch, if `origin/dev` is an ancestor of the branch tip, run `git push origin <tip>:refs/heads/dev`. That push can only fast-forward, and GitHub then marks the branch's PR as merged. Otherwise the button is blocked with "behind dev by N" and a copyable message for the author. Optional gates: green CI and the Claude pre-finalize review. Afterwards refrail offers to delete the branch.
- **Rebase mine onto dev:** `git replay --onto origin/dev origin/dev..<branch>` piped into `git update-ref --stdin`, then `git push --force-with-lease=<branch>:<old tip>`. Blocked when the branch is checked out anywhere (invariant 2) or contains merge commits, which `git replay` does not handle.
- **Sync local branches:** fast-forward local branches to their upstream without a checkout (`git fetch origin b:b`). Checked-out branches are skipped and shown as "behind N".
- **Branch cleanup:** delete local and remote branches; bulk-delete branches merged into `origin/dev` after a confirmation list.
- **Create a branch or tag at a commit**, optionally pushed.
- Operations that use `git replay` need git 2.44 or newer. refrail checks the version at startup and disables them otherwise.

### GitHub

- Token from `gh auth token`, otherwise a personal access token in the OS keychain.
- GraphQL: open PRs per branch and the check rollup per commit, cached by sha once final.
- Other hosts (Azure DevOps and the rest) get no integration.

### Claude hooks

All three run the headless `claude -p` CLI in the repo with the user's own Claude Code login and a read-only tool allowlist. They are hidden when `claude` is not installed.

- **Catch-up digest** of the unseen commits when a repo is opened, cached per (repo, range).
- **Hand-off:** copy a ready prompt (repo, branch, base, range) or launch `claude` in that repo with it.
- **Pre-finalize review** of the branch vs `origin/dev`, listing risks before the button is pressed.

## Stack

- **Tauri 2:** a Rust core and a React 19 + TypeScript UI on the system webview (WebView2, WKWebView, WebKitGTK).
- **git:** the system git CLI for everything, with NUL-separated formats and `-z` paths. It uses each person's credential manager, SSH agent, config and hooks with no auth code in refrail.
- **SQLite** (rusqlite, bundled) in the app data directory: snapshots, stats cache, CI cache, digests.
- **Graph:** lane layout computed in Rust, lanes drawn on a canvas, rows as a virtualized DOM list.
- **Rejected:** Electron (150–300 MB idle, the problem refrail exists to escape), egui/iced (every JetBrains widget and the diff hand-built), Wails (no gain over Tauri), libgit2 (its own auth stack instead of the user's).

## Architecture

```
src-tauri/src/
  git.rs       the only place git is spawned: no prompts, no console window, timeouts
  discovery    roots -> repos + worktrees
  watch        HEAD / refs / packed-refs watcher
  graph        log stream -> lanes -> visible rows
  unread       snapshots, counts, force-push detection
  schedule     background fetch, notification rules
  ops          preflight -> planned commands -> run -> Console log
  github       PRs, checks
  claude       claude -p runner
  store        SQLite
src/           React: rail, branch tree, log, details, tabs, console
```

## Phases

Estimates are agent hours: the code is written by an agent from a prompt.

| # | Phase | Agent hours | Milestone |
|---|---|---|---|
| 0 | Scaffold, CI for three OSes, CLAUDE.md, this plan | 1–2 | |
| 1 | Git core: discovery and worktree grouping, watcher, runner with timeouts and 4-way parallelism, log stream, lane layout with tests on synthetic repos | 3–4 | |
| 2 | Log view: rail, branch tree, canvas graph, labels, bold own commits, long-edge arrows, filters, multi-select, details, keyboard. Ends with a side-by-side check against the JetBrains log on ksu24.front-new | 5–7 | |
| 3 | Diffs: commit file, combined multi-commit, branch vs `origin/dev` | 2–3 | **M1: PyCharm no longer needed for reading** |
| 4 | Unread snapshots, tray, background fetch, notifications | 3–4 | |
| 5 | Operations framework and the five operations, tested against throwaway repos with a local bare origin | 3–4 | **M2: daily driver** |
| 6 | Stats: branch board, author activity, `time:` totals, hotspots | 3 | |
| 7 | GitHub: token discovery, PRs, check column, CI gate on finalize | 2–3 | |
| 8 | Claude hooks: digest, hand-off, pre-finalize review | 2 | **M3: dashboard** |
| 9 | Team release: updater keys, release workflow, install notes, first team build | 2 | **M4: team** |

Total: about 26–34 agent hours. Phases 6, 7 and 8 do not depend on each other once phase 5 lands, so they can run as parallel sessions.

### Progress

- [x] Phase 0: scaffold, CI workflows, CLAUDE.md, this plan.

## Targets

- The `django` repo (51.6k commits) draws its first graph screen in under 1 s and scrolls smoothly.
- Under 150 MB of RAM with the window open, under 40 MB in the tray.
- A background fetch of 24 repos finishes in under 30 s.

## Risks

- **Graph fidelity.** JetBrains lane colors and long-edge arrows are the hardest part; phase 2 ends with a side-by-side comparison.
- **Expired credentials in background fetch** must fail quietly (invariant 3) and show on the repo, never pop a dialog.
- **`git replay`** is still marked experimental and does not replay merge commits; such branches get "rebase manually".
- **Teammates' git versions:** 2.44+ is needed for the replay operations.
- **Unsigned builds:** each teammate clicks through one OS prompt on first launch (SmartScreen "Run anyway", macOS "Open anyway"). Tauri's updater signs updates with its own keys, so auto-update works without paid OS code signing.

## Before the first public push

- Pick a license.
- Decide whether CI should also run on pull requests from forks.
