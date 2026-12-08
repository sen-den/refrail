# refrail

A lightweight git viewer for Windows, macOS and Linux, in the spirit of the JetBrains Git log, for people whose code is written by AI agents.

- Point it at one or more folders; it finds every repository and worktree in them, and watches them live.
- A badge per repository counts the commits that landed on origin since you last opened it; the new ones are marked in the log.
- A JetBrains-style commit graph with filters, colored branches, highlight, collapse and hide, plus diffs of a commit, a selection or a branch, unified or side by side.
- Reads code the way an editor does, without ever editing it: syntax colors, find in diffs and in the files of any revision, a file's previous and next revision, the files git ignores beside the checked-out ones, pictures, bookmarks on commits, a command palette (Ctrl+Shift+P), and the keys on one sheet (F1).
- Team operations that only ever move refs and never touch your working trees: review finalize (fast-forwarding dev to a reviewed branch), rebase onto dev without a checkout, syncing local branches, branch cleanup. Each shows its exact git commands before it runs.
- A stats tab, for a repository or a project of several: a branch board, author activity, `time:` totals, hotspots, patterns in the history (churn, coupling, quick fixes, tests, commit types, rhythm), who wrote the code that exists, and a code map you can open, drag and replay.
- With GitHub: open pull requests, the CI column, a CI gate on finalize. With Claude Code: a digest of what you missed and a review before you finalize.
- Lives in the tray, fetches in the background, and notifies you about what matters to you.

**Install:** see [docs/INSTALL.md](docs/INSTALL.md). Requirements, decisions and phases are in [docs/PLAN.md](docs/PLAN.md).

## Development

Prerequisites: Node.js 20+, Rust (stable, via rustup), git 2.44+, and the [Tauri prerequisites](https://tauri.app/start/prerequisites/) for your OS.

```
npm install
npm run tauri dev
```

Tests, lint and the read-only checks against real repositories are listed in [CLAUDE.md](CLAUDE.md); releases in [docs/RELEASING.md](docs/RELEASING.md).

## License

[MIT](LICENSE).
