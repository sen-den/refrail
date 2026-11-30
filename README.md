# refrail

A lightweight git viewer for Windows, macOS and Linux, in the spirit of the JetBrains Git log, for people whose code is written by AI agents.

- Point it at one or more folders; it finds every repository and worktree in them.
- Shows how many commits landed on origin since you last opened each repository.
- A JetBrains-style commit graph, activity stats, and unified diffs.
- A few team operations (review finalize, rebase onto dev, branch cleanup) that only ever move refs and never touch your working trees.

Status: phase 1 of 9, the git core: repository discovery, a live ref watcher and the graph layout, with a repo list in the app. See [docs/PLAN.md](docs/PLAN.md) for the requirements and phases.

## Development

Prerequisites: Node.js 20+, Rust (stable, via rustup), git 2.44+, and the [Tauri prerequisites](https://tauri.app/start/prerequisites/) for your OS.

```
npm install
npm run tauri dev
```
