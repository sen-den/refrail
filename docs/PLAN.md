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
5. **Every CI action is the author's click, confirmed** (since phase 55). A run, restart, cancel, approval, decline or deploy happens only from a click and a confirmation that names the repo, the commit and, for a deploy, the target. Nothing runs on its own, on a schedule or in the background. The confirmation shows the exact request, and the Console logs it with the server's answer. The token goes only to its own host, over HTTPS (plain HTTP only to this machine), and never follows a redirect.

## Requirements

### Repositories

- Settings hold root folders. Each is scanned to depth 3 by default, skipping `node_modules`, `.venv`, `target`, `vendor`.
- A `.git` directory is a main repo. A `.git` file is a linked worktree or a submodule, grouped under its main repo through `git rev-parse --git-common-dir`. Worktrees outside the roots (Claude's, for example) come from `git worktree list --porcelain`.
- Worktrees nest under their repo in the rail, with their checked-out branch and a dirty marker. The rail shows the scan first and fills the dirty markers in per repo, because `git status` is most of the scan time (`C:\dev`: 0.4 s without it, 0.9–1.9 s with it).
- git runs with `GIT_OPTIONAL_LOCKS=0`, so a background `git status` never takes `index.lock` from an agent working in the same checkout.
- A watcher on `HEAD`, `refs/` and `packed-refs` updates the view live as agents commit. One recursive watcher per shared git directory covers every worktree's `HEAD` (`worktrees/<name>/HEAD`); events are debounced (250 ms quiet, 1 s at most).
- A repo can be hidden (phase 12): "Hide" in its menu in the rail. It leaves the list for "Hidden (N)" at the bottom, which unfolds to the hidden repos, each with "Unhide"; a click on one still opens it. A hidden repo is not fetched (in the background or by ⇣), its unread count is not read, it never notifies, the tray's count leaves it out, and its dirty marker is not kept up to date. Kept in the store (`repo_pref`, key `hidden`). Shown again, it is counted at once, and what moved on its origin meanwhile shows on the badge without a notification.

### Go to anything (Ctrl+K)

- Since phase 34 Ctrl+K anywhere opens a box near the top that finds as you type. The K key works on any keyboard layout, and Ctrl+K again selects the query.
  - Repos (not the hidden ones) and projects: a pick opens them.
  - The open repo's branches, remote branches and tags: a pick selects the tip in its Log.
  - A commit by the start of its id, 4 characters at least, read with `commit_details` once typing rests (80 ms): a pick selects it in the Log. A start that more than one object shares asks for more of it.
  - The files of the open repo's HEAD: a pick opens the file's History from HEAD. `repo_files` lists HEAD's tree with `git ls-tree -r -z --full-tree`, leaves submodules out, and keeps the last 8 trees' paths by tree id; at most 200,000 paths.
  - With a project's Stats open, a branch, commit or file opens its repo first, as Stats' own links do.
- **Matching.** The query's letters in order anywhere in the name, case ignored (Cyrillic too), spaces in the query ignored. A letter scores higher in a run, at the start of a name, a folder or a word (a camelCase hump too), and within a path's last part; of two equal matches the earlier and shorter wins. Recent picks (the last 20, kept in the window's local storage) come first, then the rest by score. At most 50 are shown, with how many matched in all.
- ↑↓ and PageUp/PageDown move, Enter opens, and Esc or a click outside closes and gives the focus back to where it was. A repo's row shows its folder under its root when that is not its name; a branch's says where it is checked out.

### Unread

- Opening a repo stores a snapshot of all `refs/remotes/origin/*` tips.
- The rail badge counts commits reachable from the current origin tips and not from the snapshot (`git rev-list --count <tips> --not <snapshot>`), plus new, deleted and force-pushed branches (a force-push is an old tip that is not an ancestor of the new one).
- Unseen commits carry a "new" dot in the graph until the next open.
- How phase 4 settled it:
  - Snapshots live in the SQLite store (`snapshot`, `snapshot_tip`). A repo seen for the first time gets a snapshot of its current tips, so its badge starts at zero and counts what arrives from then on.
  - "Opening" is choosing the repo in the rail, the window coming back on it, or clicking it again. "Mark as read" in the rail's context menu takes a snapshot without opening.
  - The open repo's "new" commits are `git rev-list <origin tips> --not <previous snapshot>`. Commits fetched while it is open get their dot at once and count on its badge until the next open.
  - The tips and snapshot go to `rev-list --stdin --ignore-missing`: a team repo has hundreds of branches (Windows allows 32 K characters of command line), and a snapshot tip pruned after a force-push is skipped instead of failing the count.
  - The badge shows the commit count. When only branches changed it shows `⎇N` in outline. Its tooltip names the created, deleted and force-pushed branches.

### Fetching and notifications

- refrail lives in the tray. Closing the window destroys the webview and keeps the Rust core running.
- Background `git fetch --prune` every N minutes (default 10), 4 repos at a time. Phase 1 has one app-wide limit of 4 git processes; background fetch gets its own limiter so a slow remote never holds up the log.
- OS notifications by rule: `origin/dev` moved; someone else pushed to a branch you authored or have locally; someone force-pushed your branch; CI failed on your branch.
- How phase 4 settled it:
  - **Tray.** The menu has Open refrail, Fetch all repos now and Quit; a left click opens the window. Only one refrail runs, so launching it again brings its window back. Closing the window also drops the laid-out graphs; what stays is the watcher, the counts and the schedule.
  - **Fetch.**
    - The command is `git fetch --prune origin`, naming origin: a bare `git fetch` follows the current branch's upstream remote, and unread counts only origin. A repo without an `origin` remote is skipped and says so.
    - Rounds: the first runs 10 s after the scan, then every 10 minutes (`REFRAIL_FETCH_MINUTES`).
    - Limits: at most 4 fetches at once, under git.rs's network limiter (`Git::network`, 120 s timeout), apart from the 4 local processes.
    - By hand: the rail's ⇣ fetches every repo but the hidden ones, right-click → Fetch now fetches one, or the tray menu.
  - **Sign-in failures.**
    - What counts as one: git's or Git Credential Manager's own words ("Authentication failed", "could not read Username", "terminal prompts disabled", "Permission denied (publickey)", 401/403, "Repository not found").
    - What happens: the repo gets a red ⚠ with git's message and is paused. Background rounds skip it until a fetch started by hand succeeds, and the pause survives restarts, since it is kept in SQLite. Other failures, such as no network, get an amber ⚠ and are tried again in the next round.
    - No dialog, ever: git.rs removes `GIT_ASKPASS` and `SSH_ASKPASS` and sets `SSH_ASKPASS_REQUIRE=never` on top of the no-prompt variables.
  - **Notifications.**
    - When they fire: after any ref move (a fetch, the watcher), the origin tips are compared with the previous read. Each repo gets one notification of at most 4 lines.
    - The trunk is the first of `dev`, `main`, `master` that origin has. "Someone else" is judged by author for pushes and by the new tip's committer for force-pushes, `.mailmap` applied, against the "me" identity.
    - "A branch you authored" means you wrote a commit of its old tip that the trunk does not have; "have locally" means a local branch of that name, or one tracking it.
    - Limits: only moves seen while refrail runs notify; what moved before it started shows on the badges. The CI rule came with phase 7 (see GitHub).
    - On Windows an unbundled build's toasts come under PowerShell's app id, because tauri-plugin-notification uses the app's identifier only for an installed app.
  - **Console tab.** It lists every fetch with git's output (background ones marked), the notifications sent, and each round's summary. The last 500 lines are kept in memory.

### Log: the JetBrains look

- Layout: repo rail | branch tree (HEAD, Local, Remote, Tags, favorites) | tabs `Log` / `Stats` / `Diff: <file>` | details pane (changed-files tree, message, hashes, dates, "In N branches").
- Graph: colored lanes, ref labels inside the row, own commits in bold, long edges collapsed to arrows that jump to the other end, collapse of linear branches.
- The lane layout follows the JetBrains log (`graph/layout.rs` explains it): a layout index from a first-parent-first walk of the heads in branch order, lanes by sorting each row's elements on that index, nothing carried between rows.
  - Since phase 59 the trunk is a straight line in lane 0: the first-parent lines of `master`, `main`, `dev` (each `origin/` before the local one; the list is hard-coded until a settings screen) are laid out before anything else, whether or not a branch grows from their tip. Lane 0 stays empty above the trunk's topmost commit, and an edge between two trunk commits is never cut. Then come the heads: local branches, remote branches, tags, by name.
  - A branch's color is `13 * name.hashCode()` as in JetBrains, except that the remote prefix is dropped, so `feature` and `origin/feature` share a color and a lane keeps it across fetches.
  - Long edges use the JetBrains rule: when over 10% of the edges in the first 20,000 rows span 30+ rows, edges of 30+ rows keep one row at each end; otherwise only edges of 1,000+ rows are cut, keeping 250 rows at each end.
  - The log is `git log --all --topo-order`, which includes every worktree's HEAD, minus `refs/stash`, notes, prefetch, filter-branch backups, replace and bisect refs.
  - Rows are 20 px with 14 px lanes and 3.6 px dots: the JetBrains 22/16/4 px scaled to the row. The HEAD commit is a ringed dot (`HeadNodePainter`). Rows HEAD reaches get the "current branch" tint (`#1d2335` in the reference), the selection is `#2b4372`.
  - Lane colors: phases 2–9 mapped the color id onto a 12-color palette matched by eye to the reference (JetBrains' palette class was not found in intellij-community). Phase 10 turned each id into its own hue, with `dev`, `main` and `master` fixed; see "From daily use after M2", item 4.
  - Ref labels sit at the right end of the subject, a local branch and its remote copies on one commit grouped as `origin & dev`; more than three groups fold into `+N`. They stand in the branch tree's order after the deploy targets: the current branch, origin's `master`, `main`, `dev`, the local ones, favorites, your own, the newest, then tags, so `+N` hides the least important (2026-12-28; before, local branches came first and could push `origin/dev` into `+N`). A local `master`, `main` or `dev` with commits origin's lacks is highlighted with their count (`dev ↑2`), here and under "In N branches"; one that is only behind is not.
  - Author names and emails go through `.mailmap` (`%aN`/`%aE`). "Me" is `user.name`/`user.email` plus what `git check-mailmap` maps them to; those authors are bold.
- Filters: branch, user, date, paths; text and hash search with regex and case toggles.
  - Branches and paths go to the graph's own `git log` (`--parents`, so git rewrites parents past commits that miss the paths). Users, dates and text are matched by a second `git log --format=%H` over the same refs and paths, and the view is narrowed in Rust: git leaves the parents of `--author`/`--grep` results dangling (measured on ksu24.front-new: 18 of 40), so each shown commit links to its nearest shown ancestors by a dotted edge. A hex text of 4+ digits also matches commit ids.
  - **Searching the code** since phase 26: a mode button in the search box, after the regex and case toggles, looks for the text in the messages ("Msg", as above), in text added or removed ("±", `git log -S`: commits that change how many times it appears, so a moved line is not one), or in changed lines ("Δ", `git log -G`: commits with an added or removed line matching). Regex on adds `--pickaxe-regex` to `-S`; `-G` always takes a regex, so a plain text is escaped into one. Match case off reaches both. A hex text is not a commit id in these modes.
  - It runs in the same matching pass, read as a stream: the toolbar counts "searching: 12 found, 8 s" while git reads every commit's diff (`SLOW`, 3 minutes, at most). Changing or clearing the search stops git (`graph_cancel`, which sets the cancel flag `Git::cancel_on` watches every 100 ms).
  - "Collapse linear branches" hides the middle of every linear run (one parent, one child, no ref, not HEAD) and joins its ends by a dotted edge; clicking a dotted edge expands all of them (JetBrains expands one fragment).
  - The app keeps up to 4 laid-out views (the full history and filtered ones) keyed by repo and filter; a `repo-changed` event drops all views of that repo and the open one reloads, keeping the selection and the top row by commit id.
- Branch tree: since phase 10 a click highlights the branch's commits and shows its tip, and a double-click filters the log to it (JetBrains checks out on double-click; refrail never does). The panel starts folded into a strip. Favorites are kept in the webview's local storage per repo; `master`, `main`, `dev` and their `origin/` copies start starred.
- Details: the changed files of the selection as one tree (up to 100 commits, folded oldest first, merges against their first parent, single-folder chains compacted as `src\shared\components`), messages of up to 10 commits, and "In N branches" for up to 3. Since phase 58 the tree has a summary line ("3 commits · 484 files +12,345 −6,789") and each file and folder its own `+added −removed`, counted as the Diff tab of the same selection shows it.
- Multi-select and keyboard navigation.
- A CI check column from GitHub. Phase 2 leaves a 24 px empty column for it.

### Diffs

- A file in one commit.
- Several selected commits combined. A contiguous range is `git diff A^..B`. A non-contiguous selection shows, per file, the changes of each selected commit in order.
- A branch vs `origin/dev` from their merge-base (`git diff origin/dev...branch`), as a file tree.
- Any two branches, tags or commits since phase 21 ("From use after phase 19"):
  - "Compare with…" in a branch's menu picks the other side from the branches and tags in the branch tree's order, or a commit id typed in; the one picked is the left side. "Compare these two" in the row menu of two selected commits puts the older on the left.
  - A comparison is either "Since they parted" (`git diff A...B`, the right side's changes since it left the left) or "All differences" (`git diff A B`, the two trees as they are). The picker remembers the last choice; the tab switches between them, and ⇄ swaps the sides, keeping the open file when the new list has it.
  - Blame of "All differences" reads each side at its own revision.
- A diff opens as its own tab.
  - Opened by double-clicking a file in the details pane (the log's selection) or from a branch's context menu ("Compare with origin/dev"; `origin/main` or `origin/master` when the repo has no `origin/dev`). The same comparison reuses its tab, up to 10 stay open, switching repos closes them, and an active diff tab takes the details column.
  - "Contiguous" means the selection is one first-parent chain (each commit's first parent is the next selected one); a chain from a root commit is diffed against the empty tree. Otherwise `git log --no-walk -p -- <file>` gives each selected commit's own change, oldest first; commits that miss the file have no section.
  - Merges are diffed against their first parent. External diff tools and textconv are off (`--no-ext-diff --no-textconv`), so a diff never starts another program. Phases 3–16 marked the changed middle of edited lines paired in a hunk (common prefix and suffix); since phase 17 the changed words are marked (see below).
  - Long diffs draw 4,000 lines and offer the rest; hunks off screen skip layout (`content-visibility`); a patch is cut at 50,000 lines.
- Two viewers since phase 17 ("From use after v0.1.3", item 1), switched above the diff and remembered:
  - **Unified**, as before.
  - **Side-by-side**, as PyCharm's (`src/diff/SideBySide.tsx`). The old file on the left and the new one on the right, each pane scrolling on its own. The pane you scroll leads and the other follows: the point at the same share of each viewport (its top edge at the top of the file, its bottom edge at the end) is kept at the same place of the file, moving through a change at the same pace on both sides. A canvas between the panes draws both line numbers and the bands joining each change to its other side: blue for a changed block, green for an added one, grey for a removed one, with a line on the side that has nothing. Rows have one height, so only the rows in view are drawn and a file of any length scrolls the same.
  - **Collapse unchanged.** git gives the whole file as context (`--unified=1000000`) or three lines around each change. Unified starts folded, side-by-side with the whole file; each keeps its own choice. Side-by-side shows a fold as "⋯ 12 unchanged lines" with the hunk's function or class, and a click on it shows the whole file.
  - **Whitespace:** not ignored, ignored (`-w`), or ignored with empty lines (`-w --ignore-blank-lines`). git still prints an empty line's change inside a hunk, so with the whole file an added empty line shows whenever the file has another change.
  - **Changed words.** A changed block's removed lines and added lines are split into words, runs of spaces and single signs, and what is outside their longest common sequence is marked, as PyCharm's "Highlight words". A block whose sides keep under 30% of their text is a rewrite and is not marked; a block of over 250,000 word pairs falls back to marking each line pair's middle.
  - **Changes:** their number in the header, and F7 or Shift+F7 (or ‹ ›) to the next or previous one, a third of the way down the view.
  - **A selection with gaps** shows each commit's own change one after another, as in the unified viewer. Before each commit's header, hatched empty rows on the shorter side bring the header level on both sides.
- **Blame** since phase 19 ("From use after phase 17", item 1): a "Blame" toggle above the diff, remembered, shows who wrote each line in both viewers (`src-tauri/src/blame.rs`, `src/diff/blame.ts`).
  - Each side is blamed at its own revision, so the lines a change removed say who wrote them. One commit or a chain: the left side at the oldest one's first parent, the right side at the newest. A branch against a base: their merge-base and the branch tip. A selection with gaps: each commit's section at its own parent and itself, up to 10 sections (past that the toggle is off and says why). A renamed file's left side is blamed under its old name; an added file has no left side, a deleted one no right side.
  - `git blame --incremental <commit> -- <path>`, with `-w` when the viewer ignores whitespace. Both sides of every section run at once, as many as `git.rs` lets run, and the diff is drawn first. A blame at a commit never changes, so the last 64 files read are kept in memory. The parser is shared with the Code insights, which sum it by author and day.
  - Each run of lines from one commit shows its day and author once, at its first line (or at the top of the view), on a warm band whose strength is the commit's rank in age among those shown. Lines of the diff's own commits are in the link color. Unified: a 150 px column before the line numbers, removed lines read from the left side's blame and the rest from the right's. Side-by-side: a 150 px column at each outer edge of the gutter, which grows by 300 px while blame is on.
  - Hovering shows the commit's subject, id, author and email, date and time, and whether it is one of the diff's own. A click selects it in the Log; Alt+click opens its own diff tab at the file as that commit named it.
- **Lines picked on their numbers** since phase 22: a click on a line number picks the line, Shift+click a range on the same side, in both viewers. A right-click on a number offers:
  - "Copy GitHub link to line 12" (or "lines 12–20"): `https://github.com/{owner}/{name}/blob/{commit}/{path}#L12-L20`, at the commit of the side the number belongs to and the path there, so a removed line links the old revision and the old name. The commits are the ones blame reads (`blame::diff_sides`). When origin has none of the side's commits (`git for-each-ref --contains`), the menu says the link opens once it is pushed. Offered only when the repo is on GitHub.
  - "Copy path:line" (`app/marks.py:12-20`) and "Copy line" or "Copy N lines" (the lines the diff holds).
- **Moved lines** since phase 23: lines removed in one place of a file and added unchanged in another are violet in both viewers instead of red and green, and carry no word marks (`src/diff/moved.ts`).
  - The first line of each run has a tag, "Moved to lines 26–37" at the old place or "Moved from lines 6–17" at the new one. A click on it goes to the other end and outlines that line for a moment; hovering any moved line says the same.
  - A run pairs when it has at least 3 lines and 20 characters that are not spaces, and appears once on each side. Lines are compared without trailing whitespace, or without any when the viewer ignores it. The longest runs pair first, each line once. A section with more than 5,000 changed lines is not searched.
  - Lines moved between files, and lines moved and then edited, are not paired: the word diff already marks an edit.
- **Pictures** since phase 23: a changed png, jpg, jpeg, gif, webp, bmp, ico or svg shows its old version on the left and its new one on the right, each on a checkerboard with its pixel dimensions and size, in both viewers (`src/diff/PictureDiff.tsx`). An added picture has only the right side, a deleted one only the left.
  - The bytes are `git cat-file blob <commit>:<path>` at the side's commit, the one blame and line links use (`picture::at_side`). They arrive as raw bytes, an ArrayBuffer in the UI. Over 10 MB a side says "Too big to show (12.0 MB)".
  - They are drawn through `<img>` from a blob URL, never inlined into the page, so an svg's scripts never run.
  - An svg is text to git: unified shows its text diff under the pictures, and side by side says its text is in the Unified viewer.
  - A diff with no text in it (pictures or other binary files only) is not blamed.
- **A file's history** since phase 24: a History tab lists the commits that changed a file up to a revision, following renames, and shows the selected one's diff of the file beside the list, in the same viewers with blame (`src-tauri/src/history.rs`, `src/diff/HistoryView.tsx`).
  - Ways in: "History" in a diff's file header (up to the diff's newest commit, or its right side), "Show history" in the details pane's right-click menu on a file (up to the newest selected commit), and "Show history" on a file's card on the code map (up to the trunk's tip). "Show in Log" stays as it was, the Log filtered to the path.
  - `git log --follow -M --name-status -z <rev> -- <path>`: each commit with its author, date, subject, status and the path the file had in it, a rename with both names. At most 5,000 commits; past them the list says older ones are not listed.
  - Each row shows the subject, then the date, the author, and the path when it differs from the file's path now. ↑ and ↓ (and Page Up/Down, Home, End) step through the list; the viewer keeps its choices and the list is read once. A double-click selects the commit in the Log.
  - The diff is the commit's own, at the file as that commit named it; a pure rename says "No changes to the content". The same file and revision opened again goes back to its tab; two tabs of one file name show their revisions.
- **Lines' history** since phase 25: lines picked on their numbers in either viewer (a click, Shift+click for a range) offer "History of this line" or "History of these lines" in their right-click menu. The History tab opens in a lines mode, named for the range ("History: marks.py:23–27"), its header saying "lines 23–27 at 5b94a7d6".
  - `git log -L <from>,<to>:<path>` at the commit of the side the lines were picked on: the left side's numbers are those of the old revision, the right side's of the new one.
  - Each commit shows only the part of its diff that touched the lines, in the same viewers with blame; ↑ and ↓ step as in a file's history, and the list with its diffs is read once.
  - At most 1,000 commits, with `SLOW` as the timeout; past them the list says older ones are not listed.
- **A worktree's changes** since phase 27: "Changes" in a linked worktree's right-click menu in the rail, and in a repo's menu for its main checkout, opens a tab ("Changes: theta-retakes (feature/retakes)") of the uncommitted changes against HEAD, staged and unstaged together, with untracked files ("untracked", green) in the list. This is how an agent's work in progress is watched; it is read only, like everything else.
  - The header names the branch, its distance from origin's trunk ("1 ahead, 1 behind origin/main") and how long ago the newest listed file changed. The sides are "HEAD" and "On disk".
  - While the tab is the open one and the window is visible, refrail asks git every 2 seconds how the worktree stands, and reads the list and the open file again only when that changed. A re-read is quiet: the diff and its blame stay on screen until the new ones arrive.
  - Blame: the left side at HEAD, the right side as on disk, its new lines "Not committed yet". History reads up to HEAD (under the old name of a staged rename); a file HEAD does not have has none.
  - The index is never written: the list comes from `git status --porcelain=v2` and the diffs from the plumbing `git diff-index -p HEAD`, which leave it alone; porcelain `git diff HEAD` rewrites it after a file is only touched, even with optional locks off. An untracked file is diffed with `git diff --no-index` against `/dev/null`, up to 2 MiB.
  - The rail's orange dot says how many entries `git status` lists ("2 uncommitted changes; right-click: Changes"); an untracked folder counts once.
- **Viewed files** since phase 28, as on GitHub: each file in a diff tab's list has a "Viewed" box at the end of its row, and the file's header has one too. A ticked file is dimmed in the list and its diff folds into a bar ("Viewed. It unticks itself when the file changes." and "Show the diff"); the list's head says "1 of 2 viewed". Ticking the shown file from its header opens the next file not viewed.
  - A tick holds the file's version: its blob id on the right side (the left side's for a deletion), or for a worktree file its size and modified time. When the list is read again with another version, the tick is gone for good.
  - Ticks are kept in the webview's storage by repo, what the tab compares as named (`compare:refs/remotes/origin/main...refs/heads/feature/retakes`, so a branch that moves keeps its ticks) and path; at most 5,000, the oldest dropped first.
  - A tab that compares branches reads its list, the open file and its blame again, quietly, whenever the repo's refs move; that is when a changed file loses its tick.

### Stats

- **Branch board:** remote branches active in the last N days with tip author, last commit, ahead/behind `origin/dev`, "contains the dev tip", PR number and CI status. The finalize button lives here.
- **Author activity:** commits per author per day over 7/30/90 days, honoring `.mailmap`; since phase 12 also 6 months, 1 year and all time, by week or month.
- **`time:` totals:** the team ends commit messages with a line like `time: 0.2h`. Sum it per author per week and per branch (git trailer parsing, with a body-line fallback).
- **Hotspots:** most-changed paths, lines added and removed per period.
- Computed incrementally and cached per commit in SQLite.
- How phase 6 settled it:
  - **Which commits.**
    - The commits counted are on origin's branches (a repo without origin uses its local branches), merges left out, authored on one of the period's days: 7, 30 or 90 days ending today, in the viewer's time zone.
    - A rebased or cherry-picked commit keeps its author, author time and subject, so copies with all three equal count once. In ksu24.back's last 90 days, 844 of the 3,219 commits on origin were such copies.
  - **Cache.**
    - Tables `stat_commit` and `stat_file` in the SQLite store, per repo and commit: the author as committed, the author time, the subject, the `time:` values as written, and each file's lines added and removed (a rename under its new path).
    - `.mailmap` and the `time:` parser are applied when the stats are read, so a change to either needs no new scan.
    - A period costs one `git rev-list`; commits not cached yet are read by `git log --numstat`, 1,000 per call, 4 calls at a time.
    - Measured on a release build, read only, 90 days: ksu24.back 1.7 s the first time and 0.3 s after; ksu24.front-new 2.8 s the first time (large translation diffs) and 0.27 s after.
  - **Authors.** Names and emails go through `.mailmap`, then authors are grouped by name, so someone committing under two emails with no `.mailmap` entry is one row. "Me" is bold, as in the log; clicking an author filters the log to them.
  - **`time:`.**
    - Read from every line of the message that starts with `time:` (any case), not only git's trailer block.
    - Forms read: `0.5h`, `1h 30m`, `90m`, a bare number (hours), `1 day` and `~0.2d` (a day counts as 8 h), a decimal comma, and `год`/`хв`. In the team repos over 180 days the forms were `Nh` (nearly all), a bare number, `N day` and `~Nd`.
    - A value that is not a duration is left out of the totals; the Time view says how many there are and lists them in a tooltip.
    - Totals: per author per week (weeks start on Monday), and per branch over the branch's own commits (at most its newest 1,000).
  - **Hotspots.** Files and folders (two levels deep) ranked by the commits that changed them, with lines added and removed and the number of authors. Lines added and removed per day are drawn on one scale. Clicking a path filters the log to it.
  - **Branch board.**
    - Rows: origin's branches whose tip was committed in the period, except `dev`, `main` and `master`.
    - Ahead and behind the trunk come from one `git for-each-ref` with `%(ahead-behind:…)` (git 2.41 and newer; older git counts per branch).
    - Order: branches with commits the trunk lacks come first, newest first. Branches the trunk already contains are folded under "Already in origin/dev".
    - Each open row's button opens the finalize plan: "Finalize" when the branch contains the trunk's tip, "Behind N" when it must be rebased first (the plan then offers the message for its author). Clicking a row shows its tip in the log.
    - PR numbers and CI status wait for phase 7.
    - **Merges** since phase 29: whether the branch merges into the trunk without conflicts. ✓, or "2 conflicts" in amber with the files in its tooltip. Only a branch both ahead and behind needs git (a branch already in the trunk, or containing its tip, is ✓ outright); those are asked after the board is drawn, "…" until then. A project's board has no such column.
    - **Since phase 60:** local branches with commits no origin branch has get rows of their own, marked "local", with Push instead of Finalize; an origin row whose local namesake has more says "+N local". "Last commit" is the tip's author date, as the log shows it (the commit date still decides the period), and CI waiting for approval shows ⏸, not ●.
  - **Layout.** The Stats tab takes the details column, as a Diff tab does. It has four views (Branches, Activity, Time, Hotspots) and a period of 7, 30 or 90 days, both remembered. Reloading after a ref moved keeps the previous view on screen, dimmed.
- How phase 12 extended the periods:
  - **Periods.** 7, 30 and 90 days, 6 months (182 days), 1 year (365 days) and all time. All time starts on the day of the first commit counted and goes through `rev-list` with no date limit.
  - **Grouping.** It follows the period's length in days:
    - up to 92 days, the Activity grid and the lines chart go by day and the Time table by week;
    - up to a year, by week (from Monday) and by month;
    - beyond, by month and by year.
    - The core sends each group's first day as a local date (`YYYY-MM-DD`), so a change of daylight saving time never shifts a label to the day before.
  - **Many authors.** The summary lists the first 100 authors by commits, plus you and anyone with a `time:` line, and sums the rest into one row ("3,251 more authors" on all of django). The Activity grid shows 30 rows and "Show N more".
  - **The board** over all time lists every origin branch, with none left out as quiet.
- How phase 13 settled projects:
  - **What a project is.** A name and repos picked by hand, kept in the store as JSON under the app-wide preferences (`projects`), in the user's order.
    - A repo belongs to one project at most; adding it to another moves it. A project keeps the ids of repos a scan does not find, and a project left with no repo goes.
    - In the rail a project is a row of its own after the pinned repos, its repos folded under it (pinned ones first). Its badge sums its repos' unread commits when folded. Hidden repos stay under "Hidden" and out of its Stats.
  - **Making one.**
    - A repo's menu has "Add to <project>" (or "Move to"), "Remove from <project>" and "New project…".
    - The dialog starts from the repo. Repos sharing its name prefix (the part before the first `.`, `-` or `_`, when two repos or more share it) are checked, unless another project has them, and the prefix is the name; the author confirms.
    - The project's own menu has Open its Stats, Fetch its repos now, Edit… (rename, repos) and Delete project.
  - **Its Stats.** The row opens the Stats tab over all its repos. The Log tab only offers its repos, since the Log stays per repo, and the branch panel and details are empty.
    - **Summary.** One read over the repos (in parallel), on one calendar from the earliest first commit for all time.
      - A person is one row across the repos, by the name each repo's `.mailmap` gives. A name's tooltip splits their commits by repo, and the Time total splits the hours.
      - Each repo has its totals (`repos`), drawn as a "By repo" table in Time. Hotspots carry their repo, in a Repo column; a click opens that repo's log filtered to the path.
      - A copy in another repo (same author, author time and subject) counts once, as within a repo.
      - A repo that cannot be read is named above the view and the rest are counted.
    - **The board.** Each repo's board in one table with a Repo column. A branch name found in several repos is named once, in a cell over its repos' rows ("in 2 repos").
      - A row shows the branch's tip in that repo's log, opening the repo; the log waits for that repo's view before it selects the commit.
      - Finalize, rebase, PRs and CI stay in each repo's own Stats.
  - **Ticket ids** were planned to be grouped across repos too. In the team's repos over a year, commit subjects hold almost none (19 in ksu24.back's 6,055), and the three found in two repos were dependency advisory ids (`PYJWT-2` and alike). So only branch names are grouped. Shared branch names are common, though: 90 between ksu24.back and the two fronts.
- How phase 14 settled the code insights (the Stats tab's **Code** section, for a repo or a project; the period does not apply):
  - **What is read.** The trunk's tip (`origin/dev`, `main` or `master`; `HEAD` without origin).
    - Its text files come from `git ls-tree -r` and `git diff --numstat` against the empty tree. Left out: binary files, symlinks, submodules, lock files, minified files and source maps, and anything under a `vendor`, `vendored`, `third_party` or `node_modules` folder.
    - Each file is read by `git blame --incremental -w <tip> -- <file>`, so a whitespace-only reformat takes no lines. It is cached per (path, blob) as lines per author and day (`blame_day`, schema 8; phases 14–16 kept the month in `blame_file`), and `.mailmap` is applied when read.
  - **In the background.** Measured on the team's repos (read only, 4 at a time): a full blame takes about 7 minutes for ksu24.back (12,511 files, 2.1 M lines), 2 for ksu24.front-new, 5 for django.
    - So the first look returns at once with what the cache holds, and a job reads the rest, the growth months first, then the files.
    - It runs 2 at a time, leaving the app's other 2 git processes to the log. A newer tip stops an older job; a file that fails is not tried again for that tip.
    - The Code view asks again every 3 s while a repo is being read and says how far it got; the Console logs each job's start and end.
  - **Survival.**
    - Lines alive per author, against the lines the trunk's own commits by them added ("written", from the Stats cache of `git rev-list --no-merges <tip>`), and their last commit on the trunk.
    - The lines alive by the quarter they were written, each quarter's tooltip giving what it wrote and the share still alive.
    - The first 60 authors by lines are listed, the rest summed.
  - **Ownership.**
    - Folders two levels deep, the 40 with the most lines: their three biggest holders, their bus factor (the fewest people holding over half), and the main owner's last commit on the trunk.
    - A folder is at risk when its main owner holds half or more and has not committed on the trunk for 90 days. The repo's own bus factor leads the view. A click filters the log to the folder.
  - **Growth.**
    - The trunk's first-parent snapshot at the end of each month, from its first month.
    - Each step between two snapshots is a `git diff --numstat --no-renames`, cached per (base, head) in `growth_step`, so a moved file leaves its old folder as it enters the new one.
    - Lines by language (by extension) or by top folder, a stacked area chart of the biggest seven and "N more". Colors: slots 1–7 of the dataviz reference palette, its dark or light steps with the theme (phase 18), validated on each preset's background.
  - **A project** adds its repos up: a person across repos by their mailmapped name, folders with their repo, growth summed over the repos' months.
- How phase 15 settled the history insights (the Stats tab's **Patterns** section, for a repo or a project, over the chosen period; its charts go by week up to a year and by month beyond):
  - **What is read.** The period's commits as Activity counts them (origin's branches, merges left out, a copy counted once).
    - Five views come from the stats cache. It gained each commit's author time zone and the commit a revert names ("This reverts commit …"), so the cache was dropped once and read again (schema 7).
    - Churn needs the lines themselves: `git log -p --unified=0 --ignore-all-space` per 200 commits, 4 at a time, cached per commit in `stat_lines` as a hash of each line added and removed per file. Lock, minified and vendor files are kept out by pathspec.
    - Measured on ksu24.back (read only): 90 days, 2,181 commits, took 2.0 s cold and 0.6 s warm for the five views, 2.1 s and 0.7 s for churn. All time, 19,382 commits, took 3.1 s and 0.8 s, and 6.3 s and 1.0 s.
  - **Churn.** Of the lines added in the period, the ones removed or rewritten within 21 days, per author (with "by others") and per folder, and the share per week or month. Lines added in the last 21 days are still open, and their columns are drawn lighter.
    - A line is matched by its text (whitespace aside) in the same file, a rename followed, not by its position. So commits on different branches never confuse line numbers; a common line may match another copy of itself.
    - Lines with no letter or digit, and lines a commit only moved (removed and added again in the same commit, in any file), are left out.
    - ksu24.back over 90 days: 3% of 904,830 lines added; ksu24.front-new over all time: 7%.
  - **Change coupling.** Pairs of files, and of folders three levels deep (two are often one `src/modules`), changed together in at least 3 commits.
    - Each pair has its count and both shares, ranked by the count weighted by those shares.
    - Commits changing more than 30 files are left out, and so are docs: in ksu24.back the plan and changelog files that every change touches led the list and said nothing about the code.
    - In a project a pair can span repos: the days one person changed both, each side counting its own days.
  - **Reverts and quick fixes.** A commit's type and scopes are read from its subject (`feat(api,ui)!: …`; `hotfix` is fix, `tests` is test).
    - A quick fix is a `fix` commit changing a source file (not a test, not a doc) that a `feat` commit changed in the 7 days before; it is paired with the newest such feature commit.
    - A revert is a commit with git's "This reverts commit" line, a `revert` type, or a quoted subject after "Revert" (GitHub's `Revert "…" (#12)` too). It names the reverted commit when that is in the period.
    - Per author: feature commits, the share quickly fixed, fixes written, commits reverted. ksu24.back over 90 days: 13% of 1,156 feature commits.
  - **Tests alongside code.** The share of commits changing code that change tests too, per week or month, per person, per scope and (in a project) per repo, with test lines per 100 code lines.
    - Code is a source file by its extension, migrations aside. A test is under a `test`, `tests`, `__tests__` or `spec` folder, or named like one (`test_x.py`, `x.test.ts`).
    - ksu24.back: 66% over 90 days against 8% over all time, which the per-month chart shows rising.
  - **Commit types and scopes.** Shares of feat, fix, docs, refactor, test, chore, "other" (named in the lead) and "no type" per week or month, each type keeping its color. The scopes with the most commits have feat and fix counts, the fix ratio, and the hours of their `time:` lines (a commit with two scopes gives each half).
  - **Rhythm.** A weekday by hour grid of commits for everyone or one person (a row of the people table), with the share on weekends and from 20:00 to 07:00 and the busiest hour.
    - It is drawn in your time zone by default, daylight saving included: the UI sends when its clock changes offset.
    - A switch shows each author's own time zone as the commit records it. The default is yours because a commit made on GitHub's site records UTC: 31% of ksu24.front-new's.
- How phase 16 settled the code map (the Stats tab's **Map** section, for a repo or a project; the period sets which commits draw its links):
  - **What is read.** What the Code section reads (phase 14): the trunk tip's files, their blame (the same background reading and cache), and the trunk's commits from the stats cache.
    - The core sends the whole tree once per tip: each folder and file, a file's lines at the tip, and a read file's lines alive as (person, month, lines).
    - The history comes as what each commit changed: a file still there, or for a file since deleted or moved, its deepest folder still there. Docs and commits changing over 30 files are left out, as in the Patterns coupling.
    - The UI sums, lays out and replays it, so opening a folder or moving the slider asks the core for nothing.
    - Measured on a release build (read only, blame cached): ksu24.back is 13,837 nodes and 17,490 commits, 2.1 MB, built in 357 ms; ksu24.front-new is 4,362 nodes, 585 KB, 273 ms. On ksu24.back's map the UI's slowest step is parsing it (13 ms); a month of the replay takes 2 ms.
  - **Nodes.** A circle per folder or file, its area by its lines alive, colored by who holds the most of them.
    - The seven people holding the most at the tip keep slots 1–7 of the reference palette (as in Growth) all through the replay; the rest are neutral.
    - A file not read yet is dashed, at its line count.
  - **Opening.** A double-click opens a folder: it becomes a small hub its entries hang from, the biggest 40 and one "N more" (ksu24.back has 32 folders over 40 entries, the biggest 516).
    - A first look opens a folder holding 60% of its parent's lines or more, three deep at most: `src` holds 87% of ksu24.front-new and 88% of ksu24.back, so the map starts inside it.
  - **Links.** What changed together among what is shown: pairs in 3 commits or more of the period, the strongest 60, ranked as in Patterns. In a project, a pair across repos counts the days one person changed both.
  - **People.** The 12 holding the most of what is shown, each joined to the 8 biggest nodes they hold the most of. Choosing a person (on the map or in the legend) shades every node by their share.
  - **Using it.** Drag a node, drag the background to pan, and the wheel zooms around the pointer; Fit and Close all reset. Hovering shows a node's lines and files, its three biggest holders, its commits in the period and what it changed with most.
    - A click chooses a node: a card with those numbers, Open or Close, and Show in Log (the Log filtered to its path, or to a person).
    - The plan had a click filter the Log at once. But a click that leaves the map would end every look around, and a double-click's first click must not leave either.
    - The layout, the open folders and the chosen node stay while the app runs, so going to the Log and back finds the map as it was.
  - **Replay.** A slider over the steps from the first line alive or commit, and ▶ to play them. Since phase 17 a step is a week (Monday to Sunday, played every 0.12 s), a month (0.35 s) or a quarter (0.7 s), all in UTC like the days blame gives; changing the step keeps the moment shown. The core sends each line's day as days after the map's first one, and the UI cuts them into steps.
    - At a step, each node counts the lines alive today that were written by its end, and its owner likewise; the links come from the period ending then.
    - So it replays how today's code came to be, and a file since deleted never shows. The past's own sizes would need each month's sizes per file, left until use asks for them.
  - **Layout.** A force simulation written for the map, with no dependency: repulsion by size, collision, springs for the tree, the links and the people, and the middle held at the origin. It stops drawing at rest; with 317 nodes a step takes 0.3 ms.

### Operations

- **Review finalize (strict).** After a fresh fetch, if `origin/dev` is an ancestor of the branch tip, run `git push origin <tip>:refs/heads/dev`. That push can only fast-forward, and GitHub then marks the branch's PR as merged. Otherwise the button is blocked with "behind dev by N" and a copyable message for the author. Optional gates: green CI and the Claude pre-finalize review. Afterwards refrail offers to delete the branch.
- **Rebase mine onto dev:** `git replay --onto origin/dev origin/dev..<branch>` piped into `git update-ref --stdin`, then `git push --force-with-lease=<branch>:<old tip>`. Blocked when the branch is checked out anywhere (invariant 2) or contains merge commits, which `git replay` does not handle.
- **Rebase a branch on origin** since phase 52, from Finalize when the branch is behind the trunk: each commit copied with `merge-tree` and `commit-tree`, its author as committer through `GIT_COMMITTER_NAME` and `GIT_COMMITTER_EMAIL`, then `git push --force-with-lease`. A branch that is all the user's goes with one button; anyone else's only through the danger zone, after a typed phrase, with the old tip kept on origin as `<branch>_backup_<UTC time>` in the same atomic push.
- **Sync local branches:** fast-forward local branches to their upstream without a checkout (`git fetch origin b:b`). Checked-out branches are skipped and shown as "behind N".
- **Branch cleanup:** delete local and remote branches; bulk-delete branches merged into `origin/dev` after a confirmation list.
- **Create a branch or tag at a commit**, optionally pushed.
- Operations that use `git replay` need git 2.44 or newer. refrail checks the version at startup and disables them otherwise.
- How phase 5 settled it:
  - **Plan, then run.**
    - Planning: every operation is planned first by a read-only preflight in Rust (`ops`). The plan either says why the operation is blocked or lists the facts and every step with its exact command line.
    - Running: the dialog shows the plan, and Run executes that plan once, step by step. Each command and its output go to the Console. The run stops at the first step that fails and says which steps had already run.
    - Checks: the steps between the writes are checks that run again at that moment: refs still at the planned commits, no worktree has the branch checked out, origin's trunk still an ancestor. A ref that moved after the plan was shown stops the operation instead of being overwritten.
    - Afterwards: once an operation ran, the schedule takes origin's new tips as known, so your own push does not come back to you as a notification. When it succeeded, the repo's snapshot is taken again too, so what you just pushed does not show on the badge.
  - **Trunk.** It is the first of `dev`, `main`, `master` that origin has, as for notifications. Trunk branches are never finalized, rebased or deleted from refrail.
  - **Review finalize.**
    - Blocked: when the branch is behind (with a copyable message for the author), and when the trunk already contains it.
    - Steps: `git fetch --prune origin`; checks that `origin/<branch>` is still the reviewed commit (a commit pushed after the review stops it) and that the trunk is still its ancestor; then `git push origin <tip>:refs/heads/<trunk>`, naming the commit, not the branch.
    - Afterwards it offers to delete the branch. Phase 7 added the CI gate (see GitHub); the Claude review gate waits for phase 8.
  - **Rebase onto the trunk.**
    - `git replay` prints its ref updates (`--ref-action=print` where git has the flag; from git 2.52 it otherwise updates the refs itself), and `git update-ref --stdin` applies them with their old values.
    - The push is `git push --force-with-lease=refs/heads/<b>:<origin's tip> origin refs/heads/<b>:refs/heads/<b>`.
    - Blocked: a checked-out branch or one with merge commits, both offering a copyable hand-off prompt for Claude (phase 8 adds launching it); a branch with nothing of its own; one already on top; one whose origin copy has commits the local one lacks.
  - **Sync local branches.** It fast-forwards every local branch that is only behind its origin upstream, in one `git fetch origin refs/heads/<up>:refs/heads/<b> …`. Branches that are ahead, diverged or checked out are listed and skipped.
  - **Delete and clean up.**
    - Deletion runs in this order: origin first, with one `--force-with-lease` per branch so a branch someone pushed to since is refused; then `git branch -D`; then `git tag -d`.
    - Tags are deleted only here, not on origin. A local branch with commits on no origin branch gets a warning before it goes.
    - The cleanup lists every local and origin branch merged into the trunk, with checkboxes. Branches pointing at the trunk's own tip (just created) start unticked, and checked-out ones cannot be ticked.
  - **Create a branch or tag.** It runs `git branch --no-track <name> <commit>` or `git tag <name> <commit>`. The optional push is `git push --set-upstream origin refs/heads/<name>:refs/heads/<name>` (for a tag, `git push origin refs/tags/<name>:refs/tags/<name>`). Names go through `git check-ref-format`.
  - **Will it merge?** Since phase 29 the rebase plan, and a finalize plan blocked because the branch is behind, say whether the branch merges into the trunk: "Merges cleanly with origin/dev." as a fact, or "Conflicts with origin/dev in 2 files: a, b." as a warning. The rebase plan adds that a replayed commit can still conflict on its own, and the replay then stops with no ref moved. It comes from `git merge-tree --write-tree`, whose merged trees and blobs go to a throwaway object folder (`GIT_OBJECT_DIRECTORY`, the repo's own objects as an alternate), deleted afterwards, so the repo is only read.
  - **The team's commit rules.** Since phase 30 a finalize plan warns, without blocking, about the commits it would bring onto the trunk that break the team's style, naming at most five by short id and subject:
    - "2 of 4 commits do not start with type(scope): 097dc96b "wip", 7780c661 "Fixed stuff"." A subject passes when it is a known type (`feat`, `fix`, `docs`, `style`, `refactor`, `perf`, `test`, `build`, `ci`, `chore`, `revert`), an optional non-empty scope in parentheses, an optional `!`, then a colon, a space and some text.
    - "2 of 4 commits have no time: line, which 100% of origin/main's last 3 commits have: …", only when at least 30% of the trunk's last 200 non-merge commits have a `time:` line (read with `stats::spent::values`, as Stats reads them).
    - Only the non-merge commits the trunk lacks are read, at most 500. The warnings also stand above a plan blocked because the branch is behind, so the author can fix the messages in the same rebase.
  - **Cherry-pick onto a branch.** Since phase 31 a commit, or a selection that is one run (each commit the parent of the next), is copied onto a local branch without a checkout:
    - Steps: the branch not checked out anywhere, the branch still at the commit the plan saw, then `git replay --advance refs/heads/<b> <parent of the oldest>..<newest>` piped into `git update-ref --stdin`, as Rebase does. A conflict stops the replay before any ref moves. The optional push is `git push origin refs/heads/<b>:refs/heads/<b>`, no force, so origin takes it only as a fast-forward.
    - Facts: the commits, oldest first; "It applies cleanly to <b>." or, as a warning, the files that conflict, from `git merge-tree --write-tree --merge-base=<parent> <b> <newest>` in the throwaway object folder of phase 29. A run is checked as one change, with the caveat that one of its commits can still conflict on its own.
    - Blocked: a merge commit, the history's first commit, a selection with a gap or a fork ("pick one run at a time"), more than 100 commits, a trunk as the target, a branch checked out anywhere (with the Claude hand-off), a branch that already has the commits, or the change of each of them (`git cherry`, by patch id: "nothing to copy"). With Push ticked, also an origin branch with commits the local one lacks.
    - Warned: some of the commits already on the branch under another id with the same change; git replay leaves them out.
    - The dialog offers the local branches other than the trunks in the branch tree's order, the first one chosen; one checked out is listed, disabled, with its folder.
  - **Where they live.**
    - Branch tree: each branch's context menu offers Finalize, Rebase, Delete and New branch here; the two buttons over the tree are Sync and Clean up.
    - Log: a row's context menu offers a new branch or tag at that commit, and "Cherry-pick onto…" ("Cherry-pick these 3 onto…" for a selection).
    - Stats → Branches: each open branch's row has the finalize button (phase 6).

### GitHub

- Token from `gh auth token`, otherwise a personal access token in the OS keychain.
- GraphQL: open PRs per branch and the check rollup per commit, cached by sha once final.
- Other hosts (Azure DevOps and the rest) get no integration.
- How phase 7 settled it:
  - **Token.**
    - Looked for in this order: `GH_TOKEN` or `GITHUB_TOKEN`; a token saved in refrail (the OS keychain through the `keyring` crate: Windows Credential Manager, the macOS Keychain, Secret Service); `gh auth token`.
    - A token saved in refrail wins over gh's, because saving one is a deliberate choice. `gh` is spawned through git.rs under git's rules (no window, no prompt, a timeout).
    - The status bar shows who refrail reads GitHub as. Clicking it opens a dialog that saves a token (checked with `viewer { login }` first), forgets it, or looks again after `gh auth login`.
  - **Which repos.** A repo whose origin URL is on github.com (HTTPS or SSH). `git config refrail.github owner/name` overrides that (a mirror, a sandbox), and `REFRAIL_GITHUB_API` points refrail at another GraphQL endpoint (tests, sandboxes).
  - **Client.** `ureq` with rustls against the GraphQL API: a 20 s timeout, 2 requests at a time, proxies from the environment, user agent `refrail`. A token GitHub turns down is looked for again once (gh refreshes its tokens). A spent rate limit says for how long.
  - **Check column.**
    - The log asks about the rows in view once scrolling rests (400 ms), 50 commits per query.
    - Answers are cached in SQLite (`ci_check`, keyed by `owner/name` and commit, so clones share them):
      - A pass, with nothing still running, is kept.
      - Checks still running are asked again after a minute.
      - A failure, and a commit with no checks, are asked again after 10 minutes, since a failed check may be re-run.
      - A check that runs or waits for approval is asked again after a minute (waiting was 10 minutes until 2026-12-28).
    - **Open checks are asked of their own server** (2026-12-28). Woodpecker posts no status when a held pipeline is dropped, so GitHub says "pending approval" for good, and the Log showed ⏸ on commits the CI tab showed ✗ on. With a token saved for the host, `ci::refresh_marks` puts the pipeline's own state over a check GitHub calls running or waiting, in the Log and on the board: `GET /api/repos/<id>/pipelines/<n>`, 30 at most per answer, a finished pipeline once and an open one every 10 s at most. A server that fails is left alone for a minute and GitHub's word stays. The CI gate and the failed-CI notice still go by GitHub.
    - **The Log keeps its open marks current**: while it is shown, the checks in view that run or wait are asked again every 15 s, and at once on coming back to it. Before, they were asked again only when a ref moved.
      - A day after the commit nothing changes any more (a CI that skipped it, a status nobody finished, a failure nobody re-ran), so it is kept as it is.
    - The mark is ✓, ✗ or ● in the status colors, with every check in its tooltip. Clicking it opens the failing check, or the commit on GitHub. Since 2026-12-04 a running check's own page comes before the commit's: a Woodpecker build is a commit status whose target is its pipeline, so ● opens the pipeline. Since phase 33 a click opens a popover of the checks instead, with each one's page and log (see "CI logs" below).
  - **Branch board.** Two more columns:
    - PR: the open pull request of the repo's own branch of that name, not a fork's, with draft and review state.
    - CI: the CI of each tip; the trunk's tip gets its mark in the line above the table.
    - Both are read after the board, so the board never waits for GitHub.
  - **CI gate on finalize.**
    - The tip's checks are asked again at planning time, since a failed check may have been re-run.
    - Failing or still-running CI blocks the plan, naming the checks, with a message for the author and "Finalize anyway…". That plans again with the gate off and says so in a warning.
    - The plan links each check that has not passed to its own page (the pipeline, the Actions run), then the commit on GitHub, which lists them all; a check without a page of its own is left to the commit's. A green plan links only the commit.
    - No checks is a fact in the plan; GitHub not connected or unreachable is a warning, and finalize goes ahead.
  - **"CI failed on your branch".**
    - After each successful fetch, refrail reads the CI of your branches' tips. A branch is yours when a local branch has its name or tracks it, or when you wrote its tip; at most 30 per repo, trunks left out.
    - A tip whose CI failed since the last read notifies "CI failed on <branch>: <checks>". What had already failed when refrail first looked does not notify.
    - Notices come with the fetch rounds, so a failure is noticed within one fetch period (10 minutes by default).
  - **Review threads in compare tabs.** Since phase 32 a "Since they parted" compare tab of a branch with an open pull request shows the pull request's review threads. The pull request is the open one of the branch's name (local, or its `origin/` copy).
    - Read with `reviewThreads`: 100 a page, at most 5 pages, 50 comments a thread. Kept per pull request and head commit for a minute, like the pull request list, and read again when refs move after that.
    - When the tab's head is the pull request's head commit, a thread sits at its line: a 💬 marker with its comment count in the unified viewer's gutter, or at the end of the line in side-by-side, on the base side for a removed line. A range has a gold stripe down its lines; a resolved thread's marker is dimmed. The file list shows each file's comment count.
    - Listed above the file instead, each with where it is: an outdated thread ("outdated, was line 3"), a thread whose line is not in this diff, and, when the tab's head is not the pull request's head, every thread, under "for 0536bf2d; the branch has moved since".
    - A click opens a card: each comment's author, time and text, the text plain (never rendered as HTML or Markdown), "Resolved" and "Outdated" badges, and "Open on GitHub to reply". Replies are written on GitHub.
    - "All differences" tabs show none: GitHub numbers a thread's lines on the three-dot diff.
  - **CI logs.** Since phase 33 a failed or running check's log is read in refrail.
    - A click on a CI mark opens a popover rather than the browser. It lists each check with its mark, then "Show log" for a check that has not passed and whose log refrail can read, "Add a token…" for a Woodpecker server without one, "Open ↗", and the commit on GitHub. The Finalize dialog's check links have "Show log" too, which closes the dialog.
    - A log opens in a tab of its own, "<check> log" (with the commit when two tabs show the same check), kept per repo like the compare tabs. Its sections are the job's steps, the failing ones first and open, the rest folded. ANSI codes are removed, error lines are marked, and the head says where it failed. Find (Ctrl+F; Enter, Shift+Enter or F3), ⟳ to read it again, and Open in browser.
    - **GitHub Actions.** A check run's `databaseId` is its job. The log is REST `GET /repos/{owner}/{name}/actions/jobs/{id}/logs` with the GitHub token. Its redirect is followed by hand, without the `Authorization` header, so the token stays on api.github.com; `REFRAIL_GITHUB_REST` points the REST calls at another server. GitHub serves a job's log only once the job ends, so a running job says so and leaves it to the browser.
    - **Woodpecker.** A commit status whose target is `<host>/repos/<id>/pipeline/<n>[/<pid>]`. `GET /api/repos/<id>/pipelines/<n>` gives the workflows and their steps; the address's `<pid>` is a workflow's or a step's, and picks that workflow's steps. Each step's log is `GET /api/repos/<id>/logs/<n>/<step id>`, lines in base64. A failed step ends with "Error: exit code N". A pipeline Woodpecker holds for approval (status `blocked`) says "waiting for approval", not "running", with a note to approve it in the browser and read it again; no step's log is asked for, and it is not kept, so ⟳ asks again.
    - **Tokens.** A Woodpecker personal access token per host, saved from a dialog in the OS keychain (service `refrail`, user `woodpecker <host>`) once `GET /api/user` names whose it is. "Woodpecker token…" in a log's head opens the same dialog, which also forgets it. It is sent only to its own host, only over HTTPS (localhost excepted), and never along a redirect. Without one the popover offers to add it, and the browser still works.
    - **Limits.** 50 MB of a log. A longer one is cut at the start of its steps: each keeps its end (256 KB, or an even share), and the room left goes to the failing steps, then the running ones, then the others, shortest first. The notice names the steps that were cut. A line counts as 96 bytes at least (546,000 lines at most), so the list stays within the height a page can scroll, at 300% scaling too. Finished checks' logs are kept in memory (the last 10, 100 MB together); a running check's log is read again on ⟳.

### Claude hooks

All three run the headless `claude -p` CLI in the repo with the user's own Claude Code login and a read-only tool allowlist. They are hidden when `claude` is not installed.

- **Catch-up digest** of the unseen commits when a repo is opened, cached per (repo, range).
- **Summaries kept on their commits** (phase 53): every digest, and every summary of commits picked in the Log ("Summarize with Claude" in the row menu), is kept with the commits it covered and marked "AI" on the newest of them, to be read again after a restart or a repo switch.
- **Hand-off:** copy a ready prompt (repo, branch, base, range) or launch `claude` in that repo with it.
- **Pre-finalize review** of the branch vs `origin/dev`, listing risks before the button is pressed.
- How phase 8 settled it:
  - **Finding Claude Code.**
    - `claude` on the PATH; `REFRAIL_CLAUDE` names another program.
    - `claude --version` and `claude auth status --json` tell whether it is installed and signed in, without sending anything.
    - When it is not installed, nothing about Claude shows. When it is installed but not signed in, the status bar says "Claude: sign in", and its dialog opens `claude auth login` in a terminal window.
  - **Headless runs.**
    - Flags: `claude -p --output-format json --restricted --tools Read,Grep,Glob --allowedTools Read,Grep,Glob --permission-prompts none --no-session-persistence --max-budget-usd N --json-schema <schema>`, with the prompt on stdin, in the repo's folder.
    - What they rule out: no tool that runs commands or code, no user or project settings (so no hooks), every other permission denied without asking, and nothing in the user's session list.
    - Limits: a cost cap ($1.50 for a digest, $5 for a review) and a timeout (5 and 10 minutes), set from real runs (see Progress).
    - Spawned through git.rs under git's rules, with their own limiter of 2 (apart from git's) and a timeout.
    - refrail writes the git facts into the prompt; Claude may read files for context.
    - Answers are structured, cached in SQLite (`claude_answer`), and logged in the Console with their model, time and cost.
    - **Only on a click.** A digest or a review costs usage and takes a minute, so neither runs by itself.
  - **Catch-up digest.**
    - When the open repo has new commits since its last open, a bar above the log says how many, with "Summarize with Claude".
    - What Claude gets: the newest 150 new commits, found by walking origin's branches with `--source` so each is listed under the branch it came in on, with up to six message lines each (trailers dropped).
    - Sonnet answers with a headline, sections with points and the commits they cite (a click shows the commit in the log), and what needs attention.
    - Cached per set of new commits: the same set shows its digest at once.
    - Since phase 53 it is kept as a summary (below), marked on the newest new commit, so it stays after the commits stop being new.
  - **Summaries kept, and of commits picked** (phase 53).
    - "Summarize with Claude" (or "Summarize these 12 with Claude") in the Log's row menu takes the selected rows, any number up to 1,000 anywhere in the graph; the core reads them from the loaded view, so rows not yet scrolled to count too.
    - What Claude gets for a pick: every commit's subject line with its date, author and refs, then, newest first while the prompt stays under 200,000 characters, up to six body lines and up to ten files changed with their line counts. No diffs. Sonnet; a cost cap of $1.50 up to 150 commits and $3 beyond; 5 minutes.
    - Every summary is kept in the store (`claude_summary`, one per repo and set of commits) until deleted. Picking the same commits again opens it at once.
    - The Log marks each with "AI" on its anchor (the topmost picked row, or the newest new commit), or on the topmost of its commits the view shows when a filter hides the anchor. Hovering the mark tints its commits and puts ticks over the scrollbar for those out of view; a click opens the popup: the summary, its cost, and Select its commits, Copy as Markdown, Summarize again (a pick) and Delete.
  - **Pre-finalize review.**
    - In the finalize dialog, unless the plan is blocked for a reason a review cannot change (behind the trunk, nothing to finalize).
    - Claude Code's default model reads what would land: the branch's commits, the files changed, and the diff from the merge-base (cut at 120,000 characters, saying so).
    - It lists risks as high, medium or low, with file and line. It is advice, not a gate; CI is the gate.
    - Cached per (trunk tip, branch tip).
    - "Hand the risks to Claude…" opens Claude Code with a prompt listing them, in the worktree that has the branch checked out (else the repo).
  - **Hand-off.**
    - A rebase blocked by a checked-out branch or by merge commits offers "Open Claude Code there" next to the copy button.
    - Claude Code then opens interactively in a terminal window in that worktree (or the repo), starting on the prompt. The person drives it, with their own permission settings.
    - How the window opens: on Windows through `start` (the line is quoted; a quote, a percent sign or a line break in the prompt is replaced), on macOS through Terminal, on Linux through `x-terminal-emulator`.

### Releases

- How phase 9 settled it:
  - **Where.** A public GitHub repository, `sen-den/refrail`, under the MIT license. The author chose to publish the history as it is, after seeing every mention of the team's private repositories in it (repo and branch names, sizes and timings, two lines about their code; no teammate is named).
  - **Builds.** A `v*` tag starts the Release workflow (`tauri-action`), which builds Windows (NSIS and MSI), macOS (Apple silicon and Intel) and Linux (AppImage, deb, rpm) into a draft release. Builds are not code-signed; docs/INSTALL.md says what to click on first launch.
    - Windows signing was looked at again on 2026-12-01 and set aside by the author. The only free routes were SignPath Foundation (free for OSS, at their discretion, with SignPath Foundation shown as the publisher) and a Microsoft Store listing as MSIX (Microsoft re-signs it, but the self-updater would have to go). Azure Artifact Signing takes no individuals outside the US and Canada, and the rest are paid certificates.
    - Only browser downloads carry the mark that makes SmartScreen ask: a teammate who downloads with `gh release download` or `curl.exe` gets no prompt, and updates installed by refrail itself never do. Smart App Control, where it is on, blocks an unsigned app however it arrives.
  - **Self-update.**
    - The Tauri updater reads `latest.json` from the latest published release, so a draft reaches nobody until it is published.
    - Updates are signed with a key the author generated; its password and private half stay with the author and in two repository secrets (docs/RELEASING.md). The public half is in tauri.conf.json.
    - refrail looks at start and every six hours. "Update x.y.z ready" in the status bar opens a dialog that downloads, checks the signature, installs (the NSIS installer, passive) and restarts.
  - **Root folders.** A team build cannot assume `C:\dev`: the rail's ⚙ sets the folders, kept in the store. `REFRAIL_ROOTS` still wins when set; the default stays `C:\dev` or `~/dev`.
  - **CI on pull requests from forks** stays on: GitHub gives them no secrets and asks before running a first-time contributor's workflows. Releases run only on tags.
- Changed after `v0.1.1` (2026-12-01), the author's call: **no installer on Windows and no self-updater anywhere.**
  - An installer does nothing refrail needs. The exe is one 11 MB file with the UI and the C runtime inside it. It uses only what Windows 10 and 11 have (the Universal C runtime and WebView2), and keeps its data in the app data folder wherever it sits.
  - The installer's own parts (NSIS with its `nsis_tauri_utils.dll`, which antivirus tools flag in unsigned installers) were the price of the self-updater, which needs an installer to run.
  - So Windows ships the bare `refrail_windows_x64.exe` (`--no-bundle`, uploaded by `tauri-action`'s `uploadPlainBinary`). The bundle targets leave out NSIS and MSI, so no build makes them, and the Release workflow fails if NSIS parts turn up in the exe. macOS (`.dmg`) and Linux (AppImage, `.deb`, `.rpm`) stay as they were, without update files.
  - Gone: `tauri-plugin-updater`, `tauri-plugin-process`, the status bar's update item, the update key in tauri.conf.json, the signing step and `latest.json`. A new version is a new download (docs/INSTALL.md).
  - What the bare exe gives up: a Start menu entry and an uninstall entry, and on Windows the notifications show under PowerShell's name and icon, since only an installed app has its own identity.
- `v0.1.2` (2026-12-01) is the first published release. The `v0.1.0` and `v0.1.1` drafts, which held the installers and the update files, were deleted unpublished; their tags stay.
- `v0.1.3` (2026-12-03), with phases 12 to 16.
  - The author then ran 0.1.2 thinking it was 0.1.3: the new file was started while 0.1.2 ran, and a second start only shows the window already running.
  - So the status bar's right end now shows the running version (from the release after 0.1.3), and docs/INSTALL.md says to quit the old one first.
  - Builds between releases share the version, so the commit the build was made from comes next to it: `v0.1.3 · 677ef77`, with a `+` when the tree had changes not committed. Vite asks git once when it starts and writes the answer into the UI. A build without git shows the version alone.
- `v0.1.4` (2026-12-07), with phases 17 and 19 to 34 and the blame column's dragged width.
- `v0.1.5` (2026-12-08), with phases 35 to 44, "From the editors".
- `v0.1.6` (2026-12-09), with phase 45, phases 46 to 51, "Files beyond text", and one arrow for a folder in the trees.
- `v0.1.7` (2026-12-09), the same day, for the team: the app's own words no longer selectable as page text, and sliders drawn by refrail (a teammate's showed a glyph in the thumb).
- `v0.1.8` (2026-12-15), with phases 52, 53, 55 and 56: rebasing a stale branch as its authors, Claude summaries kept on their commits and of any commits picked, the CI tab, and deploys with the targets labelled in the Log.
- `v0.1.9` (2026-12-18), with phases 57 and 58: worktrees folded, repos in an order of one's own and the tab kept on another repo, and lines added and removed for the selected commits in the details pane.
- `v0.1.10` (2026-12-19), with phase 59: the trunk as a straight line on the left, every branch to its right.
- `v0.1.11` (2026-12-20), with phase 60: the Branches board shows CI waiting for approval, local branches with a Push button, and author dates.
- `v0.1.12` (2026-12-21): the Files tree copies a path from the repo root from its right-click menu or with Ctrl+Shift+Alt+C.
- `v0.1.13` (2026-12-22), with phases 61 to 63: dividers between stacked panes that can be dragged, lines added and removed and copy path in the Diff tab's tree, and a project's repo order kept after a restart.
- `v0.1.14` (2026-12-28): pins, folds and the order of loose repos kept after a restart; the CI tab's Woodpecker server found by what most commits name; origin's trunks first among a row's labels and in branch lists, with unpushed local trunks highlighted; and CI logs up to 50 MB, a longer one keeping its failing and running steps. It is the latest.

## Stack

- **Tauri 2:** a Rust core and a React 19 + TypeScript UI on the system webview (WebView2, WKWebView, WebKitGTK).
- **git:** the system git CLI for everything, with NUL-separated formats and `-z` paths. It uses each person's credential manager, SSH agent, config and hooks with no auth code in refrail.
- **SQLite** (rusqlite, bundled) in the app data directory: snapshots, stats cache, CI cache, digests.
- **Graph:** lane layout computed in Rust, lanes drawn on a canvas, rows as a virtualized DOM list.
- **Rejected:** Electron (150–300 MB idle, the problem refrail exists to escape), egui/iced (every JetBrains widget and the diff hand-built), Wails (no gain over Tauri), libgit2 (its own auth stack instead of the user's).

## Architecture

```
src-tauri/src/
  git.rs       the only place git is spawned: no prompts or askpass, no console window, no
               optional locks, timeouts that kill the process tree, at most 4 local git
               processes at once plus 4 that talk to a remote
  discovery    roots -> repos + worktrees
  watch        HEAD / refs / packed-refs watcher
  graph        log stream -> filters -> lanes -> visible rows
  refs         branch tree refs, branches containing a commit, who "me" is
  commit       messages, dates and changed files of selected commits
  settings     root folders, scan depth, trunk order (hard-coded until a settings screen)
  unread       snapshots, counts, force-push detection
  schedule     status worker (counts, notifications), background fetch; rules: who moved what
  console      the Console tab's log
  tray         tray icon, the window built again on demand
  ops          preflight -> planned commands -> run -> Console log
  stats        a period's commits cached per commit -> activity, time: totals, hotspots;
               the branch board; patterns (types, coupling, fixes, tests, rhythm) and churn
               (each commit's changed lines, cached as hashes)
  code         the trunk tip's files read by git blame in the background, cached per file
               version -> survival, ownership, growth; the code map's tree and the commits on it
  github       token (env, keychain, gh), repo from origin, GraphQL: open PRs and the CI of commits,
               cached; the finalize gate and the CI-failed rule read it through CiSource
  claude       claude -p runner
  store        SQLite: snapshots, fetch state, the stats cache, the CI cache
src/           React: rail, branch tree, log (src/log: view, canvas painter, toolbar), details, diff tabs, stats
               (src/stats; the map on a canvas with its own force layout), console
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
| 10 | From daily use: pinned repos, branch order and colors, the branch panel's place, highlight/collapse/hide a branch from the graph, per-repo notification levels, a shorter "In N branches" | 4–6 | |
| 11 | What phase 2 left of the JetBrains log: the view menu (sort, long edges, labels, highlights, columns), one collapsed fragment opened per click, file-type icons | 2–3 | |
| 12 | Hidden repos (out of the rail and the background fetch) and longer Stats periods: 6 months, 1 year, all time | 3 | |
| 13 | Projects: named groups of repos picked by hand, with Stats across them | 4–5 | |
| 14 | Insights from the code that exists (blame of the trunk, cached): code survival, ownership and bus factor, growth | 5–6 | |
| 15 | Insights from the history: churn, change coupling, reverts and quick fixes, tests alongside code, commit types and scopes, rhythm | 5–7 | |
| 16 | The code map: a draggable, zoomable graph of folders, files and people, built on phases 14 and 15 | 4–6 | |
| 17 | A side-by-side diff viewer next to the unified one, as in PyCharm; the code map replayed by week, month or quarter | 3–4 | |
| 18 | Themes: light and dark, presets, contrast, fonts | 4–6 | |
| 19 | Blame beside each line of both diff viewers | 3–4 | |
| 20 | The Files tab: a revision's folders and files, each file read only with its blame | 4–6 | |
| 21 | Compare any two commits or branches | 1.5–2 | |
| 22 | Copy a GitHub link to a line | 0.5–1 | |
| 23 | Moved lines and pictures in diffs | 2–2.5 | |
| 24 | A file's history, following renames | 2–2.5 | |
| 25 | Line history (`git log -L`) | 2–3 | |
| 26 | Search the code's history (`-S`, `-G`) | 1–2 | |
| 27 | Live worktrees: uncommitted changes, kept up to date | 2.5–3.5 | |
| 28 | Viewed files in diff tabs | 1.5–2 | |
| 29 | Will it merge cleanly? (merge-tree, nothing written) | 2 | |
| 30 | The team's commit rules at Finalize | 1 | |
| 31 | Cherry-pick onto a branch, without a checkout | 2 | |
| 32 | Pull request review comments in compare tabs | 2–3 | |
| 33 | CI logs: GitHub Actions and Woodpecker | 3–4 | |
| 34 | Go to anything (Ctrl+K) | 1.5–2 | |
| 35 | Moving around the Log: parent and child, Back and Forward, Vim keys | 2–2.5 | |
| 36 | Links in commit messages, co-authors, copy as patch | 1.5–2 | |
| 37 | Find in diffs, and the change stripe | 2–2.5 | |
| 38 | Syntax colors | 3–4 | |
| 39 | Find in files at a revision | 2–2.5 | |
| 40 | Commands and keys: palette, shortcut sheet, zoom, tabs, maximize | 2–3 | |
| 41 | Bookmarks on commits | 1.5 | |
| 42 | First parent only, no merges, merges dimmed | 1–1.5 | |
| 43 | The Files tab: pictures, compare, revisions; two revisions from a history | 2–2.5 | |
| 44 | Show whitespace | 1 | |

Total: about 32–43 agent hours through phase 11, 21–27 more for phases 12–16, 7–10 for phases 17–18, 7–10 for phases 19–20 (phase 20 reuses phase 19's blame column), 25–33 for phases 21–34 ("From use after phase 19"), and 18.5–24 for phases 35–44 ("From the editors"). Phases 6, 7 and 8 do not depend on each other once phase 5 lands, so they can run as parallel sessions. Likewise phases 14 and 15 do not depend on each other (their project-wide views follow phase 13), and phase 16 builds on both.

### Progress

- [x] Phase 0: scaffold, CI workflows, CLAUDE.md, this plan.
- [x] Phase 1: git runner with timeouts and a 4-process limit, discovery with nested worktrees and submodules, debounced ref watcher, streamed log parser, JetBrains lane layout with windowed rows, and a repo rail with a first-rows preview. Measured on this machine (release build, read only): `django` 51,577 commits, `git log` plus parse 0.4–0.7 s, layout under 1 ms, a 60-row window 0.03 ms, 8.6 MB of commit data; `ksu24.back` 21,016 commits, 0.18–0.22 s; scanning `C:\dev` finds 25 repos in 0.4–0.5 s. Private working set as Task Manager counts it, WebView2 included: 134 MB with the rail, 151 MB with `django` loaded (the Rust core 18 MB of it), against the 150 MB target.
- [x] Phase 2: the log view (canvas lanes, virtual rows, labels, bold own commits, current-branch tint, long-edge arrows that jump, dotted edges for hidden commits, collapse of linear branches, multi-select and keyboard), the toolbar filters, the branch tree with favorites, the details pane, and live refresh that keeps the selection and the top row. Rust commands `graph_find`, `graph_authors`, `repo_refs`, `repo_identity`, `commit_details`, `commit_files`, `commit_branches`; `graph_load` takes a filter and returns the view's key. Checked in the release build over the DevTools port (screenshots in `output/phase2/`, not committed):
  - Side by side with the JetBrains log on ksu24.front-new (`side-by-side-ksu24-front-new.png`): rows, lanes, ringed HEAD dot, current-branch tint, selection, `origin & dev` grouping, bold own commits, date forms, changed-files tree and the details text match; the details of `4654de16` read word for word as in JetBrains. Remaining differences: no CI marks yet (phase 7); Segoe UI instead of the IDE's bundled Inter; JetBrains' extra toolbar actions (cherry-pick, the eye menu, IntelliSort) and file-type icons are absent; the lane palette is matched by eye; collapsed linear branches expand all at once instead of one fragment; the IDE's tool-window chrome (Git/Console/Worktrees tabs, icon strip) is replaced by the repo rail. Dates and the HEAD row differ only because the repo moved since the reference was taken.
  - `django`: first screen 0.5 s from a cold click; scrolling runs at the display rate (median and p99 6.1–6.2 ms per frame on a 165 Hz screen, no blank rows while flinging 31,800 rows); arrow click jumps 1,767 rows to the fork point. Filters on ksu24.front-new: text 4 commits, hash 1, "me" 40, "me" in the last 7 days 4, a path 1, collapsed 40 → 23; a bad regex shows git's error.
  - Memory (private working set, WebView2 included): 92 MB with the rail, 110 MB with `django` open, 160 MB right after scrolling 33,600 rows and 153 MB once idle; Chromium trims to about 142 MB under memory pressure. The live data is small (V8 6 MB, DOM 3 MB, about 1,000 nodes); the rest is the renderer's own caches. With default flags the same scroll left 346 MB, so the window runs WebView2 with `--disable-gpu --js-flags="--optimize-for-size --expose-gc"`, recycles row elements and collects garbage once a long scroll rests. The 150 MB target holds with a big log open and is about 2–6% over after a long scroll. That excess is a bounded cache: scrolling the same 1,800 rows three more times stays at 150–153 MB, and 12,000 new rows peak at 161 MB and fall back to 154 MB. A fixed-size viewport with its own scrollbar and wheel handling (no million-pixel scroll layer) was tried and measured: 156 MB idle after the same scroll, no gain, so it was dropped and the native scroller kept.

- [x] Phase 3: diffs as tabs: a file in one commit, a combined chain or per-commit sections for a selection with gaps, and a branch against `origin/dev` from the merge-base as a file tree, with line numbers and in-line change marks. Rust `diff_files` and `diff_file` (68 tests in all). Checked in the release build on ksu24.front-new (screenshots in `output/phase3/`): a two-commit chain diffs as one, adding a commit with a gap gives three sections oldest first, `origin/dev...origin/chat-notification` lists the 9 files git lists, a branch already merged into `origin/dev` shows none, and the 5,842-line lockfile diff of `28e56ce4` is on screen in 185 ms, all of it in another 51 ms, scrolling at the display rate. **M1: PyCharm is no longer needed for reading.**

- [x] Phase 4: unread snapshots in SQLite with rail badges and "new" dots, background fetch with its own limiter, sign-in failures that pause a repo quietly, notification rules, the tray, one instance, and a Console tab. New Rust modules `store`, `unread`, `schedule` (with `rules`), `console`, `tray`; commands `repo_statuses`, `schedule_info`, `unread_open`, `unread_mark_read`, `fetch_repos`, `console_entries`; events `repo-status`, `schedule`, `console-entry`. 85 tests in all, the fetch and notification ones on throwaway repos with a local bare origin. Checked in the release build (screenshots in `output/phase4/`):
  - Sandbox: `REFRAIL_ROOTS` pointed at throwaway clones of a local bare origin, plus a repo whose origin is a local server answering 401.
    - Sign-in failure: the first background round ran 10 s after start. It fetched 2 repos and gave the 401 repo a red ⚠ with "could not read Username … terminal prompts disabled", with no dialog. Later background rounds skipped that repo; the server saw no new requests.
    - Someone else pushing: another identity pushed 2 commits to `dev`, 1 to a branch the clone tracks locally, a new branch, and a deletion. After a fetch the badges read 5 (4 commits, plus a branch created and one deleted). The toasts "origin/dev moved: 2 commits by Olga" and "Olga pushed 1 commit to feature-x" are in Windows' notification history.
    - Opening and marking: opening the repo put dots on the 5 commits and cleared its badge. A commit fetched while it was open got its dot at once, and the badge counted it. "Mark as read" cleared another repo.
    - Tray: closing the window took the app from 98 MB to 8.2 MB while it kept running. Launching it again brought the window back on the same repo, with only the newer commit dotted.
  - `C:\dev` (25 repos, a scratch store via `REFRAIL_DATA`):
    - The first background round fetched 22 repos in 9.2 s; the slowest were `django` at 3.3 s and ComfyUI at 2.7 s.
    - One Azure DevOps repo failed to sign in and was paused, with no prompt.
    - The notices included a real forced update of `ksu24.reports`'s `dev`, which git's own output confirms.
    - Memory: 94 MB with the window open; 11.2 MB in the tray with every repo watched.
  - Targets: under 40 MB in the tray, and a fetch of all the repos well under 30 s.

- [x] Phase 5: the operations framework (plan → confirm → run with re-checked preconditions, every command in the Console) and the five operations: review finalize, rebase onto the trunk with `git replay`, sync local branches, delete and clean up merged branches, and create a branch or tag at a commit. Rust module `ops` (with `plans`), commands `op_plan` and `op_run`, event `op-step`. 94 tests in all; each operation runs against throwaway repos with a local bare origin, including the refusals: a branch pushed to after its finalize was planned, a remote branch pushed to before its deletion, a checked-out branch. **M2: refrail is the daily driver.** Checked in the release build on a sandbox (screenshots in `output/phase5/`):
  - **Finalize.** Finalizing `feature-ready` ran fetch, the two checks and `git push origin <tip>:refs/heads/dev`, which moved origin's dev from `f087dad5` to `97aca919`; it then offered "Delete feature-ready", which deleted it on origin with a lease. `feature-stale` was blocked as "Behind dev by 5" with a copyable message for its author.
  - **Rebase.** Rebasing `topic` replayed its 2 commits onto origin/dev (`update refs/heads/topic 87f1237… 24d66ab…` into `update-ref --stdin`) and force-pushed with a lease, with no checkout. `wip`, checked out in a second worktree, was blocked with a hand-off prompt for Claude.
  - **Sync, cleanup, create.**
    - Sync fast-forwarded `docs` and listed `wip` as diverged.
    - The cleanup offered `origin/merged-a` and `origin/fresh-start` and deleted both with leases.
    - From a log row's menu, a tag `v0.3.0` was created and pushed.
    - The Console logged every step with git's output.

- [x] Phase 6: the Stats tab. A branch board with a finalize button per branch, commits per author per day, `time:` totals per author per week and per branch, and hotspots of files and folders with lines added and removed per day. Rust module `stats` (`scan`, `spent`, `board`), the stats cache in the store (schema 2), commands `stats_summary` and `stats_board`, and an example `stats` for read-only timings on a real repo. 106 tests in all. Checked in a release build run beside the user's own refrail under another app identifier (screenshots in `output/phase6/`):
  - **Sandbox.** Three authors over 60 days, every `time:` form, a `.mailmap` alias, a cherry-picked copy, and ready, stale, merged and old branches.
    - Board: it listed 5 open branches, 3 of them ready, and folded the one already in dev. "Behind 5" opened the blocked plan with the message for the author.
    - Finalize: on `feature-ready` it pushed the branch to origin's dev. The board reloaded by itself, with `feature-ready` under "Already in origin/dev" and the rest now behind 2.
    - Activity counted 40 commits by 3 authors, the copy once and the old-email commits under one name. Time showed 34.9 h and flagged the unreadable `time: soon`. Clicking the top hotspot filtered the log to its 17 commits.
  - **ksu24.back, 90 days, read only.**
    - Counts: 2,204 commits by 9 authors, with 844 rebased or cherry-picked copies counted once; 3,149 h in 2,121 commits with a `time:` line; 29 open branches, 2 ready to finalize, and 83 quiet ones left out.
    - Speed: the first open took 1.7–2.7 s (summary and board), later ones 0.3–0.7 s.
    - Two days of more than 57,936 lines (one of 143,140) are drawn cut off, so the other days stay readable.
    - Memory: 114 MB with the Stats tab open.

- [x] Phase 7: GitHub.
  - What it adds: token discovery (environment, keychain, `gh`) and the repo from origin's URL; open pull requests and the CI of commits over GraphQL, cached in SQLite; the log's check column; PR and CI columns on the board; the CI gate on finalize with "Finalize anyway"; the "CI failed on your branch" notification; and a GitHub item in the status bar with a token dialog.
  - Rust module `github` (with `query`), store schema 3 (`ci_check`), commands `github_status`, `github_save_token`, `github_forget_token`, `github_rediscover`, `github_repo`, `github_checks` and `github_board`, and an example `github`. 116 tests in all; the GraphQL parsing and the cache are tested against a fake server on localhost.
  - Checked against GitHub, read only, with the author's `gh` token (the example, and a release build beside their own refrail; screenshots in `output/phase7/`):
    - ksu24.back: 1 open PR in 0.4 s, and the checks of origin/dev's newest 60 commits in 1.2 s.
    - ksu24.front-new: 26 open PRs in 0.8 s, the same 60-commit read in 3.5 s, and a second read from the cache in 0 ms.
    - In ksu24.front-new's log, 69 rows in view: 12 passed, 1 failed, 15 still running (old statuses nobody finished), 41 without checks. The board showed dependabot's PR numbers.
  - Checked on a sandbox with a fake GitHub (`GH_TOKEN`, `REFRAIL_GITHUB_API`, `refrail.github`):
    - The log marked the branch tips ✓, ✗ and ●, and the board showed #12 approved and #13 draft.
    - Finalizing a branch with failing CI was blocked with "CI failed: tests" and offered "Finalize anyway…". Once its CI passed, the finalize ran ("CI passed on b9aad692: 2 checks").
    - After a first fetch to set the baseline, a new failing commit on your branch notified "CI failed on topic: tests", once.

- [x] Phase 8: Claude hooks. **M3: the dashboard.**
  - What it adds: the catch-up digest of new commits above the log, the pre-finalize review in the finalize dialog, and "Open Claude Code there" for a blocked rebase and for a review's risks, all through the user's own Claude Code. A Claude item in the status bar says whether it is ready, and its dialog can open `claude auth login`.
  - Rust module `claude` (with `digest` and `review`), `git::claude` and `git::open_in_terminal`, store schema 4 (`claude_answer`), commands `claude_status`, `claude_sign_in`, `claude_hand_off`, `claude_digest` and `claude_review`, and an example `fake_claude`. 126 tests in all.
  - Checked in a release build on a sandbox, with `REFRAIL_CLAUDE` pointing at the stand-in, which logs every call (screenshots in `output/phase8/`):
    - Digest: after three commits arrived on two branches, opening the repo again showed "3 new commits on origin since you last opened team". Summarize returned a digest whose cited hash showed its commit in the log, and the Console logged the run with its model, time and cost.
    - The flags: both headless runs got exactly the read-only flags (`--restricted`, `--tools Read,Grep,Glob`, `--permission-prompts none`, `--no-session-persistence`, a $0.50 or $2.00 cap), in the repo's folder, with the prompt on stdin.
    - Review: the finalize dialog of `feature-ready` showed a MEDIUM and a LOW risk with their files.
    - Hand-offs: "Hand the risks to Claude…" opened the stand-in in the repo (the branch is not checked out anywhere). The blocked rebase of `wip` opened it in the worktree that has `wip` checked out. Both prompts arrived whole, backticks included, as one argument.
  - Checked against the real Claude Code (2.1.333, signed in through claude.ai) with the example `claude_check`, which runs the app's own digest and review code:
    - Digest of ksu24.fabs_v2's last 3 days (30 commits): Sonnet, 39 s, $0.34 (notional on the plan). A headline, five sections citing their commits, and an attention list that caught a payroll migration whose rollback looks fragile. Claude read the checkout too, within the read-only tools.
    - Review of ksu24.front-new's `themed-winter` (one commit, 3,578 lines, a diff of 157,000 characters, so cut): the first try stopped at the $2 cap before answering. With the cap at $5 and the prompt telling Claude to read files only where the diff leaves a question open, Claude Code's default model (Opus 5) answered in 270 s for $2.65, with 11 specific risks (an accessory key reused so saved works change, a Popconfirm around a component that cannot take a ref, a dependency on backend validation not in the branch).
    - From these runs: the caps went to $1.50 for a digest and $5 for a review, the timeouts to 5 and 10 minutes, and a run stopped at its cap now says so.

- [x] Phase 10: from daily use (the section after Progress). Pinned repos, per-repo notification levels, one branch order, a color per branch everywhere with the trunks fixed, the branch panel folded to a strip with its menu on the log's ref labels, highlight and collapse and hide from the graph, a shorter "In N branches", and the log flicker fixed. 130 tests in all. Checked in a release build:
  - **Sandbox.**
    - Collapse: clicking a six-commit branch's edge took the log from 49 to 44 commits, and its chip expanded it again.
    - Hide: "Hide long and origin/long" took the log to 43 commits under "1 branch hidden".
    - Highlight: from the label's menu it lit the lane and the tree's row, and Esc cleared it.
    - dev's line stayed olive below the branches that grow from it.
    - Notifications: Everything added "In all: 3 new commits on fresh-idea and topic"; Off logged "origin/dev moved: 1 commit by Olga (not shown…)".
    - Pin: pinning ksu24.back put it first in the rail.
  - **ksu24.back, read only.** Clicking `academic_planning_v1_backup`'s edge (the case from the author's screenshot) collapsed its 42 commits (21,017 → 20,975). A commit deep in the history read "In 172 branches: HEAD, dev, origin/dev, … and 164 more".

- [x] Phase 9: the team release. **M4: team.**
  - What it adds: the public repository `sen-den/refrail` (MIT), self-update from published releases (signed, checked at start and every six hours, installed passively on Windows), a Root folders dialog, the signed release workflow, and docs/INSTALL.md and docs/RELEASING.md.
  - The first team build, `v0.1.0`: the four builds passed (Windows, macOS on Apple silicon and Intel, Linux) into a draft release.
    - Files: `.exe`, `.msi`, two `.dmg`, `.AppImage`, `.deb` and `.rpm`, the signed update files, and `latest.json` with 11 platform entries.
    - Every signature is by the key whose public half is in the app (key id `c13b24954dbaa1f7`), checked against `latest.json`.
  - CI on the public `main`: the rebase test failed on the Linux and Windows runners, which have no git identity of their own (git replay writes commits). The test's clone got a name and email, and a replay without an identity now says so with the commands that fix it. Then all three systems passed.
  - Never tried: an update from one published release to the next. The self-updater was dropped before any release was published (see Releases).

- [x] Phase 11: what phase 2 left of the JetBrains log, first released in `v0.1.2`.
  - **The view menu** (the eye at the right of the log toolbar), as the JetBrains log's:
    - Sort: IntelliSort (the default, `git log --topo-order`: a branch's commits stay together below the merge that brought them in) or By date (`--date-order`). The order is part of the filter, since git reads it, and is kept for every repo.
    - Show long edges (the toolbar button it replaces), Show tag names, Compact references (only the first label named), References on the left.
    - Highlight: my commits in bold, the current branch tinted.
    - Columns: Author, Date, Hash (new, off by default), CI.
    - Everything but the order is a drawing choice kept in the webview's storage.
  - **One fragment at a time.** With linear branches collapsed, a click on a dotted edge opens only that gap; the others stay collapsed, as in JetBrains. A collapsed run of one branch (a click on its edge) opens the same way instead of all of them. The filter keeps the opened gaps by their two commits (`expanded`); `graph_gap` names a dotted edge's commits and the collapsed runs on it.
  - **File-type icons** in the changed-files trees (details pane and Diff tabs): a page with a short colored tag for the kinds the team's repos hold.
  - Left out: JetBrains' "Linear" sort (it redraws merged branches as if rebased), "Show changes from parents", and the commit-timestamp switch (rows carry the author time only). Cherry-pick stays out by invariant 1.
  - The rail's +N says what it counts in its tooltip (the repo's other worktrees, under the chevron).
  - 133 tests in all. Checked in a release build on the sandbox repo (54 commits, screenshots in `output/phase11/`, not committed):
    - By date moved "feat: an idea" below "fix(topic): two", which IntelliSort keeps after its own branch. Hash, references on the left, tag names off and the tint off all drew as asked, and stayed after a reload.
    - Collapsed, the log showed 27 commits behind two dotted edges. A click on the trunk's edge opened its 24 commits (51 shown, still collapsed), and a click on the other opened the rest (54).
    - A branch collapsed by a click on its edge (49 shown, "1 collapsed") opened again from its dotted edge (54, no chip).
    - A 27-commit selection listed `.md`, `.py`, `.tsx`, `.mailmap` and `.txt` files, each with its icon.

- [x] Phase 12: hidden repos and longer Stats periods (see Repositories and Stats).
  - **Hide.** "Hide" in a repo's menu in the rail; "Hidden (N)" at the bottom unfolds them, each with "Unhide". The schedule leaves a hidden repo out of every fetch round, the unread counts, the notifications and the tray's total; the rail stops refreshing its dirty marker.
  - **Periods.** 6 months, 1 year and all time join 7, 30 and 90 days. Longer periods group by week, then by month; the Time table by month, then by year.
  - **Measured** with the stats example on a release build, read only, in-memory cache:

    | Repo, period | Commits | First read | Again |
    |---|---|---|---|
    | django, all time (since 2005-07-13, 258 months) | 35,671 | 9.7 s | 3.4 s |
    | django, 1 year | 1,646 | 1.5 s | 0.7 s |
    | ksu24.back, all time (since 2020-08-09) | 19,382 | 3.0 s | 0.6 s |
    | ksu24.back, 1 year | 4,844 | 2.0 s | 0.6 s |

    The all-time summary of django is 89 KB of JSON with 100 authors listed and 3,251 folded. Both repos are fast enough to offer the periods as they are.
  - 137 tests in all. Checked in a release build on throwaway repos with local bare origins (screenshots in `output/phase12/`, not committed):
    - **Hide.** Hiding beta left alpha alone in the list, under "Hidden (1)". ⇣ then fetched only alpha: beta's fetch state stayed empty, and the Console logged one fetch. The hidden state survived a reload, and "Unhide" brought beta back.
    - **alpha** (82 commits from 2024-09-03):
      - All time went by month (28 columns, labels from "Oct 2024" to "Oct"), with the Time table by year (2024–2026).
      - 1 year went by week (53 columns from "Dec 2025"), and the Time table by month from "from Dec 3, 2025".
      - Tooltips named "the week of Jul 6, 2026" and "November 2026".
      - The board over all time named no branch as left out.
    - **gamma** (393 commits by 115 authors since 2016): all time fit 132 months in the window's width.
      - The grid showed 30 authors and "Show 72 more" of 102. The other 13 were summed as "13 more authors", in the grid and in the Time table.

- [x] Phase 13: projects, named groups of repos with Stats across them (see Stats, "How phase 13 settled projects").
  - **Core.** `projects.rs` keeps the list. `stats::summary` and `stats::board::boards` take one repo or several, and a repo that cannot be read is named while the others count.
  - **UI.** A project's row in the rail, its menu, and the dialog that offers repos by name prefix. Its Stats have a Repo column on the board, hotspots and branches, a "By repo" time table, and per-repo splits in tooltips.
  - **Measured** with the stats example on a release build, read only, in-memory cache, over five team repos (ksu24.back, ksu24.front-new, ksu24.front-angular, ksu24.fabs_v2, ksu24.docker):

    | Period | Commits | Summary first read | Again | Boards |
    |---|---|---|---|---|
    | 90 days | 5,167 | 4.5 s | 1.9 s | 1.8 s (343 branches) |
    | All time (since 2020-08-09) | 26,682 | 6.7 s | 1.9 s | 3.4 s |

    The 90-day summary is 19 KB of JSON, the all-time one 46 KB with 84 authors.
  - 140 tests in all. Checked in a release build on throwaway repos with local bare origins: team.back and team.front share a branch, and Olga commits to team.front under another email that its `.mailmap` maps (screenshots in `output/phase13/`, not committed):
    - "New project…" on team.back offered the name "team" with both team repos checked and the others not. Created, the rail showed "team" with the two repos folded under it, above alpha, beta and gamma.
    - The board grouped feature-x as one name "in 2 repos", over its rows in team.front and team.back, with solo on its own.
    - Activity had one Olga row across the repos, its tooltip "team.back 2, team.front 2".
    - Time listed Olga at 8.0 h ("team.back 5.0 h, team.front 3.0 h"), and its "By repo" table 7.5 h and 4.5 h. Branches showed their repo.
    - Hotspots named each path's repo. A click on a team.front file opened team.front's log, filtered to it.
    - A board row opened its repo's log with the branch tip selected, also into a repo left filtered from before (it opens fresh) and into the other repo. A repo's own board still selected its tip.
    - Renamed to "squad", the project stayed open, also after a reload; deleted, its repos went back to the list.

- [x] Phase 14: insights from the code that exists (see Stats, "How phase 14 settled the code insights").
  - **Core.** `code/` holds the parts: `blame.rs` (the tip's files and their blame), `growth.rs` (month snapshots and steps), `job.rs` (the background reading) and `mod.rs` (the insights, with each tip's files, months and history kept in memory). The store gained `blame_file` and `growth_step` (schema 6), and `--example code -- <repo> [more]` times the whole read.
  - **UI.** The Stats tab's Code section has Survival (authors table, cohort bars), Ownership (folders, at-risk marks) and Growth (stacked area by language or folder, with a crosshair).
  - **Measured** with the example on ksu24.front-new (read only, in-memory cache):
    - The first look took 3.3 s, reading 3,535 files and 46 months.
    - The background read all of it in 141 s. Each look while it ran took 55–80 ms.
    - In the result, 473,940 lines are alive with a bus factor of 1, held by Oleksandr Lemeshchuk (279,843 of them; 300,391 written).
  - 149 tests in all, among them one that reads a sandbox repo through the background job end to end. Checked in a release build on the sandbox repos (screenshots in `output/phase14/`, not committed):
    - alpha read in under a second: 322 lines by three authors, and 10 quarters whose tooltips give what each wrote and kept.
    - Its folders `src`, `src/api`, `src/ui` and `docs` had a bus factor of 2. Growth went from 2024 to 2026 in three languages and two folders, and a hover named the month and its lines.
    - gamma (115 authors, 10 years) read in 3.6 s. It listed 60 authors and "55 more", with quarters labelled by year.
    - The team project showed its folders with their repo.
    - The Console logged each start and end.
    - Fixed after the check: the quarter labels sit under their bars, and a tooltip near the right edge opens to the left.

- [x] Phase 15: insights from the history (see Stats, "How phase 15 settled the history insights").
  - **Core.**
    - `stats/` gained `patterns.rs` (types and scopes, coupling, reverts and quick fixes, tests, rhythm), `lines.rs` (each commit's changed lines, read with `git log -p` and cached as hashes) and `churn.rs` (the walk that matches them).
    - The summary and both new views read the period's commits through one `period()`.
    - The store is at schema 7: `stat_commit` gained `tz` and `reverts`, and `stat_lines` is new. `--example patterns -- <repo> [more] [days|all]` times it all.
  - **UI.** The Stats tab's Patterns section (`src/stats/PatternsView.tsx`), between Hotspots and Code, has Churn, Coupling, Fixes, Tests, Types and Rhythm, with the period control.
    - Its bar charts are SVG with a hover readout per column. Rhythm reuses the Activity grid.
    - The share bars in tables now scale inside the room their number leaves. Before, most were capped at one length, and Survival's never showed.
  - **Measured** with the example (read only, in-memory cache): see the section in Stats. A project of five ksu24 repos over all time (24,572 commits) took 6.2 s cold and 1.8 s warm for the five views, and 10.6 s and 2.6 s for churn.
  - 158 tests in all, with sandbox repos for every view, churn across a rename, a project's pairs across repos, and the schema 7 migration. Checked in a release build (screenshots in `output/phase15/`, not committed), on the phase 12 sandbox plus `delta`: 122 conventional commits by three people in three time zones over four months, with tests, quick fixes, a revert and rewritten lines.
    - The store was still at version 6. It came up at 7, and alpha's Activity read again from git.
    - Churn over 6 months: 50 of 219 lines (23%), by author and folder, the last four weeks lighter. Coupling: `main.tsx` with `serializers.py` 25 times (50% and 100%).
    - Fixes: 24 of 48 feature commits quickly fixed, and Ivan's revert of a refactor named it, 26 h later. A click on a quick fix opened the Log with the fix selected.
    - Tests: 17 of 86 commits changing code, by person and scope. Types: 99% typed, a column per week, scopes with fix ratio and hours.
    - Rhythm differed between your time zone and each author's; Ivan's row showed his own grid, 49% from 20:00 to 07:00. All time re-read in 373 ms.
    - A project of delta and `delta.web` (where Olga changes the web client on her feature days) listed `src/api/views.py` with `web/src/api.ts` on 8 days, and Tests a By repo table.
    - Fixed after the check: the table bars, and the tooltips of empty weeks ("No lines added").

- [x] Phase 16: the code map (see Stats, "How phase 16 settled the code map").
  - **Core.** `code/map.rs` builds a tip's tree and maps the trunk's history onto it, once per tip, kept with the tip's other facts. `Code::map` sends it with what blame has read so far, through the same reading as `Code::insights`, and starts the same background job. `--example map -- <repo> [more]` waits for the blame and times it.
  - **UI.** The Stats tab's Map section (`src/stats/MapView.tsx`), after Code, with the period control. `mapModel.ts` holds the sums, the nodes shown, the owners and the coupling; `force.ts` the simulation. The canvas follows the display's scale.
  - **Measured**: see the section in Stats. ksu24.fabs_v2: 2,340 nodes, 239 KB, 178 ms.
  - 161 tests in all, with a sandbox repo whose map is checked node by node (a file since deleted counting toward its folder, a doc left out). Checked in a release build (screenshots in `output/phase16/`, not committed), on the phase 12 sandbox plus `epsilon`: 258 commits by five people over 18 months, a backend of four apps and a web client, a folder of 52 icons, a person who left in December 2025 and a folder deleted in March 2026.
    - The first look opened `backend` (63% of the lines). `web/` read 1,606 lines in 63 files, Ivan 74%, changed in 29 commits of 90 days, most with `auth`; `pages` changed with `backend` 22 times.
    - Choosing Maria in the legend shaded all of `grades` and most of `auth`. At the end of December 2025, `auth` was Petro's and `grades` not there yet; ▶ played the 18 months in 6.4 s and stopped at Now.
    - `icons` showed 40 files and "12 more". Show in Log filtered the Log to `web/src/pages`, and back on Stats the map, its open folders and its card were as left.
    - A project of `delta` and `delta.web` drew both trees, linking delta's `src` with delta.web's `web/src` and `web/tests`.
    - Fixed after the check: the canvas kept old pixels when the display's scale changed; the map drifted out of view when nodes left it; a chosen open folder dimmed its own entries; a person's links fanned out to everything they held; the card was missing on coming back; and the replay's lead.
- [x] Phase 17: the side-by-side diff viewer and the map's replay by week, month or quarter ("From use after v0.1.3", items 1 and 3).
  - **Core.** `diff_file` takes the viewer's options: the whole file (`--unified=1000000`) and whitespace (`-w`, `--ignore-blank-lines`). Blame keeps the day a line was written (schema 8, `blame_day`; the month table is dropped, so each repo's blame is read once more), the Code section takes its quarters from the day, and the map sends its first day and each run's day after it instead of a list of months.
  - **UI.** `src/diff/words.ts` (the changed words), `blocks.ts` (changes, folds and the side-by-side blocks) and `SideBySide.tsx`; `DiffView` holds the viewer's choices. `mapModel.ts` cuts the replay into weeks, months or quarters.
  - 161 tests in all, one for the whole file and both whitespace choices on a throwaway repo. Checked in a release build (screenshots in `output/phase17/`, not committed) on the phase 12 sandbox plus `zeta`: a test file of 140 lines with three lines added, two removed, two rewritten as three, one indented and a blank line added, and a README rewritten.
    - Side-by-side showed the five changes with their bands; F7 stepped through them with both panes in step, and the panes stayed in step scrolled from the right, at the top and at the end. Folded, the five folds read "⋯ 38 unchanged lines" and so on with git's class name, and a click on one showed the whole file. Whitespace ignored made it 4 changes, blank lines too 3.
    - The README's words were marked as PyCharm marks them ("Shows how many" against "A badge per repository counts the"), in both viewers.
    - The map of `epsilon` (re-read in 5 s) replayed 78 weeks, 18 months or 6 quarters; the end of December 2025 became the week of 29 December and then Q1 2026, and ▶ played the weeks in 9.3 s. The Code section's quarters were unchanged.
    - Measured on ksu24.front-new (read only): the map is 630 KB with days, against 585 KB with months, built in 164 ms; a week of the replay takes 0.15 ms in the UI model.
    - Fixed after the check: the toolbar wrapped "Side-by-side" under a long whitespace choice, and a selection with gaps drifted apart after its first commit (now padded level).
- [x] Phase 19: blame beside each line of both diff viewers ("From use after phase 17", item 1; see Diffs).
  - **Core.** `blame.rs`: the incremental blame parser (runs of lines and their commits, which `code/blame.rs` now sums instead of parsing on its own), the revisions of each side, the in-memory cache, and `diff_blame`, which takes the sections as the viewer shows them.
  - **UI.** `src/diff/blame.ts` (the model, labels and bands), the column in `DiffView`'s hunks, and the gutter's two columns in `SideBySide`. A diff tab opened for a blamed commit picks the file it was opened for (`DiffTab.want`). The hover card has its own state, so moving the pointer never re-renders the diff.
  - 166 tests in all: the parser, each kind of diff on throwaway repos (one commit, a root commit, an added file, a chain, a selection with gaps, a stray section, too many sections, a branch from its merge-base across a rename, whitespace), and the cache. Checked in a release build (screenshots in `output/phase19/`, not committed) on the phase 12 sandbox plus `theta`: a module written by four people over a year, renamed once, with a reindent and a branch that left before main changed the docstring.
    - Ivan's commit, side by side: the left side read Olga, Ivan, Olga, Maria from December 2025 to January 2026; the right side added Ivan's lines in the link color. The four lines he only reindented were his, and with whitespace ignored they were Maria's again and the diff had one change.
    - Hovering the left side's third line named Olga's first commit and its path then, `app\grades.py`. A click on Maria's run selected "feat(grades): the letter scale" in the Log. Alt+click on Olga's opened that commit's own diff of `app\grades.py`, 20 added lines, all its own.
    - The branch compared with `origin/main` blamed its left side at the merge-base (Olga's docstring, not Petro's later one). The added lines read Maria, 2026-08-23. Turning blame off brought the gutter back to 110 px.
    - A selection with a gap in `zeta` blamed each commit's section on its own.
- [x] Phase 21: compare any two commits or branches ("From use after phase 19"; see Diffs).
  - **Core.** `DiffSpec::Between { from, to }`: the files and a file's diff from `git diff from to`, blame at `from` and `to`. `Compare` and `Between` share one file lister.
  - **UI.** `src/ComparePicker.tsx`; "Compare with…" in the branch menu; "Compare these two" in the log's row menu when two commits are selected; the kind switch and ⇄ in the diff tab. A diff tab's file list is kept with the spec it was read for, so a switched tab never picks from the last list.
  - 166 tests in all; the comparison and blame tests gained `Between` both ways round, a missing ref and an option in place of a ref. Checked in a release build (screenshots in `output/phase21/`, not committed) on `theta`:
    - "Compare with…" on `feature/retakes` listed `main` (checked out), `origin/main` and `origin/feature/retakes`; "mai" narrowed it to the first two and Enter compared with `main`.
    - All differences showed main's later docstring on the left, blamed to Petro, and the branch's `retake_allowed` on the right, blamed to Maria. Since they parted left only the branch's change, the left side at the merge-base. ⇄ made it main's changes since it left the branch: the docstring alone, now on the right.
    - Two commits picked newest first in the Log compared older to newer: `grades.py` deleted and `marks.py` added, as git sees a rename with most lines changed.
  - **Differs from the plan:** the kind switch sits in the file's row, beside its path, and the toolbar row shows the two sides with ⇄ between them instead of the label: on a diff 820 px wide the label and the switch did not both fit. The plan's check expected main's docstring on the right for main against the branch; it is on the left, since main has it.
- [x] Phase 22: copy a link to a line ("From use after phase 19"; see Diffs).
  - **Core.** `blame::diff_sides` (each section's two commits, through blame's own `revisions`) and `blame::on_origin`; the commands `diff_sides` and `commit_on_origin`.
  - **UI.** `src/diff/links.ts` (the pick, the link, `path:line`, the picked text), `src/diff/LineMenu.tsx`; the numbers of both viewers pick lines, which are marked on the numbers and with a bar on their rows. `links.ts` carries its own cases, which a check build runs from the console as `__refrailChecks.links()`: an empty list when all pass.
  - 167 tests in all, one new: each side's commit for one commit, a chain, a selection with gaps and a comparison, an option refused, and whether origin has a commit (pushed, under a pushed one, local only). Checked in a release build (screenshots in `output/phase22/`, not committed) on `theta` with `refrail.github` set to `team/theta`, a fake token and a GitHub address that answers nothing:
    - The console cases passed (a path with a space and `#`, Cyrillic folders, ranges, Shift+click across sides).
    - In Ivan's "the pass mark is 50 now": the added line copied `…/blob/5b94a7d6…/app/marks.py#L20`, the removed one `…/blob/5d8fb2bc…/app/marks.py#L20` (its parent), lines 19–20 `#L19-L20`, `app/marks.py:19-20` and the two lines' text.
    - The chain of the rename and the next commit: the removed `return exam` copied `…/blob/01cc7a1c…/app/grades.py#L15`, the old name at the oldest one's parent.
    - A local commit's menu said "Not on origin yet". Side by side, a click and Shift+click on the right numbers picked lines 12–15, marked in the gutter and the pane, and copied `#L12-L15` and the four lines.
    - A link of this form to refrail's own repo on github.com answered 200, and one to a missing file 404.
  - Fixed after the check: a menu opened at once after another kept the first one's commit (it is now keyed by its lines), and a second click before the next render did not extend the first.
- [x] Phase 23a: moved lines ("From use after phase 19"; see Diffs).
  - **UI only.** `src/diff/moved.ts` matches each section's runs of removed lines against its runs of added ones: the longest diagonals of equal lines first, each line used once, a run kept only when it appears once on each side.
  - Both viewers color the pairs, drop their word marks, tag a run's first line and jump to its other end. Unified scrolls to the row; side by side scrolls that side's pane. Either way the line is outlined for a moment. `moved.ts` carries its own cases, run as `__refrailChecks.moved()`.
  - 167 tests in all, none new: nothing changed in the core. Checked in a release build (screenshots in `output/phase23/`, not committed) on a new sandbox repo, `iota` (`output/tools/p23-sandbox.mjs`). Its second commit moves the 12-line `summary` below `body` and `footer` and edits the header's line.
    - The console cases passed: a move found at both ends, two lines below the floor, three short lines below the character floor, a run added twice, and a reindented run that pairs only with whitespace ignored.
    - Unified: 24 moved lines, 12 at each end, tagged "Moved to lines 26–37" and "Moved from lines 6–17", none with word marks. The header's line stayed a change with its word marked, and the two empty lines that went with the function a plain removal and addition: 3 changes. The first tag scrolled to line 26 and outlined it.
    - Side by side: the same 12 and 12, both tags in view, and the left tag outlined the right side's `def summary`. With the left pane scrolled 200 px to the right, the tag stayed at its visible edge.
  - Fixed after the check: side by side, a row is as wide as the longest line, so a tag at the row's right end sat out of view. It is now sticky to the pane's visible right edge. A jump in a diff that already fits gave no sign, so both viewers now outline the line they jump to.
  - **Differs from the plan:** a click on a moved line picks it (phase 22), so the jump is on the tag at the run's first line; hovering any moved line names the other end.
- [x] Phase 23b: pictures in diffs ("From use after phase 19"; see Diffs).
  - **Core.** `picture.rs`: `at_side` reads one side's picture at the commit `blame::diff_sides` names, after `git cat-file -s` checks the size. It gives the bytes, too big (with the size) or absent (a root commit's left side). The command `diff_picture` returns the bytes as a raw `ipc::Response`, empty for absent.
  - **UI.** `src/diff/PictureDiff.tsx`: each side reads its bytes, makes a blob URL of the extension's type and shows it in an `<img>` on a checkerboard, with the pixel size from the loaded picture and the byte size. Unified draws it in place of "Binary file". Side by side draws the pictures in place of the viewer when every patch of the diff is a picture.
  - 170 tests in all, three new: each side's bytes for a changed png, an added svg and a deleted gif, a side the patch does not have refused, a root commit's absent left side, a picture over the cap, and the extensions. Checked in a release build (screenshots in `output/phase23/`, not committed) on `iota`'s third commit, which redraws `img/logo.png` larger, adds `img/chart.svg` with a `<script>` that sets the window title, and deletes `img/old.png`:
    - Unified: `logo.png` was 64 × 48 px and 6.4 KB on the left and 96 × 72 px and 14.8 KB on the right, as git's 6,533 and 15,201 bytes. `chart.svg` was 120 × 80 px on the right only, its one line of text under it, and the window title stayed "refrail": the script never ran. `old.png` was 32 × 32 px on the left only.
    - Side by side: the same pictures in place of the viewer. Under the svg, "Its text changes are in the Unified viewer."
    - With blame on, the png diffs asked for no blame; the svg's text line was blamed to Olga. The moved-lines check of 23a gave the same results in this build.
  - **Differs from the plan:** git sees an svg as text, so it would never have reached the picture view. An svg is drawn as pictures whether git calls it binary or not: unified keeps its text diff under the pictures, and side by side points to the Unified viewer for it. A diff with no text in it is no longer blamed: a picture's blame is noise.
- [x] Phase 24: a file's history ("From use after phase 19"; see Diffs).
  - **Core.** `history.rs`: `file_history(repo, rev, path)` reads `git log --follow -M --name-status -z --no-relative` up to `rev` (HEAD, a commit id or a full ref name, never an option or a range) into entries of commit, author, email, time, subject, status, the path then and, for a rename, the old path. A merge git shows without a diff keeps the path of the commit after it. The command `file_history`.
  - **UI.** `src/diff/HistoryView.tsx`: the list (rows of 40 px, only those in view drawn) and `DiffView` beside it, without its file column (`hideFiles`) and given the entry's file rather than looking it up, so a commit that does not change the file never shows another one. `DiffView` gains the History button (`onHistory`); `FileTree` a right-click hook, which the details pane uses for "Open the diff" and "Show history"; the map's file card "Show history" (`onShowHistory`, through Stats, opening the repo first from a project).
  - **Measured** (read only): `ksu24.back`'s `src/changelog/CHANGELOG.md` has 1,174 commits now, not 763, read whole in 0.19 s (198 KB); `django/db/models/sql/query.py`, 590 commits, in 0.30 s. So the cap is 5,000, not 1,000: the busiest file of the author's own repos would have been cut.
  - 175 tests in all, five new: a file renamed once listed under both names (and from an older revision, under its old name only), a file deleted and added again (A, D, A), a path that never existed (an empty list), options and ranges refused, and a merge without a diff. Checked in a release build (screenshots in `output/phase24/`, not committed) on `theta`'s `app/marks.py`:
    - The details pane's menu on the docstring commit opened "History: marks.py": 7 commits, from Petro's docstring down to Olga's "average and final grade", added as `app\grades.py`. The four older rows show their path; the rename row shows `app\grades.py → app\marks.py`.
    - ↓ stepped through all seven with blame each time (Olga, Ivan, Maria, Petro as each commit had it). The rename showed as "renamed from app\grades.py", "No changes to the content". The older commits showed `app\grades.py`. Home went back to the top. The history was read once for the whole walk (counted from the page's IPC requests), and the viewer stayed unified.
    - "History" in the diff of "the pass mark is 50 now" opened its history up to that commit: 6 commits. The map's card for `app/marks.py` offered "Show history", which went back to the first tab: the trunk's tip is the same commit. With both open, the tabs read "History: marks.py @ 84c461d7" and "@ 5b94a7d6".
  - **Differs from the plan:** the cap (above). The plan's "under the list" is beside it, as its UI part says. A history is read up to the revision it was opened from, not HEAD, so a file deleted since or living on another branch still has one. Page Up/Down, Home and End step too, and a double-click selects the commit in the Log.
- [x] Phase 25: a lines' history ("From use after phase 19"; see Diffs).
  - **Core.** `history.rs`: `line_history(repo, rev, path, start, end)` reads `git log -L<start>,<end>:<path> --no-color --no-ext-diff --no-textconv` up to `rev` with `SLOW` as the timeout. Each commit's patch is parsed by the diff parser into a `FileDiff` of one section; its status and path come from the patch (added, deleted, renamed or modified). The range is checked (from 1, the end not before the start); git refuses a range past the file's end. The command `line_history`.
  - **UI.** The lines menu of both viewers (`LineMenu`) offers "History of this line" or "History of these lines" once the picked side's commit is read. `HistoryView` reads either kind; a lines' history names its range in the tab ("History: marks.py:24–27") and the header ("lines 24–27 at 5b94a7d6"). `DiffView` takes a given diff (`given`), so each entry is drawn from what the history read, with no second read.
  - **Measured** (read only, `ksu24.back`): `src/config/components/app.py` lines 1–17, its busiest file, gave all 1,113 commits in 0.30 s (716 KB of patches), and 201 of them in 0.25 s; `researching.py` ranges took 0.20–0.38 s. So the cap is 1,000, not 200.
  - 177 tests in all, two new: a function changed in three commits, then pushed down by lines added above it in a fourth, lists the three with only its hunks; a bad range is refused; and lines followed across a rename. Checked in a release build (screenshots in `output/phase25/`, not committed) on `theta`'s `app/marks.py`:
    - Unified, the diff of "the pass mark is 50 now": lines 24–27 picked on the right numbers, right-click, "History of these lines". 2 commits: Ivan's reindent (the four lines removed and added again) and Maria's "the letter scale", which added them to `app\grades.py`. Blame on in both.
    - Side by side, the diff of the docstring commit: lines 12–16 picked on the gutter (a click, Shift+click). 3 commits: Olga's "an empty exam counts as zero" (`return exam or 0`), Ivan's decimals and Olga's first commit, which added the five lines. ↓ stepped through them with blame each time.
  - **Differs from the plan:** the cap (above). The lines are those of the side they were picked on, the left side's at the old revision, not always the right side's. `letter()` was written by Maria, not Olga, so its history is Ivan's reindent and Maria's change; final_grade's lines show Olga, Ivan and Olga. The rest of the file stays folded in a lines' history: its diffs hold only those lines.
- [x] Phase 26: search the code's history ("From use after phase 19"; see Log).
  - **Core.** `graph/filter.rs`: `LogFilter.search` (`message`, `added`, `changed`; a missing one reads as `message`) turns the text of the matching pass into `-S<text>` (with `--pickaxe-regex` when regex is on) or `-G<regex>` (a plain text escaped into an extended regex). `--regexp-ignore-case` reaches both, and a hex text is a commit id only for messages. `graph::narrow_watched` reads the pass as a stream, reporting each commit found. `git.rs`: `Git::cancel_on(flag)`, which a stream's watchdog looks at every 100 ms (`CANCEL_TICK`), killing git with `GitError::Cancelled`; a stream cancelled while it waited for its turn never starts.
  - **UI and commands.** A mode button in the search box ("Msg", "±", "Δ") with a menu of the three; the placeholder follows the mode. While a code search runs, the toolbar counts "searching: 296 found, 5 s" from `graph-search` events (at most one per 200 ms). The Log's load effect calls `graph_cancel` with the view it asked for when the search changes or the repo does, and the running pass of that view is stopped.
  - **Measured** (read only): `git log -S<word> --format=%H --all` took 19.4 s on `ksu24.back` (20,833 commits, 736 found) and 35.5 s on django (53,210 commits, 1,304 found); `-G` took 24.8 s and 47.5 s. Well under `SLOW` (180 s), so it stays.
  - 180 tests in all, three new: a word added, moved within the file, left alone and removed (`-S` finds the add and the removal, `-G` the move too), with literals escaped, regexes, both cases, messages unchanged and hex texts not taken for ids in the code modes; progress counted 1, 2, 3 and a cancelled search giving no view; a stream cancelled mid-run and one cancelled before it started. Checked in a release build (screenshots in `output/phase26/`, not committed):
    - `theta`, match case off: "letter" in messages gave 1 commit (Maria's letter scale), added or removed and changed lines 2 (Petro's docstring, which says "letters", and Maria's). "bound" gave Maria's only for added or removed and Ivan's reindent too for changed lines; "BOUND" with match case on, none. Each as `git log` gives it from the shell. Escape went back to all 9 commits, the mode kept.
    - A local clone of django in the scratchpad (52,645 commits): "QuerySet", added or removed, counted 72 found at 2 s and 296 at 5 s. Escape brought back the full history in 0.56 s, and no git with `-SQuerySet` was left running. Run again to the end: 2,530 commits in 36.7 s, as `git log` gives from the shell (37.7 s).
  - **Differs from the plan:** the plan's "letter" does not tell the modes apart in `theta` (no commit moves it), so "bound", which Ivan's reindent moved, does. Cancelling is explicit (`graph_cancel` from the view that asked) rather than any newer load of the repo, so the branch list's own loads never stop the Log's search.
- [x] Phase 27: live worktrees ("From use after phase 19"; see Diffs).
  - **Core.** `worktree.rs`: `dir` takes the worktree only when `git worktree list --porcelain` names it. `files` parses `git status --porcelain=v2 -z --branch --untracked-files=all` (renames and copies with their old path, conflicts as modified, `?` for untracked). `file_diff` runs `git diff-index -p <HEAD or the empty tree> -- <paths>` with the viewer's options, or `git diff --no-index -- /dev/null <path>` (exit 1 is a diff) for an untracked file, noted "untracked: not added to git yet". `status` gives a fingerprint (a hash of the raw status and each listed file's size and modified time), the file count, branch, HEAD, origin's trunk with ahead and behind (`rev-list --left-right --count`, cached per pair), and the newest modified time. `diff_blame` blames the left side at HEAD and the right side on disk (`git blame --incremental`, the zero commit renamed "Not committed yet"); an untracked file is one uncommitted run dated by its modified time, as git dates such lines. `diff.rs` gains `DiffSpec::Worktree { path }`, and `blame.rs` and `picture.rs` read it. `discovery.rs` keeps the count behind the dirty marker (`Worktree.changes`). The command `worktree_status`.
  - **UI.** The rail's menus offer "Changes" (`openChanges` in `App.tsx`, which opens the repo first when it is not the open one). `DiffView` polls `worktree_status` every 2 s while it is mounted and the document is visible (a timer chained after each answer, so calls never pile up); a new fingerprint bumps a counter that the list, the file and the blame read again on, quietly. The header is `LiveLabel`; an empty list says "No uncommitted changes: the worktree matches HEAD."
  - 184 tests in all, four new, in a sandbox repo with a bare origin and a linked worktree one commit ahead: porcelain v2 parsed (each kind of entry); a staged change, an unstaged one, a `git mv`, a deletion, an untracked file, an ignored one and a file only touched, listed (all but the ignored and the touched one), each diffed, blamed ("Test" and "Not committed yet") and the status read, with the index's bytes and modified time the same and no lock left, while porcelain `git diff HEAD --stat` in the same state does change the index (the control); the fingerprint follows an edit and a touch; another folder and paths outside the worktree refused. Checked in a release build (screenshots in `output/phase27/`, not committed) on a sandbox worktree of `theta` on `feature/retakes`:
    - Opened clean from the worktree's right-click menu: "0 files", "feature/retakes 1 ahead, 1 behind origin/main".
    - `app/marks.py` edited from the shell (a constant added, a line changed): listed 0.9 s after the save and its diff shown at 1.5 s, without a click; blame on, the two new lines "Not committed yet" and the rest by Olga and Maria.
    - `app/rules.md` created: listed as untracked at 1.9 s, its four lines shown as added and blamed as not committed yet, dated today.
    - `marks.py` edited again while on screen: the new line shown at 2.8 s; sampled every 20 ms, the diff never emptied and the blame column never left.
    - Polling: 3 `worktree_status` requests in 6 s on the tab, 0 in 6 s on the Log tab, and 2 in 4.5 s after coming back.
    - The worktree's index (`.git/worktrees/theta-retakes/index`): the same SHA-256 and modified time before opening the tab and after all of the above, and no `index.lock`.
    - `theta`'s own checkout from the repo's menu: "Changes: theta (main)", "main 0 ahead, 0 behind origin/main", "No uncommitted changes: the worktree matches HEAD." The rail's dots: "2 uncommitted changes" on the worktree, "7010 uncommitted changes" on the django clone made with `--no-checkout`.
  - **Differs from the plan:** the diffs come from plumbing `git diff-index`, not `git diff HEAD`: measured, porcelain `diff` rewrites the index after a file is only touched even with `GIT_OPTIONAL_LOCKS=0`, which the plan took for safe. The list comes from `git status --porcelain=v2` (it refreshes in memory only), since `diff-index --name-status` lists touched files as modified and the untracked ones would be a second call. An untracked file is diffed by `git diff --no-index`, so git decides what is binary. The polling check counts the IPC requests, because the Console logs operations, not read-only calls. The main checkout's "Changes" is in the repo row's menu, since that row is the main checkout. The header leaves the file count to the list's head. The dot counts status entries, not files.
- [x] Phase 28: viewed files ("From use after phase 19"; see Diffs).
  - **Core.** `FileChange.version` (left out of the JSON when there is none). The listings read `--raw --no-abbrev` where they read `--name-status` (`git log` for commits, `git diff` for comparisons), in the same order, and `parse_change_tokens` reads both forms; a file's version is its right blob, or its left one when deleted. Folding commits into one change keeps the newest version, also for a rename changed again. A worktree's files get `disk_version`: size and modified time in ms, or "deleted".
  - **UI.** `diff/viewed.ts` keeps the ticks (`refrail.viewed` in local storage) keyed by repo id, `tabKey(spec)` and path. `FileTree` takes `viewed` and `onViewed`, and keeps its folders open when the same paths are read again. `DiffView` takes the refs `version` from `App`, so a comparison's list, file and blame are read again when the refs move.
  - 185 tests in all, one new: a branch that changes a file, deletes one, renames one and then changes it, with main moved on; the comparison, all differences and the three commits as one change each list their files with the blob `git rev-parse <rev>:<path>` gives (the base's for a deletion). The worktree test checks each file's size and time, and "deleted". Checked in a release build (screenshots in `output/phase28/`, not committed) on `theta`, `feature/retakes` compared with `origin/main` from the branch menu, with `app/rules.md` committed on the branch first so it has two files:
    - "Viewed" in `marks.py`'s header: ticked, dimmed, "1 of 2 viewed", and `rules.md` opened. `rules.md` ticked in the list: "2 of 2 viewed"; `marks.py` opened again shows the fold bar.
    - A sandbox commit on the branch changing `marks.py`: the list was read again before the check could look (the refs watcher's event, no ⟳ needed); `marks.py` unticked with its diff open again ("3 changes" now), `rules.md` still ticked, and only its tick left in storage.
    - The app stopped, rebuilt and started again: the comparison opened anew shows "1 of 2 viewed", `rules.md` ticked and folded.
  - **Differs from the plan:** no ⟳ is needed: the tab already reads its list again when the refs watcher reports a move, which the plan did not count on. A deletion's version is the blob it deleted. Ticking from the header moves on to the next file not viewed, since the tab shows one file and a folded one would leave the pane empty. A stale tick is removed, so a file that changes back stays unticked.
- [x] Phase 29: will it merge cleanly ("From use after phase 19"; see Stats and Operations).
  - **Core.** `merge.rs`: `check(repo, trunk, branch)` runs `git merge-tree --write-tree --name-only --no-messages -z` with `GIT_OBJECT_DIRECTORY` set to a new folder under the temp directory and `GIT_ALTERNATE_OBJECT_DIRECTORIES` to the repo's objects (`rev-parse --path-format=absolute --git-path objects`, the common folder for a linked worktree); the folder is removed when the check ends, however it ends. Exit 0 with a tree id is clean; exit 1 with a tree id lists the conflicting files; anything else is an error. Answers are kept in memory per repo and pair of commit ids (never names, which move), at most 2,000. `check_all` runs several within the local git limit, each answer on its own. `describe` words the answer for a plan; `plans::merge_fact` puts it in the rebase plan and in finalize's "behind" block. The command `merge_checks`.
  - **UI.** The board's "Merges" column (`MergeMark`), filled by one `merge_checks` call after the board is drawn, for the branches both ahead and behind.
  - 186 tests in all, one new: a clean branch, one clashing in two files (both listed) and one main already has, with `count-objects -v` and `for-each-ref` the same before and after and no folder left; an unknown branch fails on its own among several; an option in place of a revision is refused; by commit id the answer is kept, by name it is not. The finalize and rebase tests now also check the "Merges cleanly" fact. Checked in a release build (screenshots in `output/phase29/`, not committed) on a sandbox repo, `kappa`, with a bare origin: `feature/clean` adds a file, `feature/clash` changes `marks.py` and `limits.py`, and main changed both after they left:
    - The board: `feature/clean` ✓ ("Merges into origin/main without conflicts"), `feature/clash` "2 conflicts" ("limits.py", "marks.py"), answered 0.1 s after the board was drawn. `git merge-tree` from the shell gives the same.
    - "Behind 1" on `feature/clash`: the finalize plan is blocked, with "Conflicts with origin/main in 2 files: limits.py, marks.py." above the block.
    - Rebase from the branch menu: `feature/clean` says it merges cleanly, with the replay caveat; `feature/clash` warns of the two files.
    - `kappa`'s `count-objects -v` and `for-each-ref`: the same hash before and after; no `refrail-merge-*` folder left in the temp directory.
  - **Differs from the plan:** a conflict is a warning, not a fact, so it stands out in amber in the plan. Branches already in the trunk or containing its tip are answered without git. A project's board has no Merges column (its operations live in each repo's own Stats). An exit code of 1 alone is not trusted: git also exits 1 for a revision it cannot merge, so the tree id must come first.
- [x] Phase 30: the team's commit rules at Finalize ("From use after phase 19"; see Operations).
  - **Core.** `plans::rules_warnings`, called in `finalize` right after the authors are read, so a plan blocked as behind carries them too. `own_commits` reads the branch's non-merge commits the trunk lacks with one `git log --no-merges --format=%H%x00%s%x00%B%x01` (at most 500); the trunk's last 200 are read the same way, and a body counts as timed when `stats::spent::values` finds a `time:` line in it. `conventional` is the hand parser of the subject rule. Warnings name at most five commits, then "and N more".
  - 188 tests in all, two new: the subject rule over good and bad subjects (`feat!:`, a scope with a slash and `revert: "…"` pass; a missing space, an empty or doubled scope, a capital or unknown type, a space before the colon or the scope fail); and a finalize over a branch with two bad subjects and two commits without `time:`: on a trunk where 3 of 4 commits have the line both warnings come and the plan runs, on a trunk with none only the subject warning. The clean-branch finalize test now checks that there is no warning. Checked in a release build (screenshots in `output/phase30/`, not committed) on a sandbox repo, `lambda`, with a bare origin and every main commit timed:
    - `feature/tidy` ("refactor(marks)!: name the limits" with a `time:` line): the Finalize dialog has no warning.
    - `feature/style` ("feat(marks): retakes", "Fixed stuff", "fix: no time here", "wip"; the first two timed): two amber warnings, "2 of 4 commits do not start with type(scope): 097dc96b "wip", 7780c661 "Fixed stuff"." and "2 of 4 commits have no time: line, which 100% of origin/main's last 3 commits have: 097dc96b "wip", bd59c1f7 "fix: no time here"."
    - Run: all four steps passed and origin's main moved to `097dc96b`.
  - **Differs from the plan:** the warnings also stand above a plan blocked because the branch is behind. They name at most five commits, by short id and subject, rather than every one. The subject rule needs a space after the colon and text after it. The doc comment of `handoff`, which phase 29 had left above `merge_fact`, is back on its function.
- [x] Phase 31: cherry-pick onto a branch, without a checkout ("From use after phase 19"; see Operations).
  - **Core.** `ops::Request::CherryPick { commits, onto, push }` and `plans::cherry_pick`. `read_picked` reads the commits with one `git log --no-walk=unsorted`; `run_order` puts them oldest first, or finds a gap or a fork; `same_change` is `git cherry <branch> <newest> <parent>`; `pick_handoff` is the prompt for a checked-out branch. `merge::pick` is phase 29's merge-tree with `--merge-base`, its answers kept per base too; `merge::listed` names the first five files for both. The replay step's message about a missing identity now speaks of new commits, not rebased ones.
  - **UI.** "Cherry-pick onto…" in the log row menu (disabled while part of the selection is not loaded); the dialog's branch select and Push box (`PickForm`); `branches::pickTargets` orders the branches as the tree does.
  - 190 tests in all, two new, and the merge test extended with picks: one commit, then a run of three given newest first, onto a branch with a commit of its own: copies with the same patch ids, oldest first, the push landing on origin, every other ref, HEAD and the index file the same; then a gap, a trunk, no branch chosen, an unknown branch, a branch that has the commits, an unknown commit, a merge commit and an already-copied change are each blocked, a checked-out branch offers the hand-off with `git cherry-pick`, a run with one change already there is warned and copies the other, and a conflict is warned and its run fails with no ref moved. Checked in a release build (screenshots in `output/phase31/`, not committed) on a sandbox repo, `mu`, with a bare origin: two fixes on main after `feature/retakes`, `feature/clash` (its own change to the same line of `marks.py`) and `feature/wt` (checked out in a linked worktree) branched off:
    - "fix(marks): round half up" onto `feature/clash`: "It conflicts with feature/clash in 1 file: marks.py." Run: both checks passed, the replay stopped with "no ref was changed", and `feature/clash` stayed at `1fe975b5`.
    - The same fix onto `feature/retakes`: "It applies cleanly"; the run moved it from `c450ed98` to `05d1c237`, and the Log showed the copy above `origin/feature/retakes`. The Console listed exactly the plan's commands, the failed replay in red.
    - Both fixes, Ctrl-clicked: "Cherry-pick these 2 onto…". Onto `feature/clash`: "2 commits are copied … oldest first" and "Together they conflict with feature/clash in 1 file: marks.py." Onto `feature/retakes`, once both had been copied there one at a time: "nothing to copy". A fix and "feat(report): a report", with a commit between them: "pick one run at a time".
    - `feature/wt` listed, disabled, "checked out in …/mu-wt".
    - "fix(marks): cap marks at 100" onto `feature/clash` with Push: four steps, and origin's `feature/clash` moved from `1fe975b` to `4438200`, as the local one did.
    - Found and fixed in the check: a right-click just after opening the repo, before its branches were read, came with no branch chosen (the form now takes the first one when they arrive); a checked-out branch's folder stretched the select, wrapping the Push box over three lines (the select has a fixed width now).
  - **Differs from the plan:** a run gets the merge-tree fact too, read as one change. A commit the branch already has by ancestry is blocked, and so is a pick whose every change is already there by patch id: git replay drops such a commit, and with nothing left to copy it would print no update. The history's first commit is blocked (it has no parent to copy it from), and at most 100 commits are picked at once. With Push ticked, an origin branch ahead of the local one blocks the plan instead of failing after the replay. The checked-out case is reachable only when a branch got checked out after the dialog was drawn, since the select disables it.
- [x] Phase 32: pull request review comments in compare tabs (see GitHub).
  - **Core.** `github::query::REVIEW_THREADS` and `parse_review_threads` (the head commit, the threads, the next page); `Github::review_threads` keeps them per repo and pull request while they are under a minute old and the head is the same. The command `github_review_threads(path, head)` finds the open pull request of the branch's name and says whether the compared head is its head commit.
  - **UI.** `src/diff/review.tsx`: `placeThreads` (at their lines, or listed with why), `ReviewMark`, `ReviewList` and `ThreadCard`; markers in both viewers, the range stripe, the file list's count.
  - 192 tests in all, two new: the parser on a fixture (a thread on each side, resolved, outdated, a range), and the fake GitHub server answering the query, asked once per head. Checked in a release build (screenshots in `output/phase32/`, not committed) against a fake GitHub server with pull request #7 on `theta`'s `feature/retakes` and four threads:
    - `origin/main...origin/feature/retakes`, at the pull request's head: `marks.py` has "💬 1" at base line 20 (the removed `return grade >= 50`), "💬 2" at line 28 with a stripe on 27–28, and a dimmed "💬 2" at line 6 (resolved), in the unified and the side-by-side viewers; the file list shows "💬 5" and "💬 1". The range's card shows `<b>passed</b>` as written. `rules.md` lists its outdated thread, "outdated, was line 3", with the code fence as plain text.
    - After a commit on the local branch, `origin/main...feature/retakes` lists all three of `marks.py`'s threads under "#7 ↗ 3 review threads on this file for 0536bf2d; the branch has moved since", with no markers.
    - The two tabs asked GitHub for the threads once.
    - Found and fixed in the check: "#7 ↗" and "Open on GitHub to reply" were drawn as gray default buttons, since refrail has no global style for link buttons; they are link-colored text now.
  - **Done when**, checked read only through `gh api graphql` on public pull requests rather than in refrail, which would need a real token in a check build: a RIGHT thread's `line` is the head file's line (cli/cli#15252: line 472 of `internal/identity/helpers.go` at the head is the line its hunk ends on), and a LEFT thread's is the merge base's (python/cpython#163139: lines 11 and 293 of `Lib/shlex.py`). That is how a "Since they parted" tab numbers its two sides.
  - **Differs from the plan:** the pull request is found by the branch's name, so a local branch and its origin copy both get it. A thread whose line is outside the diff's hunks is listed too, as "line N, not in this diff". "All differences" tabs show no threads. A thread shows its first 50 comments and "and N more on GitHub". The file list counts each file's comments.
- [x] Phase 33: CI logs, from GitHub Actions and Woodpecker (see GitHub).
  - **Core.**
    - `src-tauri/src/cilog.rs`. `source_of` tells a GitHub Actions job (its `detailsUrl`, `/actions/runs/<run>/job/<job>`, or the check run's `databaseId`) from a Woodpecker pipeline. `plain` removes ANSI codes (CSI and OSC) and keeps what follows the last carriage return. `actions_sections` splits a job's log at `##[group]Run`, "Post job cleanup." and "Cleaning up orphan processes", and turns `##[error]` and the other markers into words. `read_tail` keeps the last 50 MB of a job's log, `share` divides 50 MB among the steps, and `CiLogs` keeps finished logs.
    - `Github::actions_log` takes the redirect without following it (`max_redirects(0)`) and asks the storage host with no token.
    - `src-tauri/src/woodpecker.rs`: the address, the pipeline parser, `read_log` (a step's log taken entry by entry, however long), a `Tokens` trait over the keychain (in memory for tests), and a client that refuses plain HTTP to a real host and every redirect, two requests at a time.
    - Commands `ci_log`, `ci_log_sources`, `woodpecker_save_token`, `woodpecker_token_saved` and `woodpecker_forget_token`. A Finalize plan's check `Link` carries its check, so the dialog can open the log.
    - `examples/ci_log.rs` reads one check's log, as the app does, from a check's page.
  - **UI.** The popover of `CiMark` (`src/github.tsx`); `src/ci/CiLogView.tsx` (a virtual list of sections and lines, find, the problem box); `src/WoodpeckerDialog.tsx`; "Show log" in the Finalize dialog.
  - 198 tests in all, six new, and the check-run parser test reads `databaseId`:
    - GitHub's redirect followed without the token (the storage host sees no `Authorization`), the failing step first;
    - a Woodpecker pipeline and two steps' logs;
    - a Woodpecker token refused for a host it was not saved for, and plain HTTP refused for a real host;
    - the 5 MB tail, and the budget kept for the failing steps first;
    - a pipeline's address, and plain HTTP refused;
    - base64 log lines, and a workflow's steps picked by a pid.
  - Checked in a release build (screenshots in `output/phase33/`, not committed) against three fake servers: GitHub (GraphQL and REST), a log storage host, and Woodpecker, which answers only `wp-sandbox-token`. `theta`'s `feature/retakes` has a failed Actions job, a running one, a failed Woodpecker build and a passed preview; a new `feature/red-ci`, one commit ahead of main, has the same.
    - The ✗ mark's popover: tests "Show log", lint (●) "Show log", the Woodpecker build "Add a token…", the preview only "Open ↗".
    - The tests log: "failed in Run python -m pytest -q", 140 lines, open above the folded steps; `FAILED` and "Error: Process completed with exit code 1." marked. "assert" found 4 times and Enter went to the second; Ctrl+F focused the find box.
    - The running lint job: "GitHub serves a job's log once the job ends; lint is still running, so watch it in the browser."
    - The token dialog: a wrong token was "turned down", and the right one "Saved: the token is maria's." The build's log: "failed in test", the test step open and ending in "Error: exit code 2", then clone, lint and the skipped deploy, folded.
    - Finalize of `feature/red-ci`: blocked by CI, each check's link with "Show log"; the Woodpecker one closed the dialog and opened the log.
    - "Woodpecker token…", then Forget: "Forgotten: no token is saved for this server." ⟳ then asked for a token again, with the last log still shown under it.
    - The fake servers' log: the storage host was asked with no `Authorization`, Woodpecker got only its own token, and no Woodpecker request went out while no token was saved. Windows Credential Manager listed the token's entry while it was saved and none after Forget (`cmdkey /list`).
    - Found and fixed in the check: two tabs of one check on two commits had the same title (they name the commit now), and the find box squeezed the check's name to a few letters (the box gives way first now).
  - **Done when.**
    - GitHub Actions: `cargo run --example ci_log -- https://github.com/cli/cli/actions/runs/47558128220/job/145792945674` read a public failed job with the author's GitHub token, through api.github.com and its redirect. It came out as "✗ Run go mod tidy -diff (failure, 141 lines)" first, then the five other steps, ending in "Error: Process completed with exit code 1."
    - Woodpecker: the routes, the `Bearer` header, the base64 lines and the pids were checked against the source of the version the team runs (3.18.1, from its `/version`, read without a token). Reading a real pipeline waited for the author's token (stop and ask).
    - Woodpecker, real (2026-12-07): the author saved their token in the app (build `28e7c7f`), and `cargo run --example ci_log -- https://ci.ksu.ks.ua/repos/7/pipeline/<n>/1` read the team's pipelines with it. 388, finished, came out as its nine steps with their lines in 0.3 s (clone's `git fetch` and `git lfs checkout` among them). 390, held for approval like 384, 386 and 389, came out as seven `blocked` steps with no log, in 0.1 s.
    - Found in that check and fixed after it: a pipeline held for approval said "running", as if its log would come by itself. It says "waiting for approval" now (see "CI logs"), with one more test, 201 in all.
  - **Differs from the plan:**
    - The number after the pipeline in a Woodpecker address is a workflow's or a step's pid, not a step id; the step ids come from the pipeline.
    - A click on the mark opens the popover instead of the browser, and "Show log" in the Finalize dialog closes it.
    - GitHub serves no log of a running job, so a running Actions job says so; ⟳ reads a running Woodpecker step again.
    - Log tabs are per repo, closed on a repo change like the compare tabs.
    - The budget keeps the failing steps first (5 MB then; see Limits for the 50 MB one, 2026-12-28: a noisy step that had passed left the running step's log empty).
    - A saved token can be forgotten from "Woodpecker token…" in the log's head (`woodpecker_token_saved` tells the dialog whether one is saved), and the dialog checks a token with `/api/user` before saving it.
    - The "Error: exit code N" line is refrail's: Woodpecker's log does not say it.
    - An `http://` Woodpecker address on a real host shows "no log here" in the popover, before anything is asked.
- [x] Phase 34: go to anything with Ctrl+K (see Go to anything).
  - **Core.** `src-tauri/src/files.rs`: `repo_files` reads HEAD's commit and tree with `rev-parse`, then the tree with `ls-tree -r -z --full-tree`, blobs only; the last 8 trees' paths are kept by repo and tree id. The command `repo_files(path)`.
  - **UI.** `src/goto/match.ts`: `fuzzy` (one pass to throw out names without the letters, then a scoring table over the query and the name, whose arrays are kept between calls) and `rank` (recent picks, score, order; the top 50). `src/goto/GoTo.tsx`: the box, the file list, the typed commit and the recent picks. App builds the repo, project, branch and tag entries while the box is open, and listens for Ctrl+K in the capture phase.
  - 200 tests in all, two new:
    - `repo_files` on a sandbox repo: a repo with no commit; then a space and Cyrillic letters in paths, a submodule's gitlink, and an untracked file, asked twice and from a subfolder;
    - the 200,000 cut, a symlink kept and a gitlink left out.
  - The matcher's 16 cases, run from the console as `__refrailChecks.goto()`, return none. Among them: `mar` gives `app/marks.py` then `docs/grammar.md`, and `README.md` not at all; `оц` and `ОЦІН` give `docs/оцінки.md`; an empty query keeps the order; recent picks come first.
  - Checked in a release build (screenshots in `output/phase34/`, not committed) on a new sandbox repo, `omicron`, with a bare origin. It has `app/marks.py`, `app/interpret.py`, `docs/grammar.md`, `docs/the retake rules.md`, `docs/оцінки.md`, `src/GoTo.tsx`, `src/goto/match.ts`, a submodule's gitlink, `feature/retakes` on the first commit and the tag `v0.1`:
    - Ctrl+K: the box was drawn by the next frame (14 ms with the frame's wait), its input focused.
    - `mar`: `app/marks.py` with "mar" marked, then `docs/grammar.md`; Enter opened "History: marks.py".
    - `оц` and `ОЦІН`: `docs/оцінки.md`. `retake rules`: `docs/the retake rules.md`.
    - `4008`: "4008b7b0 chore: vendor/lib as a submodule", Olga Kovalenko; Enter selected it in the Log. `4009`: "No commit's id starts with 4009, and nothing else matches."
    - `fretak`: the branch, then `origin/feature/retakes`; Enter selected "feat: the first files". `v0`: the tag; Enter selected its commit.
    - `theta`: Enter switched the rail and the Log to `theta`, and the next empty query had `theta` first.
    - Focus in the Log's "Text or hash" box, Ctrl+K, Esc: the focus was back in that box. A click outside closed the box too, and a second Ctrl+K left one box.
    - Ctrl with the K key on a Ukrainian layout (`л`) opened it, and Ctrl with the F key (`а`) focused a CI log's find box.
    - `django`, 7,010 files: the list arrived 268 ms after Ctrl+K. The first letter typed after that took 353 ms to draw (5,270 matches, the matcher's first run); every keystroke after it 6–24 ms, one 64 ms. `models`: 486 matches; `dbmodels`: `django/contrib/gis/db/backends/base/models.py` first.
    - Found and fixed in the check: a commit id that names nothing was called shared by several objects, since git's "unknown revision" message says "ambiguous argument" too (only "is ambiguous" means that now). The kind tags of branches stood out of line, because `branch` and `remote` are class names other styles use. Repo rows showed their long paths cut at both ends; they show the folder under the root now.
  - **Differs from the plan:**
    - A typed commit is looked up with `commit_details`, which git resolves from the start of an id, so the row has its subject. The pick then goes through the Log's jump, which uses `graph_find` as planned.
    - Submodules are left out of the files, and hidden repos out of the repos.
    - `ls-tree` lists HEAD's tree by id with `--full-tree`, so a checkout opened in a subfolder lists everything.
    - The recent picks are the last 20, by kind and repo. A recent pick that does not match the query stays out.
    - Ctrl+K and phase 33's Ctrl+F take the key's position (`KeyboardEvent.code`) as well as its letter: on a Ukrainian layout the K key is `л` and the F key is `а`.
    - The UI bundle passed 500 kB with this phase (it was 493 kB), so Vite now warns about its size; nothing is split yet.
- [x] Phase 20: the Files tab, a revision's folders and files, each read only with its blame (see From use after phase 17).
  - **Core.**
    - `src-tauri/src/files.rs`: `repo_tree(path, rev)` resolves `<rev>^{commit}` and its tree with `rev-parse`, then lists the tree with `ls-tree -r -z --long --full-tree`, once per tree id: each entry's path, kind (file, executable, symlink or submodule) and size. Ctrl+K's `repo_files` reads the same kept listing and leaves the submodules out.
    - `file_text(path, commit, file, whole)` streams `cat-file blob <commit>:<path>` and stops git after 2 MB (or 64 MB with `whole`), asking `cat-file -s` for the size only when it stopped. A NUL in the first 8,000 bytes makes the file binary. The text is cut at the last whole line, read as UTF-8 with bad bytes replaced, CR before LF dropped, and lines over 10,000 characters cut unless `whole`.
    - `src-tauri/src/blame.rs`: `previous(path, commit, file, line)` runs `blame --porcelain -L n,n` and returns the parent and path from its `previous` header, with the line's number there; nothing when the commit added the file. `file_blame` reuses phase 19's kept blame.
  - **UI.**
    - `src/files/tree.ts`: the tree with counts, the rows with folders holding one folder compacted, the filter (every word a part of the path, case ignored) and sizes. `src/files/FilesView.tsx`: the picker, the filter, the tree's rows (only those in view are drawn), the keys and what is remembered. `src/files/FileViewer.tsx`: the header, the rows, find, go to line, the line and blame menus.
    - App puts the tab between Log and Stats and carries requests from the ways in: the details pane's "Open at this commit", a diff tab's "Open file" and a map card's "Open file".
    - A right-click on a file or folder in the tree: "Copy path from repo root" (`src/app/run.py`, forward slashes, as git, GitHub and Claude Code read it; Ctrl+Shift+Alt+C on the tree's cursor row, JetBrains' key), "Copy path with backslashes" on Windows, and "Copy file name" or "Copy folder name". "Copied …" shows in the count line for two seconds.
  - 205 tests in all, four new and one changed:
    - a revision's tree with each kind and size, from a branch and a tag, and errors for a missing name and `--all`;
    - a file's text as a commit has it: CRLF, no final newline, an empty file, Cyrillic, a missing path, a name that is not an id, a big file cut and whole, a binary;
    - long lines cut and bad bytes mended;
    - a line followed back past the commit that wrote it and past a rename;
    - the 200,000 cut, with the new listing.
  - The tree's 7 cases (rows closed and open with a compacted chain, counts, the filter, ancestors, sizes), run from the console as `__refrailChecks.files()`, return none.
  - Checked in a release build (screenshots in `output/phase20/`, not committed) on a new sandbox repo, `pi`, with a bare origin. It has a compacted `src/app/core/engine`, `docs/оцінки студентів.md` with CRLF, an executable, a symlink, a submodule's gitlink, a 23 KB binary, a 2.2 MB CSV, a minified line of 96,786 characters, three authors, `grades.py` renamed to `marks.py` with a change, `feature/retakes` and the tag `v1.0`:
    - The tab: "11 files at main", folders first with counts, `src/app/core/engine` on one row, `latest-marks → link` and `lib submodule`; hovering a file shows its size and kind ("An executable").
    - `marks.py` with blame: Olena's lines, Taras's two changed rules (14 and 16) and Claude Agent's appended rules, each run labelled once.
    - Ctrl+F `PASS`: 17 marked, "1 of 17"; Enter, F3 and Shift+Enter went 2, 3, 2; Esc closed it. Ctrl with the F key on a Ukrainian layout (`а`) opened it too.
    - Ctrl+G took only digits ("3a0" became "30") and picked line 30.
    - Click on 5, Shift+click on 8, Ctrl+C: the four lines copied. The number's menu: History of these lines, Copy path:line ("marks.py:5-8"), Copy 4 lines.
    - "Blame before this change" on line 14 opened `grades.py` at its parent, `9cbe357a`, with line 14 picked as it was before Taras's change; the commit joined the picker's Commits. On line 1 it said "Nothing before it: 9cbe357a added grades.py."
    - A click on a blame cell selected its commit in the Log; Alt+click opened "Diff: grades.py".
    - Ctrl+P with the P key on a Ukrainian layout (`з`), `оц`: "1 of 11 match", Enter opened the Cyrillic file with no CR left. `zzz`: "No path holds “zzz”."; Esc cleared the filter.
    - `bundle.min.js`: "1 line is cut to 10,000 characters"; Show all drew the 96,786 characters.
    - `big.csv`: "The first 2.0 MB of 2.2 MB are shown", 63,236 lines; Show all read 70,001 lines in 113 ms, and Ctrl+G 99999 went to line 70,001 with 62 rows drawn.
    - `logo.png`: "Binary file, 23 KB." `latest-marks`: its content, `marks.py`, under "A symbolic link". `vendor/lib`: "A submodule: another repository's history, with nothing to read here."
    - The tag `v1.0` showed its 8 files and `marks.py` as it was. On `feature/retakes`, a commit added from outside (`appeals.py`, one line more in `retakes.py`) showed by itself: 13 files, the open file read again with the new line blamed.
    - Switching to django and back, and reloading the page, kept the revision, the open folders, the file, and line 186 at the top of `run.py`.
    - Ways in: the details pane's "Open at this commit" on the rename commit opened `marks.py` there at line 1. The rename's diff tab "Open file" opened it with line 2, the first change, picked. A map card's "Open file" opened `marks.py` at the trunk's tip. History opened "History: run.py", Show in Log filtered the Log to the path, and Copy path copied `src\app\core\engine\run.py`.
    - django, at an old commit of 1,190 files: the tree drawn 254 ms after the click on the repo, and every keystroke of the filter drawn by the next frame (10–17 ms).
    - Read only, on ksu24.back: 12,550 files in 222 ms cold and 135 ms from the kept listing (the rest is the trip to the UI). The 7.8 MB minified `euscp.js`: its first 2 MB in 0.67 s (git alone takes 0.3 s). Blame of `manage.py`: 60 ms.
    - Found and fixed in the check: with blame on, a binary file was blamed too; blame now waits for the text, and the toggle is hidden for a binary. The breadcrumbs and "Show all" were drawn as grey buttons. A tooltip said "A executable".
  - **Differs from the plan:**
    - A file is read as `<commit>:<path>` rather than by its blob id, so the viewer needs no second lookup.
    - History opens the file's History tab (phase 24), and a separate "Show in Log" filters the Log to the path.
    - The number column's menu also has phase 22's GitHub link and phase 25's line history.
    - "Blame before this change" needs no `merge-base`: blame's own `previous` header names the parent and the path before a rename.
    - The scroll is remembered as the line at the top; the picked lines are not remembered.
    - The picker lists commits opened from elsewhere, up to 8, under "Commits".
    - A file picked in Ctrl+K still opens its History, as phase 34 decided; the Files tab is one more way to a file, not a replacement.
    - Paths are shown and copied with the system's separator, as in the rest of the app.
- [x] Phase 18: themes, light and dark, presets, contrast and fonts (see From use after v0.1.3).
  - **Model.**
    - `src/theme/presets.ts`: the 17 presets, each a background, a foreground, an accent and its own seven hues (green, red, yellow, orange, blue, purple, cyan) for meanings: added, removed, warnings, refs.
    - `src/theme/palette.ts`: 116 colors, each a rule over the three colors and the hues, with the letters of the three it depends on. Text is held to a contrast floor on what it sits on (`readableOn` moves a color's OKLCH lightness until it reads), and a tint under text is made paler until the text reads on it. Default Dark pins the exact colors refrail had before; a pin holds while the colors it depends on are the preset's own and the contrast is Default.
    - Whether a theme is dark is read from its background, so a light background put in the Dark slot still gets dark text.
    - The selected row's color stands at least ΔE 14 (dark) or 9 (light) from the background, and the row's text, `on-selected`, moves to read on it. Solarized and Everforest, whose own text is soft, otherwise got a selection hardly seen.
    - `src/theme/store.ts`: the settings (mode, a choice per mode, contrast, fonts, size) in `localStorage` under `refrail.theme`; the palette written as CSS variables on the document; `useTheme()` for canvases, which redraw when it changes. System mode follows `prefers-color-scheme` and switches with it.
    - `src/theme/color.ts`: parsing, mixing, WCAG contrast, OKLab/OKLCH with the gamut kept, ΔE.
  - **What moved to variables.** `App.css` holds no color literal now (151 were replaced). The log's canvas reads the background, selection and current-branch colors at draw time. The lanes are `oklch(var(--lane-l) var(--lane-c) hue)`, so the DOM's labels and dots follow by themselves. Blame's tint, the side-by-side viewer's bands, the charts' series and heat ramp, and the code map's nodes, links and labels all come from the palette. The file-type badges keep their own colors in both modes.
  - **Light variants.** Lanes at OKLCH 0.56 and 0.14 on a light background (0.72 and 0.12 on a dark one; Strong 0.5 and 0.78), `dev` and `main` darkened to match. The charts take the dataviz reference palette's light steps (series and heat), validated against the light presets' backgrounds; the light series have a contrast warning on three slots, which the legends and tooltips answer.
  - **Appearance** (◐ in the status bar, beside the version): Mode, Contrast, a tab per mode with ● on the one in use, the preset, the three colors with a picker, a hex field and Reset, the interface font, its size (12–16 px) and the code font. The fonts offered are those installed (measured on a canvas), and "Other…" takes a typed name. A preview beside them draws log rows with lanes and labels, a file list and a diff with word marks, in the colors being edited. Cancel puts back the settings at opening, Reset all the defaults.
  - The size scales the whole interface (webview zoom, size ÷ 13). The title bar follows the mode (`setTheme`; System leaves it to the operating system).
  - The theme's cases: every preset at Default and Strong contrast, 43 pairs of text and what it sits on each, every color present, the selection standing apart, and four presets with changed colors (a light background in the dark slot, a dark one in the light slot, a yellow and a green accent). Run from the console as `__refrailChecks.theme()` or with node; they return none.
  - Checked in a sandbox build (screenshots in `output/phase18/`, not committed) on phase 20's `pi` repo:
    - Default Dark's variables are the old colors exactly (background `#191a1c`, panel `#1e1f22`, border `#2b2d30`, text `#d1d3d8`, muted `#868a91`, selection `#2b4372`, links `#6f9ef8`, added lines `#1f3325`, a removed word `#6a3138`).
    - Default Dark and Default Light: the log, the rename's diff with blame unified and side by side, the Files tab, Activity, Patterns, the map and a context menu. Each of the 17 presets: the diff with blame and its file list, and four of them with a selected log row. Strong contrast light and dark; the accent changed to orange and Reset.
    - System mode with the webview's color scheme switched: light and back to dark, the palette following each time.
    - Size 16 and 12: the window's CSS width went from 1500 to 1219 and 1625. Consolas and Segoe UI reached the code and the interface. Cancel undid a preset picked in the dialog. A reload kept Solarized Light.
    - Found and fixed in the check: the rename hint (`← grades.py`) in a selected file row and the hash in a selected log row were nearly invisible on a strong selection; they take `on-selected-muted` now. The selection in Solarized Light stood ΔE 3.9 from the background. In System mode, the status item kept the dark preset's name after the switch to light. The preview's date column cut "12 h ago". A chosen font was repeated in its own fallback list.
  - **Differs from the plan:**
    - Dark is the default mode, not System, so the look does not change for anyone on update.
    - The size scales the whole interface, not only the text, since the rows, the graph and the canvases are measured in pixels.
    - Each preset brings its own hues for meanings, not only the three colors.
    - A few near-identical old colors became one: `#26282d` is the hover, `#8fb3ef` the link, `#3d4a6b` the picked row.
    - The chart series are fixed per mode, the dataviz palette's dark or light steps, not derived from the preset.
    - The hash column uses the code font.
    - Selected rows and the "on" toggles take their own text color, which is the old text in Default Dark; the hash and the rename hint in a selected row are brighter than before (3.5:1 at least).
- [x] Phase 35: moving around the Log (see From the editors).
  - **Parent and child.** `graph_neighbors` (`Commits::neighbors`) gives a row's first parent and nearest child along the view's own edges, dotted ones included, so a filtered or collapsed view walks to the next commit it shows. ← and → in the Log select them; a first commit, a parent outside the view and a tip with no child each say so in the log's notice.
  - **Back and Forward** live in the app: a place is a tab and, in the Log, the top selected commit. The Log tells whether a selection came from stepping (↑ ↓, pages, j k, ← →), which moves the current place. Alt+← →, Ctrl+Alt+← →, Ctrl+O and Ctrl+I (by key position, outside text boxes) and the mouse's side buttons go back and forward; Alt+← in a text box is left to the box. A place whose tab was closed is skipped, opening another repo starts the list again, and at most 100 are kept. Going to a Log place selects its commit through the same jump the branch tree uses.
  - **Vim keys** in the Log: j and k, G, g g (within a second), Ctrl+D and Ctrl+U; `/` and Ctrl+L select the search box. A history's list takes j, k, G and g g.
  - Checked in a sandbox build on a new repo, `sigma` (`p35-sandbox.mjs`: files in a dozen languages, a merged branch and an open one, links and co-authors in a message, a long file changed far apart, tabs turned to spaces, a png and an svg), screenshots in `output/phase35/`:
    - ← from the fix after the merge walks the merge, the docs commit (its first parent), the long file's refactor and its first commit; → walks back up through the docs commit to the merge. The first commit says it has no parent; a branch tip that nothing has as a parent says so; → from the commit two branches grew from picks the one laid out nearest.
    - Two clicks, j j k, then Back: the commit clicked first, as Vim's Ctrl+O; Back again the place before that; Forward the first click again. A diff tab opened from the Log, Ctrl+Alt+← back to the Log with the commit still selected, Ctrl+I to the diff and Ctrl+O to the Log again.
    - G went to the last row, g g to the first, Ctrl+D half a page; `/` and Ctrl+L put the cursor in the search box.
- [x] Phase 36: what a commit message points at (see From the editors), committed with phase 35 as both changed the Log's menu and the app's selection.
  - **Links in a message** (`src/messageLinks.ts`): web addresses (trailing punctuation and an unbalanced bracket left out) open in the browser; `#123` opens the GitHub issue or pull request when the repo has a GitHub repo; a run of 7 to 40 hex digits with a digit in it is a link only when `commit_resolve` (`git cat-file --batch-check`, at most 50 ids, commits only) finds a commit, and a click selects it in the Log. A merge's parents are links too.
  - **Co-authors**: `Co-authored-by:` trailers make a "with …" line under the author, each name with its address as the tip; the trailers stay in the message.
  - **Copy the hash**: a click on the hash in the details copies the full id and says "copied" for a moment.
  - **Copy as patch** in the Log's menu: `commit_patch` runs `git format-patch --stdout -1` for each picked commit, oldest first, so `git am` takes the text as it is; merges are left out and said so, and the text stops at 5 MB. **Copy diff** in a diff's title copies the shown file's diff as patch text (`src/diff/patchText.ts`), one part per commit of a selection with gaps.
  - Checked in the sandbox build on `sigma` (its `git config refrail.github team/sigma` names a GitHub repo), screenshots in `output/phase36/`: the fix's message has four links (the short id of the retake commit, `#12` to `github.com/team/sigma/issues/12`, the rules address with its query, the first commit's full id) and "with Claude Opus 5.5, Ivan Bondar"; the short id selected the retake commit; the merge's second parent link selected the branch's tip; the hash copied the full id. Two commits copied as a patch with two `From` headers, oldest first; with the merge picked as well, one patch and the note that a merge was left out. Copy diff gave the marks.py diff with its hunk header.
- [x] Phase 37: find in diffs, and the change stripe (see From the editors).
  - **One find for every viewer** (`src/find.ts`, `src/FindBar.tsx`): Match case (Aa, Alt+C) and Regular expression (.*, Alt+R) toggles, the count ("2 of 14"), Enter and F3 forward, Shift with either back, Esc closes. A regular expression that does not compile turns the box's border and count into its error. The Files viewer's find moved onto it.
  - **Find in diffs** (Ctrl+F in a diff or a History tab; selected text on one line becomes the query): the unified viewer searches the lines it draws (folded lines and lines past "Show all" are not drawn, so not searched); the side-by-side viewer searches both sides, an unchanged line counted once. A new query goes to the first match at or below the top of the view; stepping scrolls its line a third of the way down and its characters into view.
  - **Painted lines** (`src/paint.tsx`): a line is drawn from layers of ranges with classes (changed words, matches, and from phase 38 syntax colors), every run of characters taking the classes over it; the text itself is untouched, so copying gives the line.
  - **The stripe** (`src/Stripe.tsx`), a 10-pixel column right of the scroll bar: the whole content scaled to its height, each change in its color (added and removed in the unified viewer, PyCharm's changed, added and removed side by side, against the right side) and each line with a match, the current one apart; a click or a drag scrolls there. The Files viewer shows it while the find bar is open. The plan's band for the view was left out: the scroll bar beside it already shows that.
  - Checked in the sandbox build on `sigma`, screenshots in `output/phase37/`: "final" in marks.py's unified diff, 3 matches, Enter and Shift+Enter between them; "FINAL" no match with Aa, "retake|RETAKE" none as text and 5 as an expression, "(final" said "Unterminated group"; "self.final" side by side 1 match on the right; Esc closed the bar and the marks. long.py's side-by-side stripe drew its three changes at 3%, 50% and 97% of its height, and a click near the bottom scrolled both sides to line 580. "changed" in the Files viewer's long.py: 3 matches, Enter to line 300, the stripe drawn. The marks drawn first in the edge colors were too dim on Default Dark and a match inside a changed word kept the word's green under the dark match text; both were changed after (the file list's status colors on the stripe, the match background over the word's) and checked in phase 38's build.
- [x] Phase 38: syntax colors (see From the editors), committed with phases 44 and 39 as all three changed the same viewers.
  - **The tokenizer** (`src/syntax/`, no dependency): `tokenizeLine(text, lang, state)` gives a line's colored ranges and the state the next line starts in (an open block comment or a string running over lines). A language (`langs.ts`) is a table: line and block comments, quotes (raw and multi-line ones), keywords, constants, types, a decorator or attribute start, and two hooks for what a table cannot say (a Markdown heading, a YAML or TOML key, a CSS property, a shell variable). A word before `(` is a call, a capitalized one a type.
  - Python, TypeScript and JavaScript, Rust, Go, Java (Scala, Groovy, Gradle and Dart read as it), Kotlin, C#, C and C++, Swift, PHP, Ruby, shell (and `.env`), PowerShell, SQL, HTML and XML (Vue, Svelte, svg, XAML and project files too), CSS (SCSS, Sass, Less), JSON, YAML, TOML and INI, Markdown, Dockerfile and Makefile, by the file's extension or name. Unknown files stay plain.
  - The Files viewer reads a file top to bottom once (files over 50,000 lines stay plain, in place of the plan's 2 MB); a diff's hunk is read twice, its old side and its new side each in order, so a string that opens in a removed line is followed on the left only. Lines over 2,000 characters stay plain.
  - **Colors** are eleven palette tokens (`syn-kw` to `syn-var`) from each preset's tones, Default Dark close to the JetBrains look; the theme cases check each against the background at 4.5:1 (6.5:1 with Strong contrast; comments 3.5:1 and 4.5:1, being meant to recede). Syntax colors the text, while changed words, moved lines and matches keep coloring the background, so all show at once.
  - "Syntax colors" in Appearance's new Code row, on at first; Cancel restores it, Reset all turns it on. The Appearance preview's diff is colored too.
  - Checked in the sandbox build on `sigma`, screenshots in `output/phase38/`: marks.py's diff in both viewers on Default Dark with a find match inside a colored word; each of the sandbox's dozen languages in the Files viewer counted its tokens by kind and was looked at (HTML, CSS, Markdown, shell, Rust and YAML shown); with colors off no line had a token; the theme cases pass on every preset in both modes.
- [x] Phase 44: show whitespace (see From the editors), with phase 38.
  - "Show spaces and tabs" sits beside "Syntax colors" in Appearance's Code row (and, from phase 40, in the command palette) rather than in each toolbar: the diff toolbar's whitespace menu already means "ignore whitespace", and two switches named alike there would be read as one. Off at first.
  - A space is a faint centered dot drawn as the run's background, so the text and its width are untouched and copying gives the line; a tab keeps its width and shows a faint → at its start. Both viewers and the Files viewer draw them.
  - Checked on `sigma`'s tabs.py in the Files viewer: at `v0.1` its indent was tabs, drawn as arrows; at `main` spaces, drawn as dots. The commit that turned the tabs into spaces, side by side, was checked in phase 40's build.
- [x] Phase 39: find in files at a revision (see From the editors), with phase 38.
  - **Core** (`src-tauri/src/grep.rs`, `files_grep`): `git grep -n -z --column -I --no-color --full-name [-i] [-w] [-P | -E | -F] -e <text> <commit> -- <paths>` through `git.rs` with the slow timeout. The path filter is pathspecs, with commas or spaces between, `!x` excluding (`:(exclude)x`). A regular expression goes to git as Perl's (`-P`, the closest to the find bar's) and, where git was built without PCRE, again as an extended one. The output is read as it comes and the process stopped at 2,000 lines, saying more were found; a line over 400 characters is cut around its first match. A new search cancels the one running. Exit 1 with nothing on stderr is "nothing found", not an error.
  - **The panel** (`src/files/FindInFiles.tsx`) takes the tree's place in the Files tab: Ctrl+Shift+F opens it with the selected text on one line, else the last search; the find bar's toggles (Aa, W, .*; Alt+C, W, R), and a box for the paths. Results by file with the folder and a count, each line with its number and the matches marked; its indent is dropped and, when the first match is far along, its start cut so the match shows. ↑ ↓, Page Up and Down, Enter or a click open the file at that line with the viewer's own find set to the text and on the first match from that line; Esc or Close goes back to the tree, Ctrl+P too. A search waits for typing to rest a quarter second. git's complaint about a bad expression shows in place of the count.
  - Whole word (W) joined the find bar too, in every viewer (`\b(?:…)\b`).
  - Checked in the sandbox build on `sigma`, screenshots in `output/phase39/`: "retake" 11 lines in 5 files at `main`, nothing at `v0.1`; whole word 8 lines in 4 (no `retake_count`, no "Retakes"); Aa with "RETAKE" 3 lines; the expression `retakes?\b.*\d` 3 lines; `*.py` 3 files, `!app` the other 2; "(unclosed" as an expression said git's complaint; ↓ ↓ Enter opened marks.py at line 18 with its find on that line's match ("4 of 5"); Esc gave the tree back. A match at a line's far end was out of sight in the narrow list and git's complaint began "-e option, '(unclosed':"; both were changed after and checked in phase 40's build.
- [x] Phase 40: commands and keys (see From the editors).
  - **The command palette** is Go to anything with `>` typed (VS Code's prefix), or opened by Ctrl+Shift+P; Ctrl+K and Ctrl+Shift+P switch between the two while it is open. About fifty commands, found the same way and with their keys beside them: the tabs, find in files and the path filter, Back and Forward, the tab keys, maximize, the branches pane, zoom, the theme's mode, Appearance, syntax colors and spaces and tabs, fetch and rescan, the root folders, the GitHub and Claude Code dialogs, each of the Log's view options (worded for what they will do: "Log: show the hash column"), and in a diff or a history its choices (viewer, folding, blame, whitespace, find, next and previous change). The app runs its own; a view's own choices go to the view shown through one event (`src/commands.ts`), so only the Log, the open diff or the Files tab acts on them.
  - **The shortcut sheet** (`src/Shortcuts.tsx`): F1, or `?` outside a text box, lists every key by place (anywhere, the Log, diffs, the Files tab, histories), the keys of phases 41 and 43 included.
  - **Zoom**: Ctrl+= (and Ctrl++, the keypad's +) and Ctrl+− step Appearance's interface size by a pixel within 12 to 16; Ctrl+0 goes back to 13.
  - **Tabs**: Ctrl+W closes the open diff, history or CI log tab (Log, Files, Stats and Console stay); Ctrl+Tab and Ctrl+Shift+Tab go round the tabs in the bar's order; a middle click closes a tab; a tab's right-click menu has Close, Close others, Close all and Maximize.
  - **Maximize**: Ctrl+Shift+F12 or a double click on a tab hides the repos, the branches and the details (kept, not dropped, so they come back as they were); the status bar says "Panes hidden" and a click there brings them back.
  - Checked in the sandbox build on `sigma`, screenshots in `output/phase40/`: the palette opened with `>` and 38 commands; "larger" ran Zoom in (13 to 14 px), Ctrl+= twice reached 16 and a third stayed there, Ctrl+− 15, Ctrl+0 13; F1 and `?` opened the sheet with its five places and Esc closed it; with two diff tabs Ctrl+Tab from the last went round to the Log and Ctrl+Shift+Tab back twice to the first diff; Ctrl+W closed the open diff and did nothing on Stats; the Log tab's menu offered Close off, Close all closed both diffs, Close others on the first left it alone, a middle click closed the last; Ctrl+Shift+F12 hid the rail and a double click on the Log tab brought it back; "hash column" turned the hash column on and off; "find in files" opened the Files tab's search. Phase 39's two fixes held: a match at the end of a line shows after "…" ("…lf.retake else 0)") and a bad expression says "Not a valid pattern: missing closing parenthesis"; phase 44's commit that turned tabs into spaces showed five arrows on the left and none on the right side by side. The commands first said "Larger interface", which "zoom" did not find, and "Show the Stats"; both were reworded ("Zoom in: a larger interface", "Show Stats") and checked in phase 41's build.
- [x] Phase 41: bookmarks (see From the editors), committed with phases 40, 42 and 43 as they share the palette and the keys.
  - **Keys**: F11 bookmarks the selected commit, or no longer; Ctrl+F11, or `m` outside a text box, asks for a mark, a digit or a letter shown in a grid of the keys, the taken ones marked (a mark given to a second commit moves there, the first keeping a ★). Ctrl+1 to 9, or `'` then the mark, selects that commit; Shift+F11 lists the repo's bookmarks. The mark keys are read by their place on the keyboard, so `m`, `'` and the letters work on a Cyrillic layout too.
  - **The row** shows the mark before the subject, ★ for a bookmark without one.
  - **The list** (`src/log/Bookmarks.tsx`): marks first, then the newest; ↑ ↓ and Enter to jump, Delete to remove, Esc to close. It asks git which commits still exist (`commit_resolve`, fifty at a time) and lists a gone one as such, removable; a bookmark set where the subject was not known reads it then.
  - Kept per repo by commit id in the webview's storage (`src/bookmarks.ts`), like the pins. Go to anything finds bookmarks by mark and subject; the palette has their four commands.
  - Checked in the sandbox build on `sigma`, screenshots in `output/phase41/`: F11 put ★ on one row, `m` then `a` put A on a second, Ctrl+F11 then `3` put 3 on a third; Ctrl+3 and `'` then `a` each selected theirs from another row, the `'` prompt offering only the two marks in use; Shift+F11 listed the three, ↓ ↓ Delete removed the ★ and Esc closed the list; Go to anything found "A style: tabs.py…" for "a style"; after a reload the two marks were there. The keys by place were checked in the next build on a Ukrainian layout: `ь` then `ф` (KeyM, KeyA) moved A to another commit, `є` then `ф` (Quote) selected it.
- [x] Phase 42: first parent only, no merges, merges dimmed (see From the editors), with phase 41.
  - **First parent only** adds `--first-parent` to the walk and is part of the view's key; the parser keeps a commit's first parent only, so the lanes draw the trunk alone. A branch merged into the trunk still shows when its own ref is in the view, as `--all` walks it: with the Branch filter on the trunk it leaves.
  - **No merge commits** drops the merges after the walk, as the other matching filters do, and their neighbors join by dotted edges.
  - **Merge commits dimmed** is a Highlight in the view menu: their rows in the muted color.
  - The two filters are kept beside the sort (`refrail.firstParent`, `refrail.noMerges`) and the toolbar says so ("first parent only, no merges ×", a click clears both). All three are in the palette.
  - Checked in the sandbox build on `sigma`, screenshots in `output/phase42/`: with the Branch filter on `main`, first parent left 10 of 12 commits, the two of `feature/retakes` gone and the merge kept; no merges left 15 of 16 with dotted edges where the merge was; the dimmed merge row read rgb(134, 138, 145) against rgb(209, 211, 216); the toolbar's note cleared each.
- [x] Phase 43: the Files tab's pictures, compare, revisions, and a history's two revisions (see From the editors), with phase 41.
  - **Pictures**: a png, jpg, gif, webp, bmp, ico or svg in the Files viewer is drawn as phase 23 draws one side, on the checkerboard with its size (`file_picture`, the blob at the commit, refused for any other path or an option-like revision). An svg has Text and Picture in its bar, starting with the picture.
  - **Compare with…** in the viewer's bar lists the branches, the remote branches, the tags and the file's latest revisions; a choice opens "All differences" from it to the viewer's commit, at the file.
  - **Previous and next revision**: Alt+, and Alt+. (and ‹ › in the bar) move the viewer to the previous or next commit that changed the file, following renames and keeping the top line. The steps are read once from where stepping began; past the last the bar says "No older revision of marks.py." or "No newer revision: stepping began at b9cd0dc1."
  - **A history's two revisions**: Ctrl+click a second row of a History tab (marked apart from the selected one) and "Compare these two" opens the file's diff between them, older on the left.
  - Checked in the sandbox build on `sigma`, screenshots in `output/phase43/`: logo.png 64 × 40 px, icon.svg 32 × 32 px and its line of text, colored; on the branch that renamed marks.py to grades.py, Alt+, four times went grades.py at the tip, grades.py at the rename, marks.py at `2930b0a9` and `9343dde6`, then "No older revision of marks.py.", and Alt+. back to the tip and "No newer revision"; Compare with `v0.1` opened `v0.1..2f808f7a` at marks.py with 4 changes; in grades.py's history Ctrl+click on the third row and "Compare these two" opened `2930b0a9..b9cd0dc1` at grades.py, "renamed from app\marks.py", 1 change.

- [x] Phase 45: ignored files in the Files tab (see From use after 0.1.5).
  - **Core** (`src-tauri/src/ignored.rs`): `ignored_files` runs `git ls-files -z --others --ignored --exclude-standard --directory` at the checkout's top (nothing for a bare repo; at most 20,000 entries). A folder ignored whole is one `dir` entry; git also lists a folder holding only ignored files as `logs/` beside each of its files, and that folder entry is dropped. `ignored_folder` reads an ignored folder's entries from disk when it is opened; `ignored_text` and `ignored_picture` read a file, cut as a revision's are. Each read first checks the path (relative, no `..`, no `.git`, no drive or stream, and still inside the checkout once links are followed), then asks `git check-ignore -q`, so a tracked file is refused whatever the patterns say.
  - **The tree** takes the ignored entries beside the checked-out revision only: the listing when the tab shows and when the refs move, and each open ignored folder again after that. A folder ignored whole, or holding only ignored entries, is ignored too. Their names are in the new `ignored` color, JetBrains' olive (#848504 on Default Dark, an olive from each preset's yellow and green elsewhere, held to 3.5:1 like muted text). The counts stay the revision's; "ignored 6" with its checkbox beside them hides and shows them, remembered, and so does the palette's "Files: hide (show) the files git ignores". The path filter finds them; Go to anything and find in files keep to the revision.
  - **The viewer** says "ignored" where the revision goes and keeps Copy path, find, go to line and copying lines; Blame, History, Show in Log, Compare with, ‹ › and the GitHub link are left out, and Alt+, says "Git ignores this file, so it has no revisions."
  - Checked in the sandbox build on `sigma` with `node_modules/`, `*.log`, `.env` and `dist/` in `.git/info/exclude`, screenshots in `output/phase45/`: the tree marked `.env`, `app/debug.log`, `dist`, `logs` and `node_modules` in rgb(132, 133, 4) and left the counts at 19; `node_modules` opened as `node_modules/pkg`, then its `index.js` and `logo.png`; index.js read "export const retake = 10;" with only Copy path in the bar, logo.png showed 64 × 40 px, `.env` its two lines; `logs` opened with a.log and b.log; the checkbox hid the nine ignored rows and showed them again; at `v0.1` none and no checkbox; "debug" in the path filter opened app/debug.log; the palette's command hid and showed them. On real checkouts the listing took 146 ms (refrail, 7 entries) and 159 ms (344 entries).
- [x] Phase 46: encodings, and CSV as a table (see Files beyond text).
  - **Encodings** (`src-tauri/src/encoding.rs`): `text_of` guesses from the bytes read (a UTF-8 or UTF-16 byte-order mark, then valid UTF-8, else Windows-1251) before git's NUL test, which UTF-16 skips, and a cut part of UTF-16 ends after a newline's two bytes. Windows-1251 and Windows-1252 are tables of 128 characters, checked against .NET's code pages. `file_text` and `ignored_text` take an `encoding` the viewer picks; `FileText.encoding` says which was used.
  - **The viewer** shows a menu beside the facts when a file is not plain UTF-8 ("Windows-1251 (guessed)", "UTF-8 BOM (guessed)"), offering UTF-8, Windows-1251, Windows-1252 and UTF-16 LE and BE, and "Guess" back.
  - **CSV** (`src/files/csv.ts`): RFC 4180 records; the separator is the one of `,` `;` tab `|` that gives the first 50 records the most even field count (tab first for `.tsv`, `|` for `.psv`); a column is numeric when 80% of its filled cells look like numbers (`180,5`, `1 234`, `7%`). Its cases run from a check build's console (`__refrailChecks.csv()`).
  - **The table** (`src/files/Grid.tsx`, for SQLite later too): rows drawn only in view, the header and the record numbers kept in place, columns sized to their first 200 rows up to 40 characters and widened by dragging a header's edge, line breaks in a value drawn as ↵ with the whole value in the tooltip, a record with another field count than the header marked on its number. A click or the arrows, Home, End and Page keys pick a cell; Ctrl+C copies it; the right-click menu copies the value, the row (tab-separated) or the column's name. Table and Text are in the bar, remembered (`files.view.table`); Blame shows the text, not remembered. Find marks the matching cells and steps through them; Ctrl+G goes to a row.
  - Checked in the sandbox build on `sigma`, screenshots in `output/phase46/`: an EDBO-like export (Windows-1251, `;`, CRLF, 303 rows) read "Windows-1251 (guessed)" with the header №, ПІБ, Конкурсний бал, Пріоритет, Пільга, Статус and "Ґудзь Євгенія Олегівна", "Коваль’чук Їжак Іванович" whole, the scores right-aligned; read as UTF-8 its header became replacement marks, and Guess brought it back; find "Ґудзь" 1 of 1 on its cell, "Допущено" 2 of 2; Ctrl+G 250 picked row 250. `students.csv` kept "Bondar, Ivan", `said "hi"` and "two ↵ lines" in one row each and marked row 4 "2 fields; the header has 5"; Text and back were remembered; Blame showed the text with 7 blamed lines. A UTF-8 file with a byte-order mark and `|` read "UTF-8 BOM (guessed)" with `1 234` right-aligned; a `.tsv` split on tabs; a UTF-16 LE file read "a,b" and "в,г". The arrows moved the picked cell and Ctrl+C said "Copied the value".
- [x] Phase 47: Markdown rendered (see Files beyond text).
  - **The parser** (`src/files/mdparse.ts`) reads blocks and inlines as CommonMark and GitHub have them, simplified where files in repos never go, into data; **the renderer** (`src/files/Markdown.tsx`) draws that data as React elements, never as an HTML string. Raw HTML keeps a few harmless tags beyond the planned ones (emphasis, `<kbd>`, `<sub>`, `<sup>`, `<p>`, `<div>` and `<center>` with their alignment, headings, `<img>`, `<details>` and `<summary>`, `<br>`); any other tag is dropped and its text kept, and `<script>`, `<style>`, `<iframe>`, forms and the like are dropped with their content. Front matter is drawn as a small YAML block, dimmed. Its 29 cases run from a check build's console (`__refrailChecks.markdown()`); 306 Markdown files of real checkouts (14,231 blocks) parse in 279 ms together, the slowest (this plan) in 17 ms.
  - **Links**: `#anchor` scrolls to the heading; a path into the repo opens that file at the same revision (`#L12` at its line), and a folder's path picks the folder in the tree; `http(s)` and `mailto` open in the browser. **Pictures** from the repo are read at the same revision, an ignored file's from disk; a picture on the web is not loaded: its alt text stands in, as a link when it is one, with the address in the tooltip.
  - Ctrl+F and Ctrl+G in Rendered switch to Text, as Blame does.
  - Checked in the sandbox build on `sigma` with a `docs/guide.md` holding each construct, screenshots in `output/phase47/`: two headings with their anchors, the front matter, nine links, logo.png 64 × 40 px and icon.svg 32 × 32 px centered by `<p align="center">`, the shields.io badge not loaded, a checked and an open task, the nested list, the table aligned left, center and right, Python, YAML and Bash code colored and the Mermaid block "shown as its text", `<kbd>` keys, a closed `<details>`, no `<script>` and its text gone, the comment hidden, one hard break. "Install" scrolled to its heading; "marks code" opened `app/marks.py` at line 3, "app folder" picked `app` in the tree, "students table" opened the CSV as a table; Ctrl+F "retakes" switched to Text at 1 of 4, and Rendered came back.
- [x] Phase 48: Jupyter notebooks (see Files beyond text).
  - **The view** (`src/files/Notebook.tsx`) reads nbformat 4 (`cells`) and 3 (`worksheets[0].cells`, `input`, `prompt_number`, heading cells). Markdown cells go through phase 47's renderer with their `attachment:` pictures; code cells show `In [n]:` and phase 38's colors for the kernel's language (`kernelspec.language`, else `language_info.name`, else Python); raw cells as plain text. Outputs: streams (stderr shaded), pictures before anything else through `<img>` from a data URL, then `text/markdown`, `text/plain` and `application/json`, with `Out [n]:` for a result; errors as their traceback in the error color; terminal colors stripped. `text/html` is drawn only through the `text/plain` beside it, or a note "HTML output, not drawn in refrail."
  - A notebook is read whole (up to 64 MB) from the start. One that is no JSON says why, and Text shows it as it is. Its cases run from a check build's console (`__refrailChecks.notebook()`).
  - Checked in the sandbox build on `sigma`, screenshots in `output/phase48/`: `notebooks/analysis.ipynb` drew its Markdown cell with the attached logo (64 × 40 px), `In [1]` to `In [6]` with 13 colored spans, the stream "mean 85.33…", `Out [2]: 91`, the logo as a display picture, a DataFrame's `text/plain` beside HTML holding a `<script>` (no script or table drawn), the note for HTML alone, the ValueError traceback without its escape codes, and the raw cell. Text showed the JSON and was remembered; `broken.ipynb` said "Not a notebook refrail can read (Unexpected end of JSON input). Text shows the file as it is."
- [x] Phase 49: PDF (see Files beyond text).
  - **The core** (`src-tauri/src/blob.rs`): `file_bytes` reads a PDF's bytes: the blob at the revision (`git cat-file -s` first, so one over 64 MB is refused unread) or, for a file git ignores, the file on disk after `ignored`'s checks. Anything but a `.pdf` is refused.
  - **The view** (`src/files/PdfView.tsx`) gives them to WebView2's own viewer in a frame as a blob URL, the frame's address set two animation frames after it is laid out, so pages, zoom, find and print are the viewer's. Blame, the encoding menu, the line count and refrail's own Ctrl+F and Ctrl+G are left out for a PDF.
  - Checked in the sandbox build on `sigma`, screenshots in `output/phase49/`: `docs/spec.pdf` (704 B, committed) drew its page "Retakes spec" in the viewer with its toolbar; the ignored `out/report.pdf` drew from disk; the ignored `out/huge.pdf` (70.0 MB) said "Too big to show here (70.0 MB; the viewer shows up to 64 MB)".
- [x] Phase 50: Open in its app, Show in folder (see Files beyond text).
  - **The core** (`src-tauri/src/open.rs`): `file_open` refuses a file whose type is not in `OPENABLE` ("refrail opens documents, pictures, media and data only, not .py files: a double-click on code or a script may run it."). At the checked-out revision, and for a file git ignores, it opens the checkout's own file, edits and all, or a copy when the checkout no longer has it. At any other revision it opens a read-only copy at `%TEMP%\refrail-open\<repo>\<commit, 12 characters>\<path>`, streamed from `git cat-file` into a `.part` file and renamed, written once per commit, at most 1 GB; the system's temp cleanup removes them. `file_reveal` selects the checkout's file in Explorer. Both call the opener plugin's Rust functions, so no new permission was needed, and both log the path they handed over to the Console. `REFRAIL_OPEN_DRY` makes a sandbox check do everything but hand it over.
  - **The bar** has Open for those types, its tooltip saying whether it is the checkout's file or a read-only copy at the revision, and a folder button for Show in folder in any checkout. What the system could not do shows under the bar. The revision is the checkout's when the picker is on "(checked out)" or on the checked-out branch itself. The facts (size, lines) now give way before the file's name when the bar is full.
  - Checked in the sandbox build on `sigma` with `REFRAIL_OPEN_DRY`, screenshots in `output/phase50/`: at the checked-out revision Open on `docs/plan.txt` ("second version" on disk) said "Opened in its app" and logged the checkout's own path, and Show in folder logged the same path. At `v0.2` Open said "A read-only copy opened in its app" and logged `…\refrail-open\sigma\158f564c5da4\docs\plan.txt`, which holds "The plan, first version." with the read-only attribute. `app/marks.py` had the folder button and no Open, and `file_open` called on it directly was refused.
- [x] Phase 51: SQLite databases (see Files beyond text).
  - **The core** (`src-tauri/src/dbview.rs`): `db_open` reads the blob, or an ignored file from disk, into memory with `sqlite3_deserialize`, read only (rusqlite's `serialize` and `limits` features). A WAL database's header is turned into a rollback journal's on the way in, since SQLite refuses a copy that asks for a WAL. Over 256 MB it opens nothing and the viewer asks; `inplace` opens a file on disk itself with `SQLITE_OPEN_READ_ONLY`. Each connection gets defensive mode, no trusted schema, no attached databases and `query_only`; three are kept open, the oldest closed. `db_rows` reads a page of a table (5,000 rows at most) and `db_count` counts it.
  - **The query box** (`db_query`) runs one statement: SELECT, WITH, VALUES, EXPLAIN, or a PRAGMA from a list that only reads. Anything else is refused before SQLite sees it, because SQLite itself calls `BEGIN`, `ATTACH` and `PRAGMA query_only = 0` read-only; then `Statement::readonly()` is checked, and 10,000 rows come back at most. Values come typed: NULL, integers (past 2^53 as their digits), reals, text cut at 2,000 characters, blobs as their size and first 16 bytes. `FileText.database` marks a file that starts with SQLite's header, whatever its name.
  - **The view** (`src/files/SqliteView.tsx`): the tables and views on the left with their row counts, counted one after another; on the right Rows (phase 46's table, read 200 rows at a time as they come into view, before the count is in), Schema (the `CREATE` statement, colored) and Query (Ctrl+Enter). NULLs are faint italics, blobs and cut text muted, and a whole REAL keeps its ".0". A `-wal` file beside a database read as a copy is mentioned.
  - Checked in the sandbox build on `sigma`, screenshots in `output/phase51/`: `data/school.db` (3.8 MB, committed) listed mark 100,000, student 3 and the view good 1; mark's rows scrolled down to row 100,000; student showed "Іваненко Олена", a NULL score, an 18-byte blob "89 50 4E 47 …", a line break as ↵ and a 2,500-character note cut; Schema showed its CREATE TABLE; the query grouped the 100,000 marks into 4 rows in 23 ms; DELETE, `PRAGMA query_only = 0` and ATTACH were refused with the reason, and `PRAGMA table_info(student)` gave 6 rows. `data/cache.bin` opened as a database by its header. The ignored `dev.sqlite3`, in WAL mode, opened as a copy with the `-wal` note. The ignored `big.sqlite3` (286.5 MB) asked first: "Open the file itself, read only" showed its 300 rows of 1,000,000-byte blobs, and "Read a copy" took 418 ms. At `v0.2`, school.db was read from the blob.
- [x] Phase 52: Rebase a stale branch, as its authors when they are not you (see Stale branches their authors cannot finish).
  - **The core** (`src-tauri/src/ops/rewrite.rs`): `Request::RebaseOrigin { branch, asAuthors }` plans a rebase of `origin/<branch>` onto origin's trunk. The plan copies the branch's commits in a throwaway object folder (`merge::Scratch`, as phase 29's check does): `merge-tree --write-tree --merge-base=<parent>` for each, `commit-tree --no-gpg-sign` with `GIT_AUTHOR_*` and `GIT_COMMITTER_*` set to the commit's author and the plan's time in the author's zone, the message fed byte for byte, `-c i18n.commitEncoding` only for a message stored in another encoding. It then reads every copy back and refuses the branch if an author line, message or encoding header did not come out the same (git trims some characters off the ends of a name). Commits `git cherry` finds on the trunk, and commits that change nothing on top of it, are left out and named; merge commits block, and a conflict blocks naming the commit and its files, with Finalize's note for the author (or, for one's own, the Claude hand-off). Each copy is a step showing its two exact commands; the run repeats them in the repo and stops if a tree or id differs from the plan. The push has a lease on the old tip; for anyone else's branch it is `--atomic` with `<old tip>:refs/heads/<branch>_backup_<YYYYMMDDTHHMMSSZ>`. A local branch of that name at or behind the old tip, not checked out, moves too with `update-ref` and its old value.
  - **The gate.** "Your own" is `refs::identity` (the repo's `user.name` and `user.email` and their `.mailmap` names), against each commit's author as stored and as mapped. Without `asAuthors` anyone else's commit blocks the plan. With it the plan carries `confirm: "rebase <branch> as its authors"`, and `Ops::run` refuses to run, and keeps the plan, unless `typed` matches it, whatever the dialog let through. Finalize behind the trunk carries `rebase: { branch, trunk, others }`.
  - **The dialog** (`src/ops/OpDialog.tsx`): under Finalize's block, "Rebase onto dev and push…", disabled with "It has 3 commits by …: only they can rebase their commits as their own." when `others` is set, and then the danger zone. A plan with a phrase shows a field above its buttons that refuses paste and drop; the red button waits for an exact match. After the run, the note for the authors with "Copy the note for the authors", and "Finalize <branch>…".
  - **Also:** Finalize's rules warn of commits whose committer is not their author ("… (JetBrains marks them with *)"); the board leaves out `*_backup_*` branches.
  - **Tests** (`ops::rewrite`): two other authors (one Cyrillic) rebased after the phrase, with committer = author, author dates and messages unchanged, the backup on origin at the old tip, the config untouched and the plan writing no object or ref; a conflict at commit 2 of 3 and a merge commit block and write nothing; a commit already on dev is left out, and a push to the branch after the plan stops the run with origin unchanged and no backup; one's own branch needs no phrase and moves its local branch, and a checked-out one gets the hand-off.
  - Checked in the sandbox build on `tau`, a repo with a bare origin, screenshots in `output/phase52/`:
    - **adm3**, 3 commits by Volodimir Kutishchev and Misha Dynnik, 2 behind dev. Finalize showed "Rebase onto dev and push…" disabled, with "It has 3 commits by Misha Dynnik and Volodimir Kutishchev: only they can rebase their commits as their own.", and the danger zone below.
    - **Its plan** named each author's count and the backup `adm3_backup_20261210T005133Z`, and listed three copy steps with their exact commands.
    - **The phrase.** A real Ctrl+V into the phrase box left it empty, while the same paste filled the branch filter. A drop was refused too. The red button stayed disabled until the last letter was typed.
    - **The run** gave the planned tip `0f81578c`. Origin got `adm3_backup_…` at the old tip `2788ab06`, and each copy had its author as committer, author dates in +0200 and +0300 kept. The repo's `user.name` stayed Den.
    - **Afterwards** the note copied to the clipboard. Finalize was then ready with no warning. The Log's details said "committed on 2026-12-10 at 02:51" with no "by". The board listed adm3 and den-feat but not the backup.
    - **den-feat**, Den's own, 2 commits: "Every commit on it is yours." The plain button planned no phrase and no backup, pushed with a lease, and moved the local `den-feat` from `a678946c` to `330a9c6`.
- [x] Phase 53: Claude summaries kept on their commits, and of any commits picked (see Claude summaries kept, and of any commits picked).
  - **The store** (`src-tauri/src/store.rs`), schema 9: `claude_summary (repo, key, anchor, kind, oids, answer, at)`, one row per set of commits, kept until deleted. The reviews stay in `claude_answer`.
  - **The core** (`src-tauri/src/claude/summary.rs`): `collect` reads the picked commits in one `git log --no-walk=sorted --stdin --numstat`; `prompt` lists every subject, then six body lines (trailers left out) and up to 10 files newest first while it stays under 200,000 characters, and says how many it cut. Sonnet, $1.50 up to 150 commits and $3 beyond, 5 minutes, at most 1,000. `marks` puts each summary on its anchor, or on the topmost covered row the view shows, or nowhere. The catch-up's digest (`digest.rs`) now saves into the table with the newest new commit as anchor, and moves the current digest from `claude_answer` the first time the bar reads it.
  - **Commands** (`lib.rs`): `claude_summarize` (a view key and rows, or commit ids for "Summarize again"), `claude_summaries`, `claude_summary`, `claude_summary_delete`. A pick that ran Claude is logged as "summary of 3 picked commits".
  - **The UI**: the row menu's "Summarize with Claude" / "Summarize these N with Claude" (`src/log/LogView.tsx`); the AI mark, "AI 2" for two on a row and "AI …" with a notice while one runs; the tint of covered rows on hover or while the popup is open, with ticks in a 4 px stripe at the scrollbar's edge when the log scrolls; `src/claude/SummaryPopup.tsx` (coverage, "N not in this view", ‹ 1 of 2 ›, Select its commits, Copy as Markdown, Summarize again, Delete… with a confirmation); `SummaryBody.tsx` is shared with the catch-up bar. Theme tokens `ai`, `ai-bg` and `ai-row` pass the contrast checks in both themes.
  - **Tests**: the store keeps one summary per set until deleted, and an upgrade from 8 keeps the reviews; a pick reads its commits newest first with their files and no trailers; 300 big commits list every subject and cut details oldest first; a kept set answers without running Claude; a mark sits on its anchor, on the topmost commit shown, or nowhere; the catch-up answers from its kept summary and moves an old digest there.
  - Checked in the sandbox build with the fake Claude on `alpha` (two branches with a bare origin) and `big` (400 commits), screenshots in `output/phase53/`:
    - **A pick** of three commits on dev and topic with Ctrl: "Summarize these 3 with Claude", "AI …" and "Claude is reading 3 commits…", then the popup "3 commits picked" with its cited hashes; the fake Claude logged a 973-character prompt of 3 commit lines. Hover tinted the three rows and leaving cleared them.
    - **Kept**: the check build quit and started again, big opened and alpha again: the mark on "fix(api): count hours up to the contract's end", and its popup read back.
    - **The catch-up**: 3 commits pushed to dev and 2 to topic, fetched. The bar said "5 new commits on origin since you last opened alpha"; Summarize put the mark on "fix(ui): Ready keeps two decimals" (topic) and hover tinted all five across both branches. Opened again: the bar gone, the mark kept.
    - **300 picked** with Shift in big: "Summarize these 300 with Claude", a 49,398-character prompt of 300 commit lines, a $3.00 cap, the popup "300 commits picked". Hover tinted the 71 rows in view and drew 300 ticks.
    - **A filter** ("positions") hiding the anchor moved the mark to "fix(ui): Ready with no positions"; the popup said "1 not in this view".
    - **Summarize again** replaced the summary (one mark, a new time) and the popup showed it; Copy as Markdown gave the headline, sections, cited commits and "3 commits picked · sonnet-5-5 · …". A cited hash selected its commit; Select its commits selected all three and closed the popup.
    - **Two on a row**: a second pick whose top is the same commit gave "AI 2", the popup stepping "1 of 2" and "2 of 2" with the tint following. Delete… asked first; deleting the newer one left "AI" with the older summary.
    - **Light theme**: the mark, the tint and the popup.
    - The check found the popup not reloading after Summarize again (same summary, new time), and ticks drawn when the log does not scroll and covering the scrollbar's thumb; all three fixed before the commit.
- [x] Phase 55: The CI tab: pipelines, their parts, and actions (see CI and deploys from refrail).
  - **The core** (`src-tauri/src/ci.rs`, over `woodpecker.rs`): `RepoCi { provider, base, host, repo, name }` says where a repo's pipelines are. It is found in the commit statuses phase 7 already caches (`store::recent_ci`: the first check whose link `woodpecker::target` accepts), or set by hand from the rail's "CI settings…" (a Woodpecker server and `owner/name`, looked up with `GET /api/repos/lookup/…`), or turned off. `runs` (pages of 50 with branch, event and state filters), `detail` (the pipeline with its workflows, steps, times and errors) and `crons` read; `Action` is Run (branch and variables), Restart, Cancel, Approve, Decline and RunCron, each with `check()`, its exact `request()`, a `preview` (the request and body, and for Run the commit `origin/<branch>` names here) and `act`, which says what happened in words ("Pipeline 122 started on feature/retakes.", "No workflow of this repo runs on a manual event on docs-only: Woodpecker started nothing."). `woodpecker.rs` gained POST, 204, and a 403 on a write as "no push rights" with the server's reason; the token is looked up by the host parsed from the address it goes to.
  - **Deviations from the plan.** No `Provider` trait yet: with one provider it would be a trait of one; `RepoCi.provider` is where a second one branches. The setting is kept in `repo_pref` (key `ci`), not a schema 10 table: one JSON per repo needs no table, and phase 56 adds its fields to that JSON. The Log's popover gains "In CI tab", not Approve: approving is one click further, in the tab, behind the same confirmation as everywhere.
  - **Commands** (`lib.rs`): `ci_info`, `ci_set`, `ci_runs`, `ci_run`, `ci_crons`, `ci_preview`, `ci_act`. Every action goes to the Console as a new kind of entry, ⇄ Request: "POST <server><path>", the body, and the answer or the error, with its time.
  - **The UI** (`src/ci/CiView.tsx`, `src/ci/CiDialogs.tsx`): the CI tab between Files and Stats, drawn once shown. Its head names the server and how it was found, with Change…, Run build…, Open ↗ and ⟳. Filters: branch (origin's branches offered), event and state; cron jobs with "Run now…" on the right. The list: state, number, event, branch (or "→ prod" for a deploy, the job for a cron run), commit (a click selects it in the Log), subject, author, time and duration; Load more; a row menu with the actions its state allows. The pipeline on the right: its facts and variables, its errors, "Held until someone with push rights approves it", and the tree of workflows and steps with states, durations and exit codes; a click opens the workflow's log in phase 33's log tab. It reads again every 5 s only while the tab is shown, the window visible and something in view runs or waits. Every action opens the confirmation: the repo, the pipeline or branch and commit, the variables, "refrail sends, with your token for <host>:" and the request; Cancel and Decline are red. The token dialog says refrail now writes, on confirmed clicks.
  - **Tests** (`ci`), against a fake Woodpecker that records method, path, token and body: detection from cached checks; a setting by hand or off wins over detection and can be cleared; each action's exact request, and bad branches, variable names and numbers refused; the list with its filter and pages, a pipeline and its crons; every action sent with its token and told in words; 401, 403 and a missing token in words, with nothing sent without a token.
  - Checked in the sandbox build on `theta` (a repo with a bare origin and the GitHub name `sandbox/theta`) against `p55-fake.mjs`, one local server answering both GitHub's check queries and the Woodpecker API, which logs every request; screenshots in `output/phase55/`:
    - **Found, then a token.** The CI tab said "Woodpecker at 127.0.0.1:8795 · repo 7, found in its commits' checks" and "No Woodpecker token is saved for 127.0.0.1:8795"; Add a token… saved it ("the token is tester's") and the list came: 121 running, 120 failed, 119 and 113 held, 118 manual, 117 "→ prod", 116 by the nightly cron, then passed pushes, with nightly's "Run now…" above.
    - **A pipeline.** 120's tree: build ✗, clone ✓, test ✗ "exit 1", push and sign skipped. A click on test opened "#120 build log" with the failed step open on its pytest lines.
    - **Polling** every 5 s while 121 ran and the tab was shown; nothing at all for the 26 s the log tab was shown instead.
    - **Approve** 119: the confirmation named the repo, the pipeline, the commit, the note on secrets and `POST …/pipelines/119/approve`; the fake got exactly that with the token, and the tab said "Pipeline 119 is approved and runs." with "approved by tester".
    - **Run build…**: "1bad" refused as a variable name; feature/retakes with `SITE=staff` and `DEBUG=yes please` named commit fcf3a3da ("origin/feature/retakes here") and the JSON body, which the fake logged byte for byte. Pipeline 122 started and went pending, running, passed while the tab was open.
    - **Cancel** 121 and **Decline** 113, both red: "Pipeline 121 was cancelled.", "Pipeline 113 was declined." **Restart** of 117 from its row menu warned "This pipeline is a deployment to prod: restarting it deploys this commit there again." and gave "Pipeline 117 runs again as 123."
    - **Refused.** After Load more (64 rows, two pages), the fake turned down a restart of 60 with a 403: the confirmation stayed open with "127.0.0.1:8795 refused: user does not have push permission." and its Console entry was red.
    - **Cron**: "The cron job nightly started pipeline 124." **Filters**: Deploy listed 123 and 117; the branch feature/retakes listed 122, 120, 119 and 113.
    - **The Console** held seven ⇄ entries, each with its request, body and answer.
    - **The Log's popover** on a4b628e5 had "In CI tab", which opened pipeline 119 selected.
    - **CI settings…** on the rail: by hand with `http://127.0.0.1:8795` and `sandbox/theta` (one lookup) gave "Woodpecker at 127.0.0.1:8795 · sandbox/theta, set by hand"; None gave "CI is off for this repo"; detection came back.
    - **Light theme**: the list, the tree and a confirmation.
    - **The token forgotten** from its dialog took the tab back to "No Woodpecker token is saved…", and the entry left Windows Credential Manager.
    - The check found the tab squeezed between the Log's side panes, its links drawn as grey buttons, and the subject column a few letters wide with the duration clipped; all fixed before the commit. Nothing was sent to a real Woodpecker server: the first real use of each action is the author's.
- [x] Phase 56: Deploys and environments (see CI and deploys from refrail).
  - **The core** (`src-tauri/src/deploy.rs`, over phase 55's `ci.rs` and `woodpecker.rs`):
    - **Targets from the pipelines.** `read_pipelines` lists the files under the repo's `config_file` on the server (`GET /api/repos/<id>`, now `Woodpecker::repo_by_id`; Woodpecker's own defaults when it names none) at a commit with `git ls-tree` and reads them with `git show`. A file counts as a deploy pipeline when its `when` has `event: deployment` (a scalar, a list in brackets or a list below). `case_targets` takes the arms of a `case` on `CI_PIPELINE_DEPLOY_TARGET` (`prod)`, `prod|staging|dev)`), in order, without `*)` and without the arms of other `case`s nested in it or beside it (a `case "$1" in` in a shell function). `evaluate_choices` takes every `NAME in ["a", "b"]` of the `evaluate:` lines, inside `not (…)` too, and merges the values across files. No YAML library.
    - **Settings** (`Settings`: the usual target, hidden and added targets, the variables last deployed to each target) live in `repo_pref` under the key `deploy`; a settings back to nothing removes the entry. `merge` puts the usual target first (the one set, else prod when any source names it, else the first not hidden), then the pipelines' order, then history's (newest first), then the author's own, the hidden ones last, each marked with its sources.
    - **Where each target is.** `environments` reads the deployments newest first (`event=deployment`, every state, so a running one is seen) until every known target has a successful one or after ten pages of 50. A target's label is its newest success: a newer failed deployment does not move it. `labels` gives the Log the usual target, the known targets (the pipelines at the trunk on origin, and the author's own) and that.
    - **The build to deploy** (`build_of`): the commit's newest passed `push` or `manual` pipeline, searched in ten pages of passed builds.
    - **The move** (`movement`): `git rev-list --count` both ways between the target's commit and the one deployed gives same, forward, back or diverged, with up to 50 commits listed each way (`git log`). When the target's commit is not in the repo, the caller's `git fetch --prune origin` runs once (logged in the Console), and the move is "unknown" if it is still missing.
    - **The deploy** (`Deploy`: build, commit, target, variables, task): `check()` refuses a missing build ("No passed build of 46423a91: its image does not exist."), a target that is not a name, a task that is not one line, a variable that is not a name or takes one of the request's own names (`event`, `deploy_to`, `deploy_task`). `path()` is the exact request, `POST /api/repos/<id>/pipelines/<build>?event=deployment&deploy_to=<target>[&deploy_task=…]&NAME=value`, each variable once (its last value) in name order, encoded as phase 55 encodes. `deploy` sends it and says "Pipeline 131 deploys 46423a91 to prod." or "No workflow of this repo runs on a deployment to prod: Woodpecker started nothing."; `remember` keeps its variables for that target.
  - **Commands** (`lib.rs`): `deploy_labels`, `deploy_plan`, `deploy_move`, `deploy_request` (the request the dialog shows, built by the same code that sends it), `ci_deploy` (a ⇄ Request entry in the Console with the title and the answer), `deploy_settings`, `deploy_settings_set`. `deploy_labels` answers nothing for a repo without a Woodpecker and a token, so the Log draws no labels and offers no deploy there.
  - **The UI**:
    - **Labels in the Log** (`src/log/EnvLabels.tsx`, drawn first among a row's labels): `◆ prod`, `◆ prod & staging` for several on one commit, in a new `env` color (cyan, 4.5:1 on the background in every preset, 6.5:1 with Strong; the theme cases pass), the selected row's text color on a selected row; a deployment running is `◇ staging`, hollow and in italics, on its own commit. Hover: "prod: deployed 2 days ago by olga, pipeline 122". The view menu's new Environments section: All targets, Usual target only, Off (nothing is read with Off).
    - **When they are read**: when the repo opens; when its refs move, at most every 5 minutes (agents move refs all day); right after a deploy sent from refrail; and while a deployment runs and the Log is shown, the newest page every 10 s, merged into what is shown.
    - **Deploying**: the Log's row menu has "Deploy to prod…" (the usual target) and "Deploy…"; the CI tab has both on a passed push or manual pipeline, in its row menu and its header. Both open `src/ci/DeployDialog.tsx`: the repo, the commit, the build it runs again ("pipeline 117, push on dev, passed"), the target list (the usual one first, "Other targets" under it, marked when only in history or only the author's), the move in words with both commit lists folded, the variables (a list of the values its pipeline files test for each, named under it, then free rows), "More: deployment task…", the exact request, and a button that names it all, "Deploy 0804bf5d to prod". Warnings in the warning color, not blocking: "Not your usual target (prod)." and "A deployment to prod is running (pipeline 126)." Blocking: no passed build (with "Run build on dev…", which opens phase 55's Run build in the CI tab on the branch whose tip is the commit, else the trunk) and a repo whose Woodpecker settings do not allow deployments. After the click: the CI tab opens on the new pipeline with the server's words above the list, and the Log reads the targets again.
    - **Settings** in the rail's "CI settings…": a table of the targets found (the pipelines, past deployments, the author's own) with Usual (a radio) and Offered (a check box), and "Your own targets".
  - **Deviations from the plan.**
    - The fixtures are not copies of the five repos' `deploy.yml`: refrail is public, and those files hold secret paths and hosts. They are synthetic with the same shapes: 8 targets with a `*)`, 3 targets, a file with only a `case "$1"` in a shell function (0), `prod|staging|dev)` with `$CI_PIPELINE_DEPLOY_TARGET` unbraced, and the site lists with `not (…)`.
    - The settings have their own key (`deploy`) in `repo_pref` beside phase 55's `ci`, not fields in its JSON: they outlive a change of where the CI is.
    - Deployments are read in every state, not only `status=success`: the running ones are the hollow labels and the "is running" warning.
    - The menu items end in "…", as every item that opens a dialog does.
    - The CI tab names "Deploy to prod…" once the Log has read the usual target; before that it offers "Deploy…" only.
  - **Tests** (`deploy`, 8): targets and variables from the fixtures, with the files that test each variable; a commit's deploy pipelines read from its config folder, a file outside it and a build file left out, the default folder when the server names none; the merge order with a usual target set, hidden and added ones, and none named prod; where each target is from a fake pipeline list with a newer failed deployment that does not move prod, a running one, a page cut short, every known target found on page one, an unknown target that reads on, and a re-read of one page; a commit's passed build, case-insensitive; forward, back, diverged, same and unknown moves on a throwaway repo, with one fetch for a missing commit; the exact deploy request with its variables, task and encoding, its token and no body, and each refusal; settings kept, variables remembered per target and forgotten when sent without, and the entry gone when nothing is set.
  - Checked in the sandbox build on `theta` (`woodpecker/build.yml`; `deploy.yml` with prod, staging, dev and demo; `deploy-site.yml` testing `SITE` in staff, student and all; 60 commits on dev, feature/retakes and hotfix/exam-dates) against `p56-fake.mjs`, phase 55's fake with deployments: a failed one to prod newer than the last good one, one to staging, an old `qa-old` known only from history, and a build running on the tip.
    - **Labels.** `◆ staging` on step 55, `◆ prod` on step 50 (the failed 124 did not move it), `◆ qa-old` on step 29; hover "prod: deployed 1 h ago by olga, pipeline 122". The row menu had "Deploy to prod… | Deploy…".
    - **Forward.** Step 57: build 117, "prod is at 8a2c4aed (deployed 1 h ago, pipeline 122); this moves it 7 commits forward." with the seven listed; with `SITE` set to all the request read `POST …/pipelines/117?event=deployment&deploy_to=prod&SITE=all`, and the fake got exactly that, with the token and no body. The CI tab opened on 126 with "Pipeline 126 deploys 0804bf5b to prod." above the list. The Log showed `◇ prod` on step 57 while 126 ran, then `◆ prod` there once it passed, "deployed just now by tester".
    - **Rollback.** Step 47 while 126 ran: "this moves it back 3 commits: a rollback.", the three it drops, "A deployment to prod is running (pipeline 126).", and `SITE` remembered as all from the last deploy to prod.
    - **Another line.** The hotfix tip to staging, build 59 on hotfix/exam-dates: "this moves it to another line: 2 commits not on staging, 8 commits on staging dropped.", both lists, "Not your usual target (prod)."
    - **No build.** Step 59, its pipeline 125 still running: "No passed build of 8fb34d5e: its image does not exist." and the button off; "Run build on dev…" opened Run build in the CI tab on dev, and nothing was sent.
    - **Usual target only** in the view menu left `◆ prod` alone. **CI settings…** listed prod and staging (the pipelines, past deployments), dev and demo (the pipelines) and qa-old (past deployments), prod the usual one. The CI tab's row menu on 117: "Restart… | Deploy to prod… | Deploy… | Show commit in Log | Open in browser ↗", and its header had "Deploy to prod…".
    - **The Console**, after step 56 was sent to staging: a ⇄ entry with `POST …/pipelines/116?event=deployment&deploy_to=staging`, "Deploy 61078832 to staging" and "→ Pipeline 127 deploys 61078832 to staging."
    - **Light theme**: the labels and the dialog.
    - **The token forgotten** from a step log's token dialog; the entry left Windows Credential Manager.
    - The check found three things, fixed before the commit: the variable note named every deploy file, not the ones that test it (now "SITE: the values woodpecker/deploy-site.yml tests.", each variable with its own files); the button said only "Deploy" for a commit with no build (now "Deploy 8fb34d5e to prod", off); and the CI pipeline header, with "Deploy to prod…" in it, ran past the pane (it wraps now).
- [x] Phase 57: The rail and the tabs keep the author's arrangement (see From use after 0.1.8).
  - **Worktrees** (`src/RepoRail.tsx`): the set of repos shown with their worktrees replaces the set of those folded, starts empty and is kept in `refrail.worktrees.open`.  (In the store since 2026-12-22, see From use after 0.1.8.)
  - **Order**: `ordered` sorts the repos of no project by `refrail.repos.order`, and a project's repos come in the project's own order, before the pins are put first; `bands` says which repos a repo moves among (the pinned ones, a project's pinned ones, a project's others, the rest), and `reorder` writes the band's new order into the places its members held, in the pins for a pinned band, in the project (saved with `save_projects`) for a project's others, else in the order (the order is filled out with every repo first, so the other groups keep theirs). The drag is pointer events on the row (5 px before it moves; a line above the row it lands before, or below the last; Escape; the click after a drop is swallowed), not HTML drag and drop. "Move up" and "Move down" in the repo menu call `reorder` too.
  - **Tab** (`src/App.tsx`, `open`): the tab shown is kept when it is one of Log, Files, CI, Stats and Console and the repo is readable, else the Log; Files and CI are marked seen when kept, so the new repo's are drawn at once.
  - Checked in the sandbox build on six throwaway repos (alpha with two worktrees, gamma with one), driven over the DevTools port:
    - **Folded**: the rail read "alpha +2 | beta | delta | epsilon | gamma +1 | zeta" with no worktree row; alpha's ▸ showed alpha-one and alpha-two and kept it.
    - **Drag**: epsilon dragged up showed itself dimmed and a line above beta, then a line below zeta when dragged past the end; dropped there, it went last, the click after the drop opened nothing, and Escape on a drag of zeta left the order as it was. Move up put zeta above gamma.
    - **Kept**: after a restart the rail had the same order and alpha still unfolded.
    - **Pinned and projects**: delta and gamma pinned, gamma dragged above delta reordered the pins; dragged among the unpinned it stayed pinned, last of them. A project of alpha, epsilon and zeta listed them in the order, and zeta dragged above alpha went first in it, the other repos keeping their places.
    - **Tabs**: Files on alpha stayed Files on beta (its tree drawn), CI stayed CI on gamma ("No CI found for this repo"), Stats on delta and Console on zeta stayed; alpha with a worktree's Changes tab open went to the Log on beta, the Changes tab gone.
    - Seen while checking, from the code rather than a failure: a drag released outside the window would never have ended. The row now captures the pointer once the drag moves, and the window losing focus ends a drag as Escape does.
- [x] Phase 58: Lines added and removed in the details pane (see From use after 0.1.8).
  - **Core** (`src-tauri/src/diff.rs`): `commit_lines` returns `[added, removed]` by path (null for a binary file) and whether it added up separate commits. The chain test the Diff tab used is now `is_chain` and `chain_base`, shared by both. Three new tests: one commit, a chain, a pick with a gap and a root commit on the history the diff tests use; a rename carrying its old name's lines across a gap, with a binary file left uncounted; and the `-z` parser on a rename and a binary entry. 252 tests in all; fmt and clippy on all targets clean.
  - **UI**: `Details.tsx` asks for the counts beside the file list and shows them only for the same selection, so a quick walk down the Log never mixes two; "counting lines…" until they come. `FileTree.tsx` takes an optional `lines` map and draws `LineDelta`; the Diff tabs don't pass it yet.
  - Checked in the sandbox build on a throwaway repo of four commits (a file grown and trimmed, a rename with a line added, a binary file), driven over the DevTools port, in the dark and light themes (screenshots in `output/lines/`):
    - **One commit**: "2 files +1 −5", models.py −5 and README.md +1.
    - **The rename**: "2 files +1 −0 1 binary", tools.py ← helpers.py +1, logo.png "binary"; the zero side is faint.
    - **A chain of three**: "3 commits · 5 files +23 −6 1 binary", src +21 −6, tools.py +1 −1, the tooltip naming one change from the oldest one's parent.
    - **Two with a gap**: "2 commits · 4 files +22 −6", the tooltip saying each commit's own changes are added up.
    - All four agree with `git log --shortstat` and `git diff --numstat` on the same commits.
- [x] Phase 59: The trunk as a straight line on the left (see From use after 0.1.9).
  - **Core** (`src-tauri/src/graph/layout.rs`): `Layout::build_with_trunk` lays out the trunk lines first (from the trunk refs, or from the lines a filtered view is given), then what was merged into them, then the heads, through one `walk` shared by both. `trunk_rank` puts `origin/<name>` before `<name>`. `rows` shifts lanes by one above the topmost trunk commit, and `visible` never cuts an edge between two trunk commits. `narrow` passes the full history's `trunk_line` of each shown row. New tests: the screenshot's shape (lanes, widths, nothing in lane 0 above dev, dev's color down its line), origin before local (a diverged local `dev` is a branch, one behind adds no lane), trunk edges kept whole among cut ones, a trunk line given from outside, and a filtered view whose trunk tip is hidden (a sandbox repo); the random histories now start main below the top, so the window tests cross the shifted rows. The last two fail with the hint or the rule taken out. Three tests changed where the new rule moves lanes. 257 tests in all; fmt and clippy on all targets clean.
  - **ksu24.back**, read with `--example lanes`: all 18,454 commits of `origin/dev`'s first-parent line are in lane 0 and no other commit is; `origin/master` and `master`, old points on that line, add no lane. The top of the log is the sketch the author agreed to: `worktree-grb-…` and `schedule-group-fix` in lanes 1 and 2 above `dev`, `academic-planning` and `worktree-scale200` to the right of the trunk.
  - Checked in the sandbox build on a throwaway repo of that shape (`output/tools/p59-sandbox.sh`; `dev` with a merged `feat/x`, `master` and `origin/master` behind it), driven over the DevTools port (`output/tools/trunk-check.mjs`; screenshots in `output/trunk/`): the trunk one olive line in lane 0 from `dev` to the merge, blue below `origin/master`; the branches newer than `dev` in lanes 1 and 2 with lane 0 empty above it; `feat/x` to the right of the merge. Filtered to "schedule", which hides `dev`'s tip, the two trunk commits stayed in lane 0 and the four `schedule-group-fix` commits in lane 1.
  - Seen while checking, not changed: `schedule-group-fix` hashes to a hue close to `dev`'s fixed olive, so in ksu24.back the two read as one color.

- [x] Phase 60: The Branches board as the repo is (see From use after 0.1.10).
  - **Core.**
    - `github::query` reads the waiting state (`CiState::Waiting`, a check's `since`), and `Ci::settled` counts it as open.
    - `github` keeps a waiting commit fresh whatever its age, and a commit it does not know for a minute; `store` schema 10 drops the CI cache once.
    - `ops`: `Request::Push` and its plan; Finalize's CI gate words each state.
    - `stats::board` lists `refs/heads/` beside origin's branches, counts `unpushed` with `plans::on_no_origin_branch`, and gives each row its author and commit dates.
    - `--example github -- <repo> [commits] [branches...]` prints the named branches' CI; `--example stats` prints both dates and the local marks.
  - **Tests.** Woodpecker's approval, a pipeline that runs, a job waiting for reviewers, a first-time contributor's run and a partly read list (query); the cache rules for an unknown and a waiting commit (github; fails with the waiting rule taken out); Finalize blocked on waiting; Push creating, fast-forwarding, refusing to force, a trunk and a missing branch; local rows, "+1 local" and the dates (board). 262 tests; fmt and clippy on all targets clean.
  - **ksu24.back**, read only. GitHub answered the new query: `academic-planning` and `diploma-supplement` read as waiting (since 18 and 3 December), `schedule-group-fix` and `claude/vigilant-sagan-6hx1wk` as passed, `origin/dev` as failed. The board (`--example stats`) opens with `fix/scale-wiring-lesson-set`, local, +1 and nothing behind, in 641 ms.
  - Checked in the sandbox build (`output/tools/p60-sandbox.sh`, fake GitHub `p60-fake.mjs`, driver `p60-check.mjs`; screenshots in `output/board/`): `local-fix` marked local with Push, `ci-passed` with "+1 local", ⏸ on `approval-wait` "for 3 days", `rebased` written 12 days ago with today's commit date in its tooltip. Finalize on `approval-wait` was blocked with "CI is waiting for approval"; Push created `origin/local-fix` with one plain push, and the board then had it ready to finalize.
  - Found in the check and fixed: the board asked GitHub about the local row's tip and kept that "unknown" answer for ten minutes, so the pushed branch showed no CI; the popover cut "waiting for 3 days" off (it is in the header now).
  - Not changed: the board does not poll CI by itself, so a pushed branch's checks appear at the board's next reload (in the check, ✓ on `local-fix` a minute after its push).

- [x] Phase 61: Lines added and removed in the Diff tab's tree (see From use after 0.1.12).
  - **Core.** `diff::lines` counts any spec: commits through `commit_lines`, a compare and two trees through `git diff --numstat -z`, a worktree through `worktree::lines` (plumbing `git diff-index --numstat` against HEAD, so the index is never written, and each untracked file counted on disk as all added; binary or over 2 MB, no count). Command `diff_lines`.
  - **Tests.** Two trees and a compare count as the chain they span, and one commit as `commit_lines` does (diff); the changed worktree's counts, a touched file left out, the untracked file all added, a binary and an unended file, with the index bytes and time checked unchanged after (worktree). 262 tests; fmt and clippy on all targets clean.
  - **UI.** `DiffView.tsx` asks for the counts beside the file list, keeps them only for the listed spec, and asks again whenever the list is read again (a worktree's change, the refs moving). The head reads "4 files +8 −2"; each file and folder its own `+added −removed`.
  - Checked in the sandbox build on a throwaway repo (`output/tools/diff-lines-check.mjs`; screenshots in `output/diff-lines/`): one commit "3 files +6 −2"; a chain of two "4 files +8 −2"; the Changes tab "2 files +4 −4", `untracked.txt +4`, and after `app.txt` was edited on disk "2 files +5 −3" within the 2 s poll.

- [x] Phase 62: Dividers between stacked panes (see Dividers between stacked panes).
  - **UI.** `src/panes.tsx` holds the one divider: `Splitter` between panes side by side (moved from `App.tsx`) and `RowSplitter` between stacked ones, over `usePane` (size, resize, keep, reset). A size is saved when the drag ends, not for each pixel. `main.tsx` reads the sizes before the first render.
  - **Core.** `panes.rs` keeps the sizes as JSON in the app-wide preferences of `refrail.db`; commands `pane_sizes` and `save_pane_sizes`. 263 tests on this branch, one of them new; fmt and clippy clean.
  - Checked in a release build on the phase 53 sandbox (1400×860, screenshots in `output/dividers/`, not committed), the digest lengthened by hand: dragged between its limits it went from 60 px to all but 160 px of the tab, and the log drew rows to its new bottom; the file tree went from 376 to 526 px. At 900×500 both gave way (285 and 386 px) and came back at 860. Hidden and shown, the digest kept its height. The app was killed right after the last drag and all three sizes were there on the next start, the rail's having moved over from the webview's storage. A double-click put both back.

- [x] Phase 63: Copy a path from the changed files' tree (see Copy a path from the changed files).
  - **UI.** `src/copyPath.tsx` holds the menu items, the key and the "Copied ..." of the Files tab's tree, now shared. `FileTree.tsx` draws the right-click menu itself, for files and folders, with the caller's own items (the details pane's) above.
  - Checked in a release build on throwaway repos (screenshots in `output/combined/`, not committed), the clipboard write caught in the page: by the key and by the menu, in the Diff tab and the details pane, `xlsx.py` gave `features/schedule_excel_import/parsers/xlsx.py`, its folder's folded row `features/schedule_excel_import/parsers`, a deleted file its old path and a renamed one its new path; the Files tab copies as before. In the same run the Diff tab's tree had its line counts, and a project's repo order and the dragged panes were kept over a kill.

## From daily use after M2 (2026-12-01)

What the author noted after a day on refrail, and what came of each point. The author chose the three open questions (the recommended answer each time); phase 10 built the rest.

1. **Pin repos to the top of the rail.** Done. "Pin to top" and "Unpin" in the rail's context menu; pinned repos come first, in the order they were pinned, with a line under the last. The pins live in the webview's storage, like the favorites (a UI preference the Rust side never needs).
2. **Per-repo notifications.** Done. The rail's context menu sets a level per repo, kept in the SQLite store (`repo_pref`):
   - **Rules** (the default): as before.
   - **Everything**: the rules, plus a line for anything new, such as "In all: 3 new commits on fresh-idea and topic."
   - **Off**: nothing is shown, the Console still logs it with "(not shown: notifications are off for this repo)", the badge still counts, and the rail marks the repo with 🔕.
3. **A count of new commits since you last looked, across all origin branches.** Already there since phase 4: the blue number on the rail. The orange dot is a worktree with uncommitted changes.
4. **Branch order and colors.** Done.
   - Order: one everywhere (the branch tree, the details pane, since 2026-12-28 the ref labels in the log): origin's `master`, `main`, `dev`, then the local ones (before 2026-12-28 each local before its origin copy), favorites, your own branches (you wrote the tip), then the newest. The refs now carry the tip's date and author for it.
   - Colors: a hue from a hash of the branch's color id (the same JetBrains `13 × hashCode` the lanes already used, spread by a golden-ratio mix), at one OKLCH lightness and chroma (since phase 18 the theme's: 0.72 and 0.12 on a dark background, 0.56 and 0.14 on a light one), in the spirit of django-model2puml's `app_name_to_colour`. `dev` keeps the reference olive and `main`/`master` a fixed blue. The same color is on the lane, on the ref label's icon, as a dot in the branch tree, and beside each name under "In N branches".
   - A trunk keeps its color down its own line even when a branch grows from its tip. In the JetBrains layout such a tip is no head, and its line took the first branch's color, which contradicted the tree's dot. Only colors change; the lanes stay as laid out.
5. **The branch panel.** Done.
   - It starts folded into a narrow "Branches" strip; « folds it again, and the choice is remembered.
   - Right-clicking a ref label in the log opens the same branch menu as the tree: highlight, show, show only, hide, compare, new branch, finalize, rebase, delete.
   - Sync and Clean up moved to the log toolbar.
   - Clicking a branch in the tree highlights its commits (and shows its tip) instead of filtering; a double-click still filters.
6. **Act on a branch from the graph.** Done.
   - Hovering a dot or an edge highlights that branch: its lane thicker, the rest dimmed.
   - Clicking an edge collapses the branch's run into one dotted edge, keeping its tip and the commit it forked from. A "1 collapsed" chip in the toolbar, or a click on the dotted edge, expands it again.
   - "Hide" in a ref label's menu leaves the branch (and its origin copy) out of the log. A chip such as "1 branch hidden" shows them again, and hidden branches are kept per repo.
   - A highlight from the tree or a menu stays until Esc, or a click on its chip.
7. **Rows below a commit flicker deep in a long history, until a commit is clicked.** Fixed the same day.
   - Cause: once the log's row cache was full (30 chunks of 200 rows), `LogView` dropped the chunk farthest from the chunk that just arrived, not the one farthest from the viewport.
   - So with the selection near the top and the view deep in the history, loading the view's chunk evicted the selection's chunk, and re-fetching that evicted the view's bottom chunk, over and over. Clicking a commit in view moved the selection there and ended the loop.
   - The fix: the chunks farthest from the viewport go first, and never one the viewport or the selection needs.
   - Checked on ksu24.back (21,017 rows) with row 0 selected, scrolling 100 rows at a time:
     - Before, idle at row 12,000, 13 of 30 samples taken 100 ms apart had blank rows.
     - After, none of 30 at row 12,000, none of 30 at row 20,000, and none of 20 back at the top.
8. **"In 307 branches" listed every one.** Done. The details pane lists them in the order of item 4, with a color dot each, and shows the first 8 with "and N more" to expand.

## From use after M4 (2026-12-01)

The author, after Stats proved useful, asked for three things; the decisions are theirs, from the options offered.

1. **Hide a repo** (phase 12, done). "Hide" in a repo's menu in the rail. A hidden repo also leaves the background fetch, the notifications, the unread totals and the tray count, until it is unhidden. "Hidden (N)" at the bottom of the rail unfolds the list, each with "Unhide". Kept in the store (`repo_pref`), since the schedule has to know.
2. **Longer Stats periods** (phase 12, done): 6 months, 1 year and all time next to 7, 30 and 90 days. The day grid and the commits chart turn into weeks for 6 months and a year, months for all time. The first read of a long history fills the per-commit cache once; it is measured on `django` and `ksu24.back` before the period is offered.
3. **Projects** (phase 13, done): a project is a name and repos **picked by hand**.
   - "Add to project" in a repo's menu (an existing project or a new one). Repos sharing a name prefix (`ksu24.*`) are offered as a group; the author confirms.
   - The rail folds a project's repos under its name. The project's row opens Stats across its repos:
     - activity per person (one person across repos, by the mailmapped name);
     - `time:` totals with a per-repo split;
     - hotspots named with their repo;
     - one branch board with a repo column.
   - A ticket id or branch name found in several of the repos is shown once with its repos. The Log stays per repo.
4. **Code insights.** The author picked these, one by one, from twelve offered:
   - From the code that exists (phase 14, done), read by `git blame` of the trunk tip in the background. The cache is per file version, so a new trunk tip re-reads only the files that changed.
     - **Code survival.** The lines each author wrote that are still in the trunk, and a cohort chart of the lines alive today by the quarter they were written. Also the share of each quarter's lines still alive.
     - **Ownership and bus factor.** Per folder, who wrote its surviving lines, and the folders where one person holds most of them and has not committed for a while.
     - **Growth.** Lines by language and by top folder, month by month.
   - From the history (phase 15, done), in the Stats tab's Patterns section:
     - **Churn.** Lines removed or rewritten within three weeks of being added, per author and folder. It needs per-commit hunks (`git log -p --unified=0`), cached like the line counts.
     - **Change coupling.** Pairs of files that change in the same commits, as a share of each file's commits. In a project, it includes files in different repos changed by the same person on the same day.
     - **Reverts and quick fixes.** Reverted commits, and fix commits that change, within a week, files a feature commit had just changed.
     - **Tests alongside code.** The share of changes to code that also change tests, per scope and per person.
     - **Commit types and scopes.** Shares of `feat`, `fix`, `chore`, `docs` and `test` by month, the fix ratio per scope, and hours per scope from `time:`.
     - **Rhythm.** A weekday by hour grid of commit times, for the team and per person.
   - **The code map** (phase 16, done), the author's "interactive draggable and surfable graph", left open to design.
     - First version: a force-directed map of the repo's folders, unfolding to files on a double-click. A node is sized by its surviving lines and colored by its main owner. Change coupling draws the links, and people are nodes joined to what they own.
     - Drag, zoom and pan. Hovering shows the numbers, and a click chooses a node, whose card filters the Log to that path or person. A month slider replays how today's code was written.
     - Judged by use before it grows.
   - Not now: AI share (agent-co-authored code), tickets, and lead time with PR review times.

## From use after v0.1.3 (2026-12-03)

The author asked for three things, showing PyCharm's diff window and another app's theme settings.

1. **Two ways to read a file's diff** (phase 17, done; see Diffs). Unified, as now, and side-by-side, as PyCharm's default viewer:
   - The old file on the left and the new one on the right, each scrolling on its own and kept in step with the other. The gutter between them holds both line numbers and the bands that join each change to its other side: blue for a changed block, green for an added one, grey for a removed one.
   - The whole file, or only the changes with the unchanged stretches folded ("Collapse unchanged", as in PyCharm). The side-by-side viewer starts with the whole file and the unified one with the changes, and each keeps its own choice.
   - Words changed inside a changed block are marked in both viewers: a diff of the block's words, not only of each line's common start and end.
   - The number of changes, and the next and previous change (F7, Shift+F7), as in PyCharm.
   - Whitespace: not ignored, ignored (`-w`), or ignored with blank lines (`-w --ignore-blank-lines`).
   - The viewer chosen is remembered.
2. **Themes** (phase 18, done; see Progress), after the settings screen the author showed:
   - Mode: System, Light or Dark. System follows the operating system and switches with it.
   - A preset per mode. Dark: Default Dark (today's look), Catppuccin, Dracula, Everforest, Gruvbox Material, Monokai, Nord, One Dark Pro, Tokyo Night, Solarized Dark, Vesper. Light: Default Light (after JetBrains' Light), Catppuccin Latte, Solarized Light, Everforest Light, Gruvbox Light, One Light.
   - Background, foreground and accent of each mode can be changed from the preset's, and every other color is derived from those three: panels, borders, muted text, selection, hover, the current-branch tint.
   - Contrast: Default or Strong.
   - Font and font size of the interface (12 to 16 px), and the code font.
   - A preview in the settings: a few log rows with lanes and labels, and a diff.
   - What it touches: about 100 colors written into `App.css` and 80 into the canvas and chart code move to variables read at draw time. The lanes' OKLCH lightness and chroma, the diff colors, the chart series (checked with the palette validator in both modes) and the code map's colors get a light variant. The window's title bar follows the mode.
   - Kept in the webview's storage, like the other display choices.
3. **The code map replayed by week, month or quarter** (phase 17, done; see Stats, "How phase 16 settled the code map"). A choice beside the replay's slider; ▶ plays a week faster than a month and a quarter slower.
   - A week needs to know the day each line was written. Blame was cached by month, so the cache now keeps the day, in a new table: each repo's blame is read again once in the background after the update (about 7 minutes for ksu24.back), and the Code section's quarters come from the day.

The next day (2026-12-04) the author noted two more, from the log and a finalize blocked by a running Woodpecker build:

4. **A commit's dot drawn twice.** Done. It was the mark of a commit new on origin since the repo was last opened: a green dot just after the graph, which read as a second node. The log now writes a small green "new" there; the catch-up bar keeps its dot beside the count.
   - Found while checking it: the log keeps each repo's view, and refs that moved while another repo was open (a background fetch) did not drop it, so opening that repo showed its old history under "2 new commits on origin" until ⟳. The UI now remembers which repos' refs moved, and the log reads such a repo again when it is opened.
5. **From Finalize to the CI.** Done; see GitHub, "CI gate on finalize". The dialog links the running or failed check's own page and the commit on GitHub, so a Woodpecker pipeline is one click away instead of two. GitHub already hands its address over: a commit status's `targetUrl`, a check run's `detailsUrl`.

## From use after phase 17 (2026-12-07)

The author, with the side-by-side viewer in daily use, asked for two things. Both only read: **a file is never edited from refrail**, now or later (the author's words). That is also invariant 1, since refrail writes no working tree, so neither view has an edit mode, a save, a stage, or an "open in editor".

1. **Blame beside each line of a diff** (phase 19, done; see Diffs). As planned, with two changes in the drawing: each column is 150 px, so the side-by-side gutter grows by 300 px rather than 240, and the diff's own commits are told by the link color and the hover card ("One of the commits of this diff") rather than by the words "this commit". The plan as written:
   - Each side is blamed at its own revision, so the lines a change removed say who wrote them and when:
     - one commit: the left side at its first parent, the right side at the commit (a root commit has no left side);
     - a chain: the left side at the oldest one's parent, the right side at the newest;
     - a branch against a base: the left side at their merge-base, the right side at the branch tip;
     - a selection with gaps: each commit's section at its own parent and itself (up to 10 sections; past that blame is off, with a note);
     - a rename: the left side under the old path. An added file has no left side and a deleted one no right side.
   - The unified viewer reads context and added lines from the right side's blame and removed lines from the left's.
   - **Core.** `git blame --incremental <oid> -- <path>`, with `-w` when the viewer ignores whitespace (git has no blame option for blank lines). The parser of `code/blame.rs` already reads this format. It keeps runs of lines (first line, count, commit) and the commits they point to: id, author, author time, summary, and the path at that commit, so a click can open the right file under a rename. A blame at a commit never changes, so an in-memory cache keyed by (repo, commit, path, whitespace) of the last 64 files needs no invalidation. A side's revision is resolved to a commit id (`rev-parse`, `merge-base`) first.
   - **When.** The diff is drawn first and never waits. Both sides' blames start together and fill the gutter when they come back; the background Code job holds 2 of the 4 local git slots, so a viewer's blame is never stuck behind it.
   - **UI.** A "Blame" toggle in the diff toolbar, remembered like the viewer.
     - Each run of lines from one commit shows its date and author once, at its first line, on a band shaded by age (the file's newest lines strongest). Lines written by the diff's own commits are marked "this commit".
     - Unified: a column before the two line-number columns. Side-by-side: a column beside each side's line numbers in the middle gutter, which grows by about 240 px while blame is on.
     - Hovering shows the commit's id, author, date and time, and subject. A click selects the commit in the Log; Alt+click opens that commit's diff of the file.
     - Asked for after phase 20, when long names were cut ("Kyrylo Va…"): the column's inner edge is dragged to widen or narrow it, as the side panels are, from 80 to 480 px (150 at first). One width serves the Files tab and both diff viewers, follows the drag in all of them, and is kept between runs; a double-click on the edge goes back to 150. In the side-by-side viewer each side's column has its own edge, and both move together.
   - **Measured** (read only, this machine, one file each): the six files changed in the most commits blame in 0.14–0.63 s on ksu24.back (`CHANGELOG.md`, 16,274 lines and 763 commits, the slowest) and 0.38–0.67 s on django. ksu24.front-new's 11,000–12,000-line translation files take 0.33–0.95 s. django's `tests/admin_views/tests.py` (8,395 lines) takes 1.2 s, the slowest found. `-w` costs up to 40% more, and blaming at `HEAD~50` instead of the tip costs the same.
2. **The Files tab** (phase 20, 4–6 agent hours; done, see Progress): a repo's folders and files as a revision has them, apart from any selection in the Log, and each file read only with its blame.
   - A "Files" tab between Log and Stats, per repo (a project shows the same note as the Log).
   - **Which revision.** A picker above the tree: the checked-out branch by default, then the local and origin branches and tags in the branch tree's order, and any commit opened from elsewhere ("Browse files at 3f2a1b9c"). The choice is remembered per repo. A branch that moves is read again, as the Log is.
   - **The tree.** `git ls-tree -r -z --long <commit>`, once per tree id: 12,550 entries in 367 ms on ksu24.back, 7,010 in 225 ms on django, 3,612 in 112 ms on ksu24.front-new.
     - Rows have one height and only those in view are drawn, so 12,550 files cost what 50 do.
     - Folders holding one folder are compacted, as in the changes tree. Each folder shows its file count, each file its icon and, on hover, its size. Symlinks and submodules are marked as such.
     - A filter box (Ctrl+P) narrows the tree to matching paths; Enter opens the first match.
   - **A file.** `git cat-file blob <blob id>`.
     - A NUL in the first 8,000 bytes makes it binary, as git decides: "Binary file, 24 KB".
     - Over 2 MB, or with a line over 10,000 characters, it shows the first part and offers the rest. ksu24.back has two 7.8 MB JavaScript files of 34 lines each.
     - Text is read as UTF-8, with bad bytes replaced and CR before LF dropped.
   - **The viewer.** It reads like the side-by-side viewer with one pane: rows of one height, only those in view drawn, line numbers, and the blame column of phase 19 behind the same toggle. Drawing only the rows in view hides the rest from the webview's own Find, so the viewer brings its own:
     - Ctrl+F finds in the file, marking every match with a count, and Enter or F3 goes to the next.
     - Ctrl+G goes to a line.
     - A click on a line number selects the line, Shift+click a range, and Ctrl+C copies it.
     - Above it are the path as breadcrumbs (a click opens that folder in the tree), the revision, the size and line count, and buttons for Blame, History (the Log filtered to the path, as the map's card does) and Copy path.
   - **From blame.** A click selects the commit in the Log, and Alt+click opens its diff of the file, as in phase 19. "Blame before this change" opens the file at that commit's parent, at the same line, as PyCharm's "Annotate Previous Revision".
   - **Ways in.** The tab itself. "Open file" in a diff tab, at the right side's revision and its first change. "Open at this commit" in the details pane's file menu. "Open file" on a file's card in the map.
   - Remembered per repo: the revision, the open folders, the file and where it was scrolled.
   - Every read goes through `git.rs`: `ls-tree`, `cat-file`, `blame`, `rev-parse`, `merge-base`.
   - **Left for later**, each its own few hours:
     - The working tree as one more choice in the picker: files read from disk, uncommitted lines blamed as "Not committed yet". 1–1.5 hours.
     - Syntax colors in the viewer and the diffs, after phase 18, since each theme needs its own token colors. 2–3 hours.
     - A picture shown in place of "Binary file". Half an hour.

## From use after phase 19 (2026-12-07)

The author asked for at least ten improvements, was offered fourteen, and took all of them. They are phases 21 to 34, built in that order, each its own commit. A phase too big for one commit is split into commits that each pass every check. Phases 18 (themes) and 20 (the Files tab) stay planned and are not part of this run. What each build finds goes into Progress beside the plan, as before.

### How each phase is built and checked

Written for whoever builds the next phase, agent or person, starting with no other context:

1. **Where to resume.** The next phase is the first of 21 to 34 not ticked in Progress. Read its entry below, the Invariants and CLAUDE.md before writing code.
2. **Stop and ask the author** for anything only they can give: a token or password, a kind of write the invariants do not list, a change to an invariant, a new Tauri permission. Everything else in an entry is decided. A detail an entry leaves open is the builder's call, written down in Progress.
3. **Writes.** Only phase 31 adds a write, and it is one the invariants allow: `git replay` into `update-ref --stdin` with old values. Phases 27 and 29 read checkouts, and their tests prove they write nothing:
   - 27: the worktree's index file keeps its bytes and its modified time, and no `index.lock` appears.
   - 29: the repo's objects (`count-objects -v`) and refs (`for-each-ref`) are the same before and after.
4. **Rust.** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and the whole `cargo test` pass. New git code is tested on `testutil::Sandbox` repos (throwaway, with a local bare origin), never on a real repo. No new crate without a reason written in Progress: there is no regex crate, so a pattern is parsed by hand.
5. **UI.** `npm run build` passes. There is no UI test runner, so a pure function of some weight (the moved-lines matcher, the fuzzy matcher, the link builder) is checked from the check build's console, on cases written into the check.
6. **The check.** A release build with its own identifier (`dev.refrail.check`), target folder and data folder, run on the sandbox:
   - It starts with `REFRAIL_ROOTS` (throwaway repos with local bare origins), `REFRAIL_DATA`, `REFRAIL_FETCH_MINUTES=0` and a DevTools port. GitHub phases add `GH_TOKEN`, `REFRAIL_GITHUB_API` and `git config refrail.github` pointing at the fake server.
   - It is driven over the DevTools protocol. Each entry's **Check** says what to do and what must be seen.
   - Screenshots go to `output/phase<N>/`, and each is looked at, not only the DOM read: wrapping, overlap and clipping are what the DOM hides.
7. **Real repos** are read only. Timings come from an example binary or a read-only git command, as in earlier phases. Anything that writes runs on a sandbox repo, or on a `git clone --shared --no-checkout` copy in a temp folder.
8. **The author's own refrail** keeps running. A check build is stopped by its path, never by the process name.
9. **Done** when the entry's **Done when** holds. Then, in one commit (`feat(scope): …`), pushed:
   - Progress gets the phase ticked: what was built, measured and checked, and how it differs from this plan.
   - The requirement text above (Diffs, Operations, GitHub and so on) changes where the phase changes it.
10. **The check tools** live in `output/tools/` and are not committed: the DevTools driver, the check build's config, the sandbox scripts, the fake GitHub server.

### 21. Compare any two commits or branches (1.5–2 hours; done, see Progress)

- **What.** Two branches, tags or commits diffed in a tab, with the same viewers and blame as any diff. Today a branch can only be compared with origin's trunk, from where it left it.
- **Core.** A new `DiffSpec::Between { from, to }`.
  - Files: `git diff -M -z --name-status from to`, the two trees as they are. A file: `git diff from to -- path`, with the viewer's options.
  - `check_spec` takes each side as a ref or a commit id, refusing anything that starts with `-`.
  - Blame: the left side at `from`, the right side at `to`, each resolved to a commit first.
- **UI.**
  - With exactly two commits selected in the Log, the row menu offers "Compare these two", older on the left whichever was picked first. A plain selection of two still diffs them as today.
  - A branch's menu (in the tree and on a ref label) offers "Compare with…". It opens a picker: branches and tags in the branch tree's order, a filter box, and a commit id typed in.
  - A compare tab has a switch between "Since they parted" (`A...B`, as today) and "All differences" (`A..B`). Switching keeps the open file when it is in both lists.
  - The tab is named `A...B` or `A..B`.
- **Tests.** A sandbox repo where a branch and the trunk both changed one file after they parted:
  - `Between` lists the files changed on both sides, where `Compare` lists only the branch's.
  - One file's diff, both ways round.
  - Blame sides at `from` and at `to`.
  - A missing ref, and one that looks like an option, are refused.
- **Check.** In `theta`, `feature/retakes` against `main`:
  - "Since they parted" lists only the branch's files.
  - "All differences" adds main's later docstring, with Petro's line on the right and the blame saying so.
  - Two commits picked in the Log newest first still diff older to newer.
- **Done when** all three ways in open a tab, the switch keeps the file, and blame sits at the right commits on both sides.

### 22. Copy a link to a line (0.5–1 hour; done, see Progress)

- **What.** A right-click on a line number in either viewer offers "Copy GitHub link", "Copy path:line" and "Copy line".
  - The link names a commit, not a branch, so it never goes stale: `https://github.com/{owner}/{name}/blob/{commit}/{path}#L{n}`.
  - Lines selected first (a click on a number, Shift+click for a range; the same selection serves phase 25) give `#L{n}-L{m}`.
  - A removed line links the left side's commit and old path; any other line links the right side's.
- **Core.** `diff_sides(repo, spec, sections)` returns each section's two commit ids. It reuses `blame::revisions`, so links and blame always agree. The GitHub repo comes from `github::repo_of` (origin, or `refrail.github`).
  - When the commit is on no origin branch (`git for-each-ref --contains <oid> refs/remotes/origin`, asked when the menu opens), the item adds "(not pushed: the link opens once it is)".
  - A repo not on GitHub gets only "Copy path:line".
- **The link.** The path in `/` form, each segment percent-encoded. Built by a pure function, checked from the console on a path with spaces, `#` and Cyrillic letters.
- **Tests.** `diff_sides` for each kind of spec, on phase 19's sandbox repos.
- **Check.** `theta` with `refrail.github` set to `team/theta`:
  - An added line copies `…/blob/<right commit>/app/marks.py#L12`.
  - A removed line copies `…/blob/<left commit>/app/grades.py#L7`, under its old name.
  - A range copies `#L3-L5`. Each is read back from the clipboard.
  - Once, a link to a pushed commit of refrail's own public repo is opened on github.com and shows the same lines.
- **Done when** the three items copy the right text from both viewers.

### 23. Moved lines and pictures (2–2.5 hours, two commits; done, see Progress)

**23a. Moved lines.**
- **What.** Lines removed in one place and added unchanged in another, in the same file, are drawn as moved rather than as a removal and an addition.
  - They get their own color (violet) in both viewers.
  - Hovering says "Moved from line 120" or "Moved to line 40", and a click scrolls to the other end.
- **How.** In the UI only, after the hunks are parsed:
  - Runs of removed lines are matched against runs of added lines in the same file diff, comparing lines without trailing whitespace (and without any whitespace when the viewer ignores it).
  - A run pairs when it is at least 3 lines and 20 non-space characters long and appears once on each side. Each line is hashed, and the longest runs pair first.
  - A file with more than 5,000 changed lines is not searched.
- **Not now:** lines moved between files, and lines moved and then edited (the word diff already marks edits).
- **Check.** A sandbox commit moves a function of 12 lines lower in a file and edits one line of another function: the function shows as moved at both ends, the edit as a change. The matcher's own cases are run from the console: below the size floor, a run repeated twice, whitespace only.

**23b. Pictures.**
- **What.** A changed png, jpg, gif, webp, bmp, ico or svg shows its old and new versions side by side, on a checkerboard, with sizes and pixel dimensions, instead of "Binary file". An added picture shows only the right, a deleted one only the left.
- **Core.** `diff_image(repo, spec, section, side, path)` reads `git cat-file blob <commit>:<path>` at that side's commit (phase 22's `diff_sides`).
  - It returns the raw bytes as a Tauri `ipc::Response`, an ArrayBuffer in the UI: no base64, no JSON array.
  - Over 10 MB a side says "Too big to show (12 MB)".
- **Safety.** An svg is shown through `<img>`, where its scripts never run, never inlined into the page. The type comes from the extension.
- **Tests.** A sandbox commit that changes a png and adds an svg: each side's bytes equal the file written. A deleted picture has only a left side. A file over the cap is refused.
- **Check.** The same commit in both viewers: two pictures with their dimensions, then the svg alone on the right.
- **Done when** moved runs and pictures show in both viewers and nothing else in a diff changes.

### 24. A file's history (2–2.5 hours; done, see Progress)

- **What.** "History" on a file opens a History tab:
  - the commits that changed it, following renames, each with date, author, subject and the path it had then;
  - under the list, the selected commit's diff of that file, in the same viewers with blame.
  - ↑ and ↓ step through the commits, keeping the viewer's choices.
- **Ways in.** A diff tab's file header, the details pane's file menu, a file's card on the map, and later Ctrl+K (phase 34). "Show in Log" stays as it is, the Log filtered to the path.
- **Core.** `file_history(repo, rev, path)`: `git log --follow -M --name-status -z --format=<fields> <rev> -- <path>`, read into entries of commit, author, email, time, subject, path then and status.
  - At most 1,000 entries, with "and more".
  - Timed read only on `ksu24.back`'s `CHANGELOG.md` (763 commits) and a django file before the cap is settled.
- **UI.** A History tab kind beside the diff tabs. The list on the left (rows of one height, only those in view drawn), the diff on the right as `Commits { oids: [c] }` with the file picked through `DiffTab.want`.
- **Tests.** On a sandbox repo:
  - A file renamed once lists commits under both names, each with its path then.
  - A file deleted and added again.
  - A path that never existed gives an empty list, not an error.
- **Check.** `theta`'s `marks.py`:
  - The list runs from Olga's first commit (as `grades.py`) to the newest.
  - ↓ steps through, with the rename commit shown as a rename.
  - Blame works in each step.
- **Done when** each way in opens the history and stepping never reloads the list.

### 25. Line history (2–3 hours; done, see Progress)

- **What.** Lines selected in a viewer (a click on a line number, Shift+click for a range) offer "History of these lines". The result is the commits that changed them, newest first, each showing only the part of its diff that touched them, as `git log -L` does.
- **Core.** `line_history(repo, rev, path, start, end)`: `git log -L <start>,<end>:<path> --format=<fields> <rev>`.
  - Each entry's patch is parsed into the same `FileDiff` as a file's diff, so both viewers draw it, folded, since only the touched hunks are there.
  - The lines are those of the right side's revision.
  - At most 200 commits, with `SLOW` as the timeout. `-L` can be slow on a long history: it is timed read only on a long file in `ksu24.back` before the default cap is settled.
- **UI.** The History tab of phase 24 in a lines mode. Its header names the range, for example "app/marks.py, lines 12–20 at 3f2a1b9c". ↑ and ↓ work as there.
- **Tests.** A sandbox file whose function is changed in three commits, then pushed down by lines added above it in a fourth. The history of the function lists the three, not the fourth.
- **Check.** `theta`: the reindented block lists Olga's writing, Ivan's reindent and Maria's change, each with only those lines.
- **Done when** a range from either viewer opens its history and the numbers in the header match the selection.

### 26. Search the code's history (1–2 hours; done, see Progress)

- **What.** The Log's search box gets a mode beside its regex and match-case toggles:
  - **Messages**: today's search.
  - **Added or removed** (`-S`): commits that change how many times the text appears.
  - **Changed lines** (`-G`): commits whose diff has a line matching.
  - With regex on, `-S` adds `--pickaxe-regex`. With match case off, `--regexp-ignore-case`, which git applies to `-S` and `-G` too (the tests prove it).
- **Core.** `LogFilter` gains `search: Message | Added | Changed` (missing reads as `Message`). The pickaxe goes into the second `git log --format=%H` pass that `graph/filter.rs` already uses for matching, so the graph keeps its shape and the matches show.
  - Pickaxe is slow on a long history. Timed read only on `ksu24.back` and django: `git log -S<word> --format=%H --all`.
  - It shows progress, can be cancelled by changing the search, and has `SLOW` as its timeout.
- **Tests.** A sandbox word added in one commit, moved within the file in a second (its count unchanged) and removed in a third:
  - `-S` finds the first and third; `-G` finds all three.
  - A regex and both cases.
- **Check.** `theta`: "letter" in each mode gives the commits the tests predict, with progress shown.
- **Done when** each mode filters the Log and an empty search returns to the full history.

### 27. Live worktrees (2.5–3.5 hours; done, see Progress)

- **What.** A worktree's row in the rail (and the main checkout's) offers "Changes". It opens a tab of its uncommitted changes against its HEAD, staged and unstaged together, plus untracked files, kept up to date while open. This is how an agent's work in progress is watched.
  - The header shows the branch, ahead and behind origin's trunk, and the time of the newest change.
  - Read only, like everything else here: no stage, no discard, no edit.
- **Core.** A new `DiffSpec::Worktree { path }`. The path must be one of the repo's worktrees (`git worktree list`).
  - Files: `git diff HEAD -M -z --name-status` in the worktree, plus `git ls-files --others --exclude-standard -z` as added files.
  - A tracked file: `git diff HEAD -- <path>` with the viewer's options. An untracked file is read from disk (up to 2 MB, binary when there is a NUL in the first 8,000 bytes, as git decides) and shown as all added.
  - Every command goes through `git.rs`, which sets `GIT_OPTIONAL_LOCKS=0`, so a `diff` or `status` never refreshes the index.
  - A fingerprint: `git status --porcelain=v2 -z --untracked-files=all`, plus the size and modified time of each file it lists. The UI asks for it every 2 seconds while the tab is visible (not when hidden or in the tray), and reloads the list and the open file only when it changes.
  - Blame: the left side at HEAD. The right side is the file on disk (`git blame --incremental -- <path>`, no revision), its new lines "Not committed yet".
  - Ahead and behind: `git rev-list --left-right --count <trunk>...HEAD`.
- **UI.** "Changes" in the worktree row's menu. The tab is named after the worktree's folder and branch. The orange dot's tooltip gives the number of changed files.
- **Tests.** A sandbox worktree with a staged change, an unstaged change, a rename, a deletion, an untracked file and an ignored one:
  - The listing has all but the ignored file.
  - Each diff, and the blame of a changed file.
  - Before and after listing, diffing and blaming: the index file's bytes and modified time are the same and no `index.lock` was left.
  - The fingerprint changes when a file is touched.
- **Check.** A sandbox worktree of `theta`, its tab open:
  - A file edited from the shell shows in the diff within 3 seconds; a new file appears as untracked.
  - The index file's hash is the same before and after.
  - The tab hidden, the polling stops (the Console shows no more status calls).
- **Done when** an edit shows up without a click and the index is provably untouched.

### 28. Viewed files (1.5–2 hours; done, see Progress)

- **What.** As on GitHub, each file in a diff tab's tree has a "Viewed" box.
  - A ticked file dims and its diff folds, and the tab says "4 of 9 viewed".
  - A ticked file unticks itself when its content changes: a new commit on the branch, then a reload.
- **Core.** The file list carries each file's blob id, using `--raw` where it now uses `--name-status`, keeping the same file order. An untracked or unstaged file of phase 27 uses its size and modified time instead.
- **Kept** in the webview's storage, keyed by repo, tab and path:
  - The tab is keyed by what it compares as named (branch names, not commit ids), so the ticks survive the branch moving and the blob id decides whether the file changed.
  - At most 5,000 entries, the oldest dropped first.
- **Tests.** Each listing's blob ids equal `git rev-parse <rev>:<path>`, for every kind of spec.
- **Check.** `theta`, `feature/retakes` against `main`:
  - Two files are ticked; a sandbox script commits a change to one of them on the branch.
  - After ⟳, that file is unticked and the other is still ticked.
- **Done when** the ticks survive a restart of the app and only changed files lose them.

### 29. Will it merge cleanly? (2 hours; done, see Progress)

- **What.** Whether a branch merges into origin's trunk without conflicts, and if not, which files conflict.
  - A column on the branch board in Stats: ✓, or "2 conflicts" with the files in its tooltip.
  - A fact in the rebase plan: "Merges cleanly with origin/dev", or "Conflicts with origin/dev in 2 files: a, b". A clean merge does not promise that each replayed commit applies, and the replay still stops on its own.
  - The same fact under Finalize's "behind" block, which already sends a behind branch to Rebase.
- **Core.** `merge_check(repo, trunk, branch)`: `git merge-tree --write-tree --name-only --no-messages -z <trunk> <branch>`. Exit 0 means clean; exit 1 means conflicts, with the files listed.
  - merge-tree writes the merged trees and blobs as objects. So it runs with `GIT_OBJECT_DIRECTORY` set to a new temp folder and `GIT_ALTERNATE_OBJECT_DIRECTORIES` set to the repo's object folder. The repo is only read, the new objects land in the temp folder, and the folder is deleted afterwards.
  - Kept in memory per (trunk tip, branch tip).
  - The board checks only the branches it shows, in the background after it is drawn, one local git slot each.
- **Tests.** On sandbox repos:
  - A clean branch, a conflicting one (its files listed) and one already merged.
  - `count-objects -v` and `for-each-ref` print the same before and after; the temp folder is gone.
- **Check.** A sandbox repo with one conflicting branch:
  - The board shows ✓ and "2 conflicts" with the right files.
  - The rebase plan states it.
- **Done when** every board branch has its answer and the repo's objects are unchanged.

### 30. The team's commit rules at Finalize (1 hour; done, see Progress)

- **What.** Finalize's plan warns when a commit it would bring onto the trunk breaks the team's style. Warnings only, never a block, each listing its commits: "2 of 5 commits do not start with type(scope):".
  - A subject that is not `type(scope): text`. The types are `feat`, `fix`, `docs`, `style`, `refactor`, `perf`, `test`, `build`, `ci`, `chore` and `revert`. The scope is optional, and `!` after it is allowed.
  - A missing `time:` footer, only in repos that use one: when at least 30% of the trunk's last 200 non-merge commits carry it (read with `stats::spent::values`).
- **Core.** In `plans::finalize`, over the non-merge commits from the trunk to the branch. The subject rule is a small hand parser; there is no regex crate.
- **Tests.**
  - A sandbox branch with good and bad subjects.
  - A repo whose trunk uses `time:` and one that does not: the footer warning appears only in the first.
- **Check.** A sandbox Finalize dialog shows both warnings and still runs.
- **Done when** a clean branch shows no new warning.

### 31. Cherry-pick onto a branch (2 hours; done, see Progress)

- **What.** "Cherry-pick onto…" in the row menu of one commit, or of a selection that is one first-parent run. It copies the commits, oldest first, onto a local branch without a checkout.
  - A selection with gaps is blocked: "pick one run at a time".
- **Core.** A new `Request::CherryPick { commits, onto, push }` and its plan:
  - The steps: `git replay --advance <onto> <oldest>^..<newest>` (with `--ref-action=print` where supported), piped into `update-ref --stdin`, as Rebase does. A conflict stops the replay before any ref moves.
  - Before that, the checks every write plan has: `onto` not checked out in any worktree (`NotCheckedOut`), and `onto` still at the commit the plan saw (`RefsAre`).
  - A preflight fact for one commit: `git merge-tree --write-tree --merge-base=<c>^ <onto> <c>` in the temp object folder of phase 29, giving "Applies cleanly" or the files that conflict.
  - Optional push: a plain `git push origin <onto>`, no force. Origin refuses it if it moved.
- **Blocked:**
  - a merge commit (git replay does not replay merges);
  - a target checked out anywhere (invariant 2: the Claude hand-off, as Rebase offers);
  - a trunk as the target.
- **Warned:** a commit already on the target, by patch id (`git cherry`).
- **Targets offered:** local branches other than the trunks, in the branch tree's order, with those checked out shown but disabled, saying where.
- **Tests.** On sandbox repos with a local bare origin:
  - One commit and a run of three onto a branch: new commits with the same patch ids, the branch moved, nothing else moved, the working tree and index untouched.
  - A conflict changes no ref.
  - A checked-out target is blocked.
  - A push lands on origin.
- **Check.** A sandbox repo: a fix on `main` picked onto a feature branch. The plan shows its exact commands, the run moves the branch, and the Log shows the copy.
- **Done when** the Console shows exactly the plan's commands and a refused case moves nothing.

### 32. Review comments in compare tabs (2–3 hours; done, see Progress)

- **What.** A compare tab of a branch with an open pull request shows its review threads at their lines.
  - A marker in the gutter with the count; a click opens the thread (author, time, text). The text is plain, never rendered as HTML.
  - Resolved threads are dimmed. Outdated ones, on lines changed since, are listed at the top of their file.
  - Read only: "Open on GitHub" for replying.
- **Core.** GraphQL, the pull request's `reviewThreads` (100, then pages): `path`, `line`, `originalLine`, `startLine`, `diffSide`, `isResolved`, `isOutdated`, and per thread `comments` (50) with `author.login`, `body`, `createdAt` and `url`.
  - Kept per pull request and head commit, read again with the pull request list.
  - The threads sit at their lines only when the tab's head is the pull request's head commit. Otherwise they are all listed at the top, marked "for 3f2a1b9c; the branch has moved since".
- **Tests.**
  - The parser on a fixture: a thread on each side, resolved, outdated, a range.
  - The fake GitHub server answers the query.
- **Check.** The fake server with a pull request on `theta`'s `feature/retakes` and four threads (resolved, outdated, on a removed line, on an added range): each where it belongs, in both viewers.
- **Done when** a thread's lines in refrail match its lines on GitHub's own diff (checked once, read only, on a pull request of a real repo).

### 33. CI logs (3–4 hours; done, see Progress)

- **What.** A failed or running check's log read in refrail. "Show log" in the CI popover (the log row's mark and the Finalize dialog) opens a log tab:
  - the failing step first;
  - plain text with ANSI codes removed and error lines marked;
  - its own find (Ctrl+F);
  - "Open in browser" kept.
- **GitHub Actions.**
  - The check run query gains `databaseId`.
  - The log comes from REST `GET /repos/{owner}/{name}/actions/jobs/{id}/logs`, with the token refrail already holds.
  - GitHub answers with a redirect to a storage host. It is followed by hand, without the `Authorization` header, so the token never leaves `api.github.com`.
  - `REFRAIL_GITHUB_REST` points the REST calls at the fake server, as `REFRAIL_GITHUB_API` does for GraphQL.
- **Woodpecker.** A commit status whose `targetUrl` is `https://<host>/repos/<id>/pipeline/<n>[/<step>]` is read through `GET /api/repos/<id>/pipelines/<n>` (its workflows and steps, with ids and states) and `GET /api/repos/<id>/logs/<n>/<step id>` (log lines).
  - **Before coding**, verify these paths and the token header against Woodpecker's API documentation, and against the version the team runs (its `/version`, read without a token).
- **Tokens.**
  - A Woodpecker token per host, entered by the author in a dialog like the GitHub one and kept in the OS keychain (`keyring`; one entry per host).
  - Sent only to its own host, over HTTPS (a localhost fake excepted).
  - No token: the popover offers to add one, and "Open in browser" still works.
- **Limits.** The last 5 MB of a log (50 MB since 2026-12-28, see CI logs). Logs of finished checks are kept in memory (10 at most); a running check's log is read again on ⟳.
- **Tests.** A fake server for each:
  - the GitHub redirect, proving the token is not sent to the redirect's host;
  - a Woodpecker pipeline and two steps' logs;
  - a token refused for a host it was not saved for;
  - `http://` refused for a real host.
- **Check.** The fake servers: a red CI mark, Show log, the failing step's log with its error marked; the Woodpecker token dialog stores and forgets.
- **Stop and ask:** the real Woodpecker token is entered by the author, and the check uses the fake server only.
- **Done when** both kinds of check show their logs and no token goes anywhere but its own host.

### 34. Go to anything (Ctrl+K) (1.5–2 hours; done, see Progress)

- **What.** Ctrl+K opens a box that finds as you type:
  - repos and projects (opens them);
  - branches and tags of the open repo (selects the tip in the Log);
  - a commit by its id's start (selects it in the Log);
  - files of the open repo's HEAD (opens the file's History, phase 24).
  - Arrow keys and Enter pick; recent picks come first.
  - Ctrl+P stays free for the Files tab's filter (phase 20).
- **Core.** `repo_files(repo)`: `git ls-tree -r -z --name-only HEAD`, kept per tree id. Commits use the existing `graph_find`.
- **Matching** in the UI: letters in order, scored higher for runs and word starts, the top 50 shown. A pure function checked from the console: `mar` finds `app/marks.py` before `README.md`, Cyrillic letters, an empty query.
- **Tests.** `repo_files` on a sandbox repo with a space and Cyrillic letters in paths, and a submodule entry.
- **Check.** The sandbox:
  - `mar` lists `marks.py` first and Enter opens its History.
  - A commit id's first four characters select it.
  - A repo's name switches to it.
  - Esc closes the box and gives focus back to where it was.
- **Done when** every kind of entry opens what it names and the box shows within one frame of the key.

## From the editors (2026-12-08)

The author asked for ideas from PyCharm's, VS Code's and Vim's feature lists that fit refrail, then for the chosen ones to be planned, built and released without further questions. The lists were read from the editors' own pages: JetBrains' Log tab, Differences viewer, Investigate changes, Bookmarks and Source code navigation; VS Code's Source Control, Editing evolved and User interface pages and GitLens's README; Vim's `motion.txt`.

What fits is what helps read history, diffs and code faster, keyboard first, with nothing written: invariant 1 and the author's "a file is never edited from refrail".

**Taken**, as phases 35 to 44, built in this order, each its own commit, by the routine of "How each phase is built and checked" above:

| # | Phase | From | Agent hours |
|---|---|---|---|
| 35 | Moving around the Log: parent and child, Back and Forward, Vim keys | JetBrains' Log arrows, Navigate Back/Forward, VS Code's Go Back, Vim's jump list and motions | 2–2.5 |
| 36 | Links in commit messages, co-authors, copy as patch | GitLens autolinks, JetBrains issue navigation, "Copy as Patch" | 1.5–2 |
| 37 | Find in diffs, and a stripe of changes and matches by the scrollbar | the diff viewers' Find in both editors, VS Code's overview ruler, JetBrains' error stripe | 2–2.5 |
| 38 | Syntax colors in the Files viewer and both diff viewers | both editors; planned after themes in phase 20's "Left for later" | 3–4 |
| 39 | Find in files at a revision (`git grep`) | Find in Files, Ctrl+Shift+F in both; Vim's `:vimgrep` | 2–2.5 |
| 40 | Commands and keys: a command palette, the shortcut sheet, zoom, tab keys, maximize | Find Action, the Command Palette and its `>`, the keyboard reference, Ctrl+= zoom, Ctrl+W and Ctrl+Tab, "Hide all tool windows" | 2–3 |
| 41 | Bookmarks on commits, with letters and digits | JetBrains' mnemonic bookmarks, Vim's marks | 1.5 |
| 42 | First parent only, no merges, merges dimmed | the JetBrains log's graph and highlight options | 1–1.5 |
| 43 | The Files tab: pictures, compare with a revision, previous and next revision; two revisions compared from a history | VS Code's image preview, "Compare with Branch/Revision", GitLens revision navigation, JetBrains' history compare | 2–2.5 |
| 44 | Show whitespace | VS Code's `renderWhitespace`, JetBrains' "Show whitespaces", Vim's `:set list` | 1 |

**Not taken:**
- Anything that edits, stages or opens a file elsewhere: the author ruled it out ("Jump to source", "Open in editor", "Reveal in Explorer", "Compare with Local" as an editable side). On 2026-12-09 the author let refrail help reach a file to edit it elsewhere: Open and Show in folder came in with phase 50 (see Files beyond text); editing and staging stay out.
- The window title naming the repo and branch: it needs a new Tauri permission, which only the author grants.
- Soft wraps: every viewer draws rows of one height, which is what lets a file of any length scroll the same.
- Sticky scroll, the outline and `@` symbols: they need each language's structure, beyond what the tokenizer of phase 38 knows.
- A minimap: the stripe of phase 37 gives its use, where the changes and matches are, for a few pixels.
- Markdown preview, inline blame at the cursor, CodeLens, "Not cherry-picked" highlighting, "Push all up to here", the working tree in the Files picker: each was weighed and left for use to ask for. The working tree is still in phase 20's "Left for later"; Markdown was asked for and is phase 47.

### 35. Moving around the Log (2–2.5 hours; done, see Progress)

- **Parent and child**, as the JetBrains log's ← and →: ← selects the selected commit's first parent, → its child (of several, the one laid out nearest, as JetBrains does). A parent or child the view leaves out (a filter, a collapsed run) is reached through the dotted edge's other end; none says so in the log's notice.
- **Back and Forward**, as PyCharm's Ctrl+Alt+← →, VS Code's Alt+← → and Vim's Ctrl+O and Ctrl+I, and the mouse's back and forward buttons:
  - A place is a tab and, in the Log, the selected commit. Opening a tab or selecting a commit by any means but stepping (↑ ↓, Page Up and Down, j and k, ← →) adds a place; stepping moves the current place, so Back goes to the place before it rather than back through each step, as Vim's Ctrl+O does.
  - At most 100 places; a place whose tab was closed is skipped. Opening another repo starts the list again.
  - Back to a commit the view leaves out says so, as Go to anything does.
- **Vim keys** in the log and in a history's list: j and k step, g g goes to the first row and G to the last, Ctrl+D and Ctrl+U half a page. `/` and Ctrl+L (JetBrains) put the cursor in the search box.
- **Check.** On the sandbox's `theta`: ← walks a branch down to the root and → back up; a merge's → picks its child; Back after Go to anything returns to the commit before; Back after a diff tab returns to the Log; j, k, G, g g, `/`.

### 36. Links in commit messages, co-authors, copy as patch (1.5–2 hours; done, see Progress)

- **In the details pane's messages:**
  - An address (`https://…`) opens in the browser.
  - `#123` in a repo on GitHub opens that issue or pull request (`https://github.com/{owner}/{name}/issues/123`, which GitHub sends on to a pull request).
  - A commit id of 7 to 40 hex digits that the repo has (one `git cat-file --batch-check` for the message's ids) selects the commit in the Log: "This reverts commit 1f3c…" and cherry-pick notes become links.
  - The parents of a merge, and the commit's own hash (copied on click), are links too.
  - Text is never read as HTML: links are elements made around the plain text.
- **Co-authors:** `Co-authored-by:` trailers are listed under the author ("with Claude Opus 5.5"), each with its email on hover. The message keeps them.
- **Copy as patch** (JetBrains' "Copy as Patch to Clipboard"), for handing a change to an agent or a person:
  - In the Log's row menu: the selected commits, oldest first, as `git format-patch --stdout` gives them (the message, author and date, and the diff). Merges are left out, as format-patch leaves them, and the menu says so.
  - In a diff tab's file header: "Copy diff", the file's diff as shown.
  - Cut at 5 MB, saying so.
- **Check.** A sandbox commit whose message has a URL, `#12`, the id of an earlier commit and a `Co-authored-by:` line: each link does its thing; the patch of two commits applies with `git am` in a throwaway clone.

### 37. Find in diffs, and the change stripe (2–2.5 hours; done, see Progress)

- **Find** (Ctrl+F) in both diff viewers, in History tabs too, as the Files viewer has it: every match marked, the count, Enter or F3 to the next and Shift+Enter or Shift+F3 to the previous, Esc closes. Match case and regex toggles. Side-by-side looks in both sides; unified in every line it holds. Folded unchanged lines are not searched, and the bar says the count is of the lines shown.
- **The stripe:** a narrow column beside the scrollbar of the side-by-side and unified viewers and of the Files viewer, as VS Code's overview ruler: each change in its color (added, removed, changed, moved), each find match in the accent, the view's place as a band. A click scrolls there.
- **Check.** A long sandbox file with changes far apart: the stripe shows them, a click reaches each; a word found on both sides, stepping through all matches in both viewers.

### 38. Syntax colors (3–4 hours; done, see Progress)

- **What.** Code is colored in the Files viewer and both diff viewers: keywords, strings, comments, numbers, functions, types, constants, attributes and decorators, tags and property names.
- **How.** A tokenizer written for refrail (`src/syntax/`), with no dependency: a small set of rules per language family, enough for the team's code and common files:
  - Python; TypeScript and JavaScript (with JSX); Rust; JSON; YAML and TOML; CSS and SCSS; HTML, XML, Vue and svg; SQL; shell; Markdown's headings, emphasis and code; INI and dotenv; Dockerfile.
  - The language comes from the file's name. Unknown files stay plain.
  - Block comments and multi-line strings carry a state from line to line: a file is tokenized once, top to bottom; a diff's sides are tokenized as the lines they hold, each hunk starting fresh.
  - Lines over 2,000 characters, and files over 2 MB, stay plain.
- **Colors.** Each preset's seven tones give the token colors through `palette.ts` rules, kept readable (4.5:1, 6:1 with Strong contrast) on the background and on the diff's added and removed backgrounds; the theme cases check them. Default Dark keeps close to the JetBrains look. A switch in Appearance turns syntax colors off.
- Word marks (changed words) and moved-line colors stay as they are: syntax colors the text, the marks color the background.
- **Check.** A sandbox file in each language family in the Files viewer, a Python and a TypeScript diff in both viewers, Default Dark and Default Light, Strong contrast; the theme cases pass.

### 39. Find in files at a revision (2–2.5 hours; done, see Progress)

- **What.** Ctrl+Shift+F in the Files tab (and from the palette) searches the files of the tab's revision, as Find in Files does: `git grep` at that commit, nothing read from disk.
  - Match case, whole word and regex toggles, and a path filter (a folder or a glob such as `*.py`).
  - Results by file, each line with its number and the match marked, the count of matches and files. At most 2,000 matches; past that it says more were found.
  - ↑ ↓ and Enter, or a click, open the file at that line in the viewer, its own find set to the text.
  - A selected word in the viewer is the starting text.
- **Core.** `git grep -n -z --column -I --no-color [-i] [-w] [-F|-E] -e <text> <commit> -- <paths>`, through `git.rs` with `SLOW` and cancelled by a new search. Binary files are left out (`-I`).
- **Check.** The sandbox: a word in three files at one revision and not at another; whole word and case; a regex; a path filter; Enter opens the line.

### 40. Commands and keys (2–3 hours; done, see Progress)

- **Command palette**: Ctrl+Shift+P, or `>` typed in Go to anything (VS Code's prefix), lists refrail's actions with their shortcuts, matched as Go to anything matches: the tabs, fetching and rescanning, the theme's mode and Appearance, zoom, the log's view options and filters of phase 42, the diff viewers' choices (viewer, blame, collapse unchanged, whitespace), the Files tab's find, the bookmarks, maximize, the shortcut sheet.
- **Shortcut sheet**: F1, or `?` outside a text box, lists every key by place: anywhere, the Log, diffs, the Files tab, histories.
- **Zoom**: Ctrl+= and Ctrl+− change the interface size of phase 18 a pixel at a time (12 to 16), Ctrl+0 goes back to 13.
- **Tabs**: Ctrl+W closes the open diff, history or log tab; Ctrl+Tab and Ctrl+Shift+Tab go to the next and previous tab; a middle click closes a tab; a tab's right-click menu has Close, Close others and Close all.
- **Maximize**: Ctrl+Shift+F12 (JetBrains' "Hide all tool windows") or a double-click on a tab hides the rail, the branch strip and the details, and again shows them.
- **Check.** Each command from the palette does what it names; the sheet lists the keys that exist; zoom; tab keys and menu; maximize and back.

### 41. Bookmarks (1.5 hours; done, see Progress)

- **What.** A commit can be bookmarked, as in JetBrains' Bookmarks and Vim's marks:
  - F11 toggles a bookmark on the selected commit; Ctrl+F11, or `m` then a letter or digit, gives it that mnemonic.
  - Ctrl+digit, or `'` then the letter, selects the commit with that mnemonic; Shift+F11 lists the repo's bookmarks with their subjects.
  - A bookmarked row shows its mark before the subject. Bookmarks are found in Go to anything and the palette.
  - Kept per repo by commit id in the webview's storage. A bookmark whose commit is gone (a branch rewritten) is listed as such and can be removed.
- **Check.** Mark two commits, jump between them by key, list them, restart and find them kept.

### 42. First parent only, no merges, merges dimmed (1–1.5 hours; done, see Progress)

- **What.** The log's view menu gains the JetBrains graph options:
  - "Show first parent only" (`--first-parent`): a merge's other parents leave the log.
  - "No merges": merge commits leave the view and their neighbors join by dotted edges, as the other matching filters do.
  - Highlight "Merge commits": their rows in the muted color.
  - Both filters are part of the view's key, kept with the sort, and say so in the toolbar.
- **Check.** `theta` with a merged branch: first parent shows the trunk alone; no merges drops the merge; dimmed merges.

### 43. The Files tab: pictures, compare, revisions; two revisions from a history (2–2.5 hours; done, see Progress)

- **Pictures** in place of "Binary file": a png, jpg, gif, webp, bmp, ico or svg is shown as phase 23 shows one side, on a checkerboard with its dimensions and size, through `<img>` from a blob URL.
- **Compare with…** in the Files viewer: the picker of phase 21 chooses a branch, tag or commit; the tab compares the file at that revision with the file at the tab's revision ("All differences"), opened at the file.
- **Previous and next revision** (GitLens' revision navigation; Alt+, and Alt+.): the Files viewer moves its revision to the previous or next commit that changed the file, following renames, keeping the line. The picker shows that commit.
- **A history's two revisions:** Ctrl+click a second row in a History tab and "Compare these two" opens the file's diff between them, older on the left.
- **Check.** A sandbox png and svg; the file compared with `main`; stepping back and forward through `marks.py`'s revisions under both names; two rows of its history compared.

### 44. Show whitespace (1 hour; done, see Progress)

- **What.** A "Show whitespace" toggle in the diff toolbar and the Files viewer, remembered: spaces as faint dots and tabs as faint arrows, at their own width, so a whitespace-only change can be seen.
- **Check.** A sandbox change of indentation from tabs to spaces: both viewers show it.

## From use after 0.1.5 (2026-12-08)

The author asked for the files git ignores in the Files tab, highlighted, as PyCharm's Project view shows them.

### 45. Ignored files in the Files tab (1.5–2 hours; done, see Progress)

- **What.** Beside the checked-out revision, the tree also shows what git ignores in that checkout (`.env`, logs, build output, `node_modules`) in the JetBrains olive. They live in the working tree only, so any other revision shows none.
- **Listed by git**: `git ls-files --others --ignored --exclude-standard --directory`, a folder ignored whole coming as one entry that is read from disk when it is opened; read again when the tab shows again or the refs move.
- **Read from disk, read only**: an ignored file opens once `git check-ignore` says git ignores it (a tracked file never is, whatever the patterns say), and nothing outside the checkout or inside `.git` is read. It has no history, so the viewer leaves out Blame, History, Show in Log, Compare with, the previous and next revision and the GitHub link.
- **Counts** stay the revision's ("19 files at main"). A checkbox beside them hides the ignored files, remembered, and the palette has the same.
- **Check.** `sigma` with ignore patterns in `.git/info/exclude`: the tree marks the ignored files and folders, an ignored folder opens, an ignored text file and picture open without the history buttons, the checkbox hides and shows them, a tag shows none, and the path filter finds them.

## Files beyond text (2026-12-09)

The author asked what it would take to show a CSV as a table, PDFs and the other files found in repos, a SQLite database, and to hand a file to its own app; then agreed to the proposal below with three changes:

- **Encodings** are guessed as well as the separator: CSV exports from EDBO come in UTF-8 or Windows-1251, with commas, semicolons or `|`.
- **Handing a file to its app** is taken, and the rule behind phase 40's "Not taken" changes: refrail still never edits a file, but it may help reach one, "not figuring out where it is in the filesystem to find and double-click". So **Open** and **Show in folder** come in; editing, staging and an editable "Compare with Local" stay out.
- **HTML pages, zip listings and fonts** go to the backlog below rather than being dropped.

A 15-minute check settled the PDF question before planning: WebView2's own PDF viewer draws a PDF given to an `<iframe>` as a blob URL inside refrail's window (the check build, a one-page PDF made in the page), so PDFs need no library. pdf.js (about 1.4 MB) stays the fallback should a WebView2 release drop that.

Built in this order, each its own commit, by the routine of "How each phase is built and checked":

| # | Phase | Agent hours | Size |
|---|---|---|---|
| 46 | Encodings, and CSV as a table | 2.5–3 | about 10 KB |
| 47 | Markdown rendered | 3–4 | about 15 KB |
| 48 | Jupyter notebooks | 1.5–2 | about 5 KB |
| 49 | PDF | 1 | none |
| 50 | Open in its app, Show in folder | 1.5 | none (the opener plugin is already in) |
| 51 | SQLite databases | 4–5 | about 0.1 MB (SQLite is already in for refrail's own store) |

### 46. Encodings, and CSV as a table (2.5–3 hours; done, see Progress)

- **Encodings**, for every text file, in the core's `text_of`: a UTF-8 or UTF-16 byte-order mark says so (UTF-16 has NULs, so it is read before git's binary test); otherwise valid UTF-8 is UTF-8, and anything else is read as Windows-1251. The viewer's facts name an encoding other than plain UTF-8 ("windows-1251", "UTF-8 BOM"), and a small menu reads the file again as UTF-8, Windows-1251, Windows-1252 or UTF-16 when the guess is wrong. Diffs and blame still read UTF-8 (backlog).
- **CSV and TSV** (`.csv`, `.tsv`, `.psv`) open as a table, with Table and Text in the bar, remembered. The separator is guessed from the first records, quotes respected: comma, semicolon, tab or `|`, whichever splits them most evenly (tab first for `.tsv`, `|` for `.psv`). Quoted fields may hold separators, doubled quotes and line breaks (RFC 4180).
- **The table**: a header row that stays in place, record numbers, columns as wide as their content up to a limit (the full text in a tooltip), numbers right-aligned (a column whose cells are mostly numbers, `1 234,56` too), rows drawn only in view so a file of any length scrolls the same. A record with more or fewer fields than the header is marked. A click picks a cell; Ctrl+C copies it. Find (Ctrl+F) marks the matching cells and steps through them. The facts say "N rows · M columns · `;`". Blame switches to Text.
- **The size limit** is the text view's: the first 2 MB, and "Show all".
- **Check.** Sandbox CSVs in UTF-8, UTF-8 with BOM and Windows-1251, with commas, semicolons and `|`, a quoted field with a line break, a short row; a TSV; the encoding menu; find in the table; the table component's cases from the console.

### 47. Markdown rendered (3–4 hours; done, see Progress)

- **What.** `.md`, `.markdown` and `.mdx` open rendered, with Rendered and Text in the bar, remembered. A renderer of refrail's own, about 600 lines, that builds React elements and never HTML strings, so nothing in a file can run script in refrail's window (which can push and delete branches). No library.
- **What it renders**: headings with anchors, paragraphs, emphasis, strikethrough, inline code, links and autolinks, images, block quotes, ordered, unordered and task lists, fenced code with phase 38's colors, indented code, rules, GitHub tables with alignment, hard breaks, front matter as a small table, reference links. Raw HTML is shown as text, except `<br>`, `<kbd>`, `<sub>`, `<sup>`, `<details>` and `<summary>`, which are drawn as elements of their own; comments are hidden. A Mermaid block is shown as code, said to be a diagram.
- **Links**: `#anchor` scrolls; a path into the repo opens that file at the same revision in the Files tab (with `#L12` at its line); `http(s)` and `mailto` open in the browser through the opener plugin's default permission. **Images** from the repo are read at the same revision as pictures are; remote images are not loaded (a link is drawn in their place), so opening a README fetches nothing.
- **Find** (Ctrl+F) works in the Text view; in Rendered it switches to Text, as Blame does.
- **Check.** A sandbox README with each construct, a relative link and image, a remote image, raw HTML with a `<script>`; the renderer's cases from the console.

### 48. Jupyter notebooks (1.5–2 hours; done, see Progress)

- **What.** `.ipynb` opens rendered, with Rendered and Text in the bar, remembered: Markdown cells through phase 47 (their attachments too), code cells with their `In [n]` and colors from the kernel's language, and the outputs: streams, `text/plain`, `text/markdown`, pictures (`image/png`, `image/jpeg`, `image/svg+xml` through `<img>`), errors with their traceback, terminal colors stripped. `text/html` output is not drawn (it would be script in refrail's window); its `text/plain` stands in, or a note.
- **Size**: a notebook is read whole (up to 64 MB) as its pictures are inside it.
- **Check.** A sandbox notebook with each kind of cell and output, a broken one shown as Text with the parse error.

### 49. PDF (1 hour; done, see Progress)

- **What.** A `.pdf` (up to 64 MB) is read as pictures are (the blob at the revision, or from disk when ignored) and given to WebView2's own viewer in a frame, as a blob URL: pages, zoom, find, print, its own toolbar and colors.
- **Check.** A sandbox PDF at a revision and an ignored one; a 70 MB file says it is too big.

### 50. Open in its app, Show in folder (1.5 hours; done, see Progress)

- **Open**, in the viewer's bar, does what a double-click in Explorer would, for documents only: PDF, Word, Excel, PowerPoint and OpenDocument files without macros, RTF, plain text and data (`.txt`, `.md`, `.csv`, `.tsv`, `.json`, `.yaml`, `.xml`, `.log`), pictures, audio, video, notebooks and SQLite files. Code and scripts are left to Show in folder, since a double-click on `.py`, `.js`, `.sh`, `.bat` or `.ps1` may run it, and a fetched branch is an agent's work. The list is kept in the core, which refuses anything else.
  - At the checked-out revision, and for an ignored file, Open opens the file in the checkout: that is the one to edit.
  - At any other revision it opens a read-only copy, written to refrail's temp folder as `<name>` under a folder named by the commit, so the app shows the file's own name and nothing reaches the checkout (invariant 1).
- **Show in folder** opens Explorer with the file selected, for any file the checkout has on disk.
- Both run through the opener plugin's Rust functions from refrail's own commands, so no new Tauri permission is needed, and both are logged to the Console.
- **Check.** In the sandbox, Open on a `.txt` and a `.docx` at a tag (the copy read-only, the checkout unchanged) and at the checked-out revision; Open refused for a `.py`; Show in folder. The Open check itself starts the user's default apps, so it is checked by what the core is asked, not by watching Word.

### 51. SQLite databases (4–5 hours; done, see Progress)

- **What.** A SQLite file (`.sqlite`, `.sqlite3`, `.db`, `.db3`, and any file starting with SQLite's header) opens as a database: its tables and views with their row counts on the left; on the right a table's rows in phase 46's table, read a page at a time as it scrolls, and its `CREATE` statement; and a query box for a `SELECT` of one's own (Ctrl+Enter, at most 10,000 rows).
- **A copy, never the file.** The bytes (the blob at the revision, or from disk for a file in the checkout) are read into memory and opened there (`sqlite3_deserialize`, read only), so a running app's live database is never opened, locked or written. A database of up to 256 MB is read without asking: that is under a second from disk. Over 256 MB the viewer asks first, with its size and the time it may take, and for a file on disk also offers to open the file itself read only instead (no copy, instant, but a long count may briefly hold a writer), the choice the author suggested.
- **Locked down.** The connection takes `query_only`, defensive mode and no trusted schema, allows no attached databases and no extensions, and the query box runs only a single statement SQLite itself calls read-only. Counting a big table runs apart and can be waited out; a value is shown by type (NULL apart, a long text cut, a blob as its size and first bytes).
- **What it misses**: writes still in a `-wal` file beside a database on disk are not in the copy; the viewer says so when that file is there.
- **Check.** A sandbox database built in the test (tables, a view, NULLs, a blob, 100,000 rows); at a revision and ignored; paging, a query, a write refused, `ATTACH` refused; a 300 MB file asks first. Core tests on throwaway databases.

### Backlog

Weighed and left for use to ask for:

- **HTML pages** drawn in a sandboxed frame with scripts off: useful for generated reports (`htmlcov`, now visible as ignored files), but their stylesheets and pictures sit beside them as relative files a blob URL cannot reach, so they would look broken without a small local file server.
- **Zip, jar and wheel listings**: the entries with sizes and dates (the `zip` crate, about 0.2 MB), an entry opened as text.
- **Fonts**: a `.ttf`, `.otf` or `.woff2` drawn with sample text, Cyrillic included, through the browser's `FontFace` from the bytes.
- **Excel as a table**: `.xlsx` through phase 46's table (the `calamine` crate, about 1 MB); Open covers most of it.
- **Table diffs**: two revisions of a CSV compared cell by cell, and of a SQLite database by tables, columns and row counts.
- **Encodings in diffs and blame**, which still read UTF-8.

## Stale branches their authors cannot finish (2026-12-10)

The author asked for two buttons where Finalize stops at "Behind dev by N" (built as proposed below, which the author agreed to with "Yes, build it"):

1. A branch whose commits are all the user's own: one button rebases it onto the trunk and force-pushes it.
2. A branch with anyone else's commits: that button disabled, and a second one in a GitHub-style danger zone that rebases the branch as its authors. A maintainer can then land a stale branch, with its authors' agreement, without waiting for them to reach their machines, and without breaking the trunk's rules: fast-forward only, and no commit whose committer differs from its author (JetBrains marks one with `*`, GitHub says "authored by … committed by …").

The author's strategy: commit by commit, set the local git config to the commit's author before writing it, remember the config before and restore it after, have the confirmation typed letter by letter, push a backup `<branch>_backup_<ISO datetime>` first, and force-push at the end. Proposed changes, each for a reason:

- **No config is changed.** git takes the committer from `GIT_COMMITTER_NAME` and `GIT_COMMITTER_EMAIL` before the config, per process, so each commit is written by a git run that has its author in those two variables (checked on git 2.56 in a throwaway repo: the copies had committer = author, and `user.name` was untouched). A changed config would be seen by every worktree of the repo, so an agent committing in one during the run would commit as someone else, and a crash or a kill midway would leave it changed. Remembering and restoring become unnecessary.
- **The backup's name** uses ISO 8601's basic form in UTC, `adm3_backup_20261210T143000Z`: git refuses `:` in a branch name, so the extended form `2026-12-10T14:30:00` cannot be one.
- **One atomic push** creates the backup and moves the branch: `git push --atomic --force-with-lease=refs/heads/adm3:<old tip> origin <old tip>:refs/heads/adm3_backup_… <new tip>:refs/heads/adm3`. Both land or neither does, so the branch never moves without its backup, and a refused lease (someone pushed in between) leaves no stray backup.
- **Nothing is typed for a rewrite that would fail.** The plan does the whole rewrite first in a throwaway object folder, as phase 29's merge check does, so the dialog knows before the confirmation that it replays cleanly, or which commit conflicts in which files.

### 52. Rebase a stale branch, as its authors when they are not you (4–5 hours; done, see Progress)

- **Where.** The Finalize dialog when it is blocked by "Behind dev by N"; the board's "Behind N" opens the same dialog.
- **The engine**, for both buttons. The branch's commits since it left the trunk are copied oldest first, each onto the previous copy:
  - `git merge-tree --write-tree --merge-base=<its parent> <new parent> <commit>` gives its tree, or its conflicts.
  - `git commit-tree <tree> -p <new parent>` writes the copy. Its message, author and author date are unchanged. `GIT_COMMITTER_NAME` and `GIT_COMMITTER_EMAIL` are set to its author, so the committer equals the author. The committer date is the plan's time, as if the author had rebased then.
  - A commit already on the trunk with the same change (by patch id) is left out, as `git rebase` does, and named. A branch with merge commits is blocked, as today's rebase is.
  - The plan runs this in a throwaway object folder with that fixed committer date. It therefore lists every exact command and the new tip's id (invariant 4). The run repeats them in the repo and checks that it gets the same tip. No working tree or index is touched (invariant 1).
- **Mine only.** Every commit's author is the user: that repo's `user.name` and `user.email`, plus what `.mailmap` maps them to (the same "me" the notifications use).
  - The button is "Rebase onto dev and push", with no phrase and no backup: `git push --force-with-lease=refs/heads/<b>:<old tip> origin <new tip>:refs/heads/<b>`.
  - A local branch of that name moves too, when it is at the old tip and not checked out.
  - When the branch is checked out in a worktree, the button gives today's Claude hand-off instead (invariant 2). Rewriting origin under that checkout would leave it diverged.
- **Not only mine.** That button is disabled and says whose commits are on the branch ("3 commits by Volodimir Kutishchev").
  - Below it is a danger zone drawn as GitHub's: a red-bordered box with "Rebase as its authors", one line on what it does, and a red button.
  - The button opens a confirmation listing each author with their commits and the backup's name.
  - It has a box where `rebase adm3 as its authors` must be typed. Paste and drop are refused, and the button stays disabled until the text matches exactly.
- **Afterwards.**
  - The Console has every command.
  - The dialog offers "Copy the note for the authors". The note says the branch was rebased onto dev as them and their old tip is on `adm3_backup_…`. It tells them what to run on their machine if they have nothing new there: `git fetch origin && git switch adm3 && git reset --hard origin/adm3`.
  - Finalize then waits for CI on the new tip, as usual.
- **Warned:** a signed commit's copy is unsigned.
- **Finalize's rules** gain one warning, "2 of 5 commits have a committer other than their author", so a starred commit is seen before it lands.
- **The board** leaves out branches named `*_backup_*`. Branch cleanup removes them later.
- **Tests**, on throwaway repos with a bare origin and commits by two authors and the user:
  - Each copy's committer equals its author, and author dates and messages match byte for byte.
  - `user.name` and `user.email` are unchanged after the run.
  - The backup is on origin at the old tip.
  - A lease refused by a push in between leaves origin unchanged, with no backup.
  - A conflict at commit 3 of 5 blocks, names its files and writes nothing.
  - A merge commit blocks.
  - A commit already on dev is left out.
  - Mine only needs no phrase.
  - A checked-out local branch gives the hand-off.
- **Check.** In the sandbox with the fake GitHub:
  - a stale branch by two other authors, and its danger zone;
  - a pasted phrase refused, a typed one accepted;
  - the run;
  - the Log showing the copies with committer = author in the details;
  - the backup branch on origin, and the note copied.

## Claude summaries kept, and of any commits picked (2026-12-10)

The author asked what it would take to (proposed below, and agreed as proposed the same day):

1. Keep every "Summarize with Claude" result, bound to the commits it covered and marked on the Log, so it can be read again later and after moving between repos.
2. Summarize any commits picked in the Log, not necessarily one run, anywhere in the graph. They expect to use this more often than the catch-up.

Before this phase a digest was saved already (`claude_answer`, keyed by a hash of the set of new commits), but nothing led back to it: the next open made another set new, and the old set's key was never asked for again.

### 53. Claude summaries kept on their commits, and of any commits picked (4–5 hours; done, see Progress)

- **What.** Every summary, of the new commits or of commits picked in the Log, is kept in the store with the commits it covered, and shown as a small **AI** mark on the newest of them. Hovering the mark highlights its commits; a click opens it in a popup. It is there after a restart, after switching repos, and in a linked worktree (the store keys repos by their shared git folder).
- **Kept.** A new table, store schema 9: `claude_summary (repo, key, anchor, kind, oids, answer, at)`, unique on (repo, key).
  - `key` is today's hash of the set's sorted ids, so a set is asked of Claude once: picking the same commits again opens their summary at once, and "Summarize again" replaces it.
  - `anchor` is the commit the mark goes on; `kind` is `new` (the catch-up) or `picked`; `oids` lists every commit covered (300 are 12 KB); `answer` is today's `Answered` JSON.
  - Kept until deleted from the popup. A summary is 2–5 KB, so a thousand are a few MB.
  - The current new commits' digest, if `claude_answer` has it, moves to the new table the first time the bar reads it, while its set is still known. Older digests cannot be bound to commits and stay unread.
- **Where the mark goes.**
  - A pick: the topmost picked row in the Log at the click. The catch-up: the newest new commit (the first one `git log` walks from origin's tips), even when the new commits came in on several branches. One mark per summary; hovering finds the rest wherever they are.
  - A view that does not show the anchor (a filter, a collapsed run, a branch since deleted or rebased) puts the mark on the topmost covered commit it does show. A view that shows none of them has no mark for it.
  - Two summaries anchored on one row: one mark, "AI 2", whose popup steps between them, newest first.
- **What Claude gets for a pick.** The catch-up keeps today's prompt.
  - The picked commits, newest first (`git log --no-walk=sorted --stdin`), each with its short hash, date, author, refs and subject.
  - Then, newest first while the prompt stays under 200,000 characters: up to six body lines (trailers dropped, as the digest does), and the files changed with their added and removed lines (up to 10 per commit, `--numstat`). The prompt says how many commits were cut.
  - Measured on ksu24.fabs_v2's newest 300 commits: subject lines 31 KB, six body lines 83 KB, every file changed 125 KB. So a pick of 300 sends every message and the newest 200 or so file lists, about 60–80 thousand tokens.
  - No diffs.
  - At most 1,000 commits; beyond, the menu item is disabled and says so.
  - Sonnet, as the digest. A cost cap of $1.50 up to 150 commits and $3 beyond, and a 5-minute timeout.
  - The same schema as the digest (headline, sections citing commits, attention), so one component shows both.
  - The selection goes to the core as rows of the loaded view and is resolved there, so a Shift-click over rows not loaded yet works. Cherry-pick still needs them loaded.
- **Core.**
  - `claude::summary`: the table's reads and writes, the pick's collect and prompt, and the marks of a view.
  - Commands:
    - `claude_summarize` (view key, rows, again);
    - `claude_summaries` (a view key gives each mark's row, the rows of its commits in the view, its count, headline and date);
    - `claude_summary_delete`.
  - The catch-up's `claude_digest` saves into the table as well.
  - Runs are logged in the Console as today ("summary of 12 picked commits").
- **UI.**
  - **The row menu** gets "Summarize with Claude", or "Summarize these 12 with Claude". It is hidden when Claude Code is not installed, and disabled with the sign-in hint when it is not signed in.
  - **While it runs** (half a minute to two), the anchor row shows "AI …" and a notice says "Claude is reading 12 commits…". When done, the popup opens if the Log still shows that repo. A run outlives a repo switch, and its mark is there on return.
  - **The mark** is a small "AI" pill after the "new" tag and the bookmark, in a color of its own in both themes. On hover, its commits' rows are tinted, and ticks beside the scrollbar show where those out of view are.
  - **The popup** opens beside the mark and closes on Esc or a click outside; while it is open, its commits stay tinted.
    - It has the headline, sections whose cited hashes jump to their commit (as today), and what needs attention.
    - A line says "12 picked commits · sonnet · 34 s · $0.04 · 2026-12-10 10:48", and "3 not in this view" when a filter hides some.
    - Buttons: Select its commits, Copy as Markdown, Summarize again, Delete.
  - **The catch-up bar** is unchanged, and its digest still unfolds under it. Once summarized, its mark is on the Log too, and stays after the commits stop being new.
  - **Without Claude Code**, marks and popups still show: reading a kept summary needs nothing from it.
- **Tests.**
  - The store keeps, lists and deletes summaries. An upgrade from schema 8 keeps the reviews in `claude_answer`.
  - On sandbox repos:
    - a pick's prompt lists every commit, fills bodies and files newest first, says what it cut, and leaves trailers out;
    - rows resolve to commits, and the anchor is the top row;
    - a filter hiding the anchor moves the mark to the next commit shown, and a view showing none has no mark;
    - the same set answers from the store without running Claude;
    - the catch-up saves its summary with the newest new commit as its anchor.
- **Check.** In the sandbox with the fake Claude, which answers a pick as it answers a digest:
  - three commits picked with Ctrl on two branches: the mark on the top one, hover tints all three, and the popup;
  - the check build quit and started again, and another repo opened and this one again: the mark is still there;
  - new commits from origin: the bar, Summarize, and its mark on the newest; the repo opened again: the bar gone, the mark kept;
  - a Shift-pick of 300 from a 400-commit sandbox repo: the prompt the fake Claude logged lists all 300 and is under 200,000 characters;
  - an author filter hiding the anchor moves the mark; Delete removes it.

## CI and deploys from refrail (2026-12-15)

The author asked for CI as a first-class part of the UI, as the TeamCity plugin for PyCharm had it on an earlier project: tabs of builds, the runnable pieces of each, and actions on them. Today refrail shows a commit's checks and their logs (phases 7 and 33) and sends everything else to the browser. The aim is to trigger builds and deploys from refrail.
- **Woodpecker first**, as the team's CI.
- **Azure DevOps is kept in mind**: the author's other job keeps its code in Azure Repos with Azure Pipelines, used there mostly to look at commits. So the provider is a setting per repo, not a constant.
- **The deploy dialog.** The author sent Woodpecker's own: "Trigger a deployment for current pipeline #113", with a target environment, a deployment task and additional pipeline variables. Of the target they said: "I do only prod, but we have like a dozen other tenants".

Proposed below, and agreed as proposed with "Yes, write it up".

**What the repos do** (read from `origin/dev` on 2026-12-15):
- **Build and deploy are separate pipelines** in `woodpecker/`. `build.yml` runs on `push` and `manual`; `deploy.yml` runs on `deployment`. ksu24.back, fabs_v2, front-new and reports have one pair each. front-angular has a pair per site (staff, student, chat, census), plus `deploy-which-site.yml`.
- **The deploy target is the tenant.** It picks the build machine (`labels: instance: ${CI_PIPELINE_DEPLOY_TARGET}`) and the Vault path, which `deploy.yml` maps in a `case`:
  - back and front-new know 8 targets: prod, staging, dev, demo, ifnmu, unu, bober, tdmu;
  - fabs_v2 knows 3: prod, staging, dev;
  - reports has no list.
- **A mistyped target deploys nowhere.** Its workflow waits in the queue as pending, as back's `deploy.yml` notes.
- **front-angular picks its site with a pipeline variable**, `SITE`, matched by `evaluate: 'SITE in ["staff", "all"]'`. Census deploys only to prod, staging and dev; chat only to prod.
- **Nothing reads `CI_PIPELINE_DEPLOY_TASK`.**
- **A deploy needs a passed build.** It pulls the signed image that the commit's build pushed, by digest (back's `deploy.yml`), so a commit with no passed build cannot be deployed.
- **A rollback is a deploy of an older commit**, as the notices of fabs_v2 and reports say.
- **The server** is `ci.ksu.ks.ua`, running Woodpecker 3.18.1. The author's token has been in the keychain since phase 33.

**The API**, checked in the source of v3.18.1 (`server/router/api.go`, `server/api/pipeline.go`, `server/model`):

| Action | Request |
|---|---|
| Repo id from its name | `GET /api/repos/lookup/<owner>/<name>`; the repo has `allow_deploy` and `config_file` |
| List pipelines | `GET /api/repos/<id>/pipelines?branch=&event=&status=&page=&perPage=` (events comma-separated) |
| Where each target is | The same, with `event=deployment&status=success`; each pipeline has `deploy_to`, `deploy_task`, `commit` and `branch` |
| A pipeline, a step's log | As phase 33 |
| Run a build on a branch | `POST /api/repos/<id>/pipelines` with `{"branch", "variables"}`: a `manual` pipeline at the branch's head |
| Restart | `POST /api/repos/<id>/pipelines/<n>` |
| Deploy | `POST /api/repos/<id>/pipelines/<n>?event=deployment&deploy_to=<target>&<NAME>=<value>`: pipeline n runs again as a deployment. Every other query parameter becomes a pipeline variable (`deploy_task` too, a quirk of 3.18.1). The answer is 403 when the repo does not allow deployments |
| Cancel, approve, decline | `POST /api/repos/<id>/pipelines/<n>/cancel`, `/approve`, `/decline` |
| Cron jobs | `GET /api/repos/<id>/cron` lists them; `POST /api/repos/<id>/cron/<cron id>` runs one now |

Every write needs push rights on the repo (`MustPush`). A token carries its owner's rights.

**A new invariant**, written into Invariants and `CLAUDE.md` when phase 55 lands. These are refrail's first writes outside git, and a deploy to prod is the most consequential click in the app:

5. **Every CI action is the author's click, confirmed.**
   - A run, restart, cancel, approval, decline or deploy happens only from a click and a confirmation. The confirmation names the repo, the commit and, for a deploy, the target.
   - Nothing runs on its own, on a schedule or in the background.
   - The confirmation shows the exact request, and the Console logs it with the server's answer, as invariant 4 does for git.
   - The token goes only to its own host, over HTTPS, and never follows a redirect (as in phase 33).

Built in this order, each its own commit, by the routine of "How each phase is built and checked":

| # | Phase | Agent hours | Size |
|---|---|---|---|
| 55 | The CI tab: pipelines, their parts, and actions | 5–6 | none |
| 56 | Deploys and environments | 6–8 | none |

Phase 54 is held for ranked Find in files, which is not decided yet.

### 55. The CI tab: pipelines, their parts, and actions (5–6 hours; done, see Progress)

- **Providers.** A core module `ci` with a `Provider` trait, built over today's `woodpecker.rs`. It can list pipelines, read one, read a step's log, run on a branch, restart, cancel, approve, decline and deploy.
  - Its words are refrail's, and map onto each CI:

    | refrail | Woodpecker | GitHub Actions | Azure Pipelines |
    |---|---|---|---|
    | A run | pipeline | workflow run | run |
    | Its parts | workflows → steps | jobs → steps | stages → jobs → steps |
    | Run on a branch, with variables | `manual` event | `workflow_dispatch` inputs | queue-time parameters |
    | Deploy to a target | `deploy_to` | environment | environment |
    | Wait for approval | approve, decline | environment reviewers | approvals and checks |

  - Only Woodpecker in this phase; the others come when they are needed.
- **The repo's provider** is detected, then kept per repo:
  - **Woodpecker** when the commit statuses of recent commits point at a Woodpecker pipeline (phase 7 reads them). The host is the token's key. The repo id comes from the status link, or from `lookup` by the repo's GitHub name.
  - **A setting per repo** in its menu on the rail ("CI: Woodpecker at ci.ksu.ks.ua · repo 7", or None), for a repo whose detection is wrong.
  - **Stored** in schema 10 of the store: `ci_repo (repo, provider, host, remote_id, settings)`, with `settings` as JSON. Phase 56 adds its fields.
- **The CI tab**, beside Log and Files, for a repo that has a provider:
  - **The pipeline list:**
    - columns: number, event (push, manual, deployment, cron, pull request, tag), branch or target, short commit and subject, author, state, start and duration;
    - a click on the commit selects it in the Log;
    - filters by branch, event and state;
    - pages of 50, as the server gives them.
  - **A pipeline** opens on the right as a tree of workflows and steps, with their states and durations. A step opens its log in phase 33's log view. A held pipeline says "Waiting for approval".
  - **Kept fresh:**
    - read when the tab opens and on ⟳;
    - while a pipeline in the list runs or waits, read again every 5 s, but only while the tab is shown;
    - never polled from the tray or with the window closed.
- **Actions.** Each is a button with invariant 5's confirmation:
  - **Run build…** asks for a branch and variables:
    - the branch list is the repo's branches on origin, the selected one first;
    - variables are name and value rows, as in Woodpecker's dialog;
    - "Run" posts a manual pipeline at origin's head of that branch, and the confirmation names that commit.
  - **Restart**, **Cancel** (for a running or pending pipeline), **Approve** and **Decline** (for a held one), in the pipeline view and in its row menu.
  - **Cron jobs** in a small list under the filters, each with "Run now".
  - **The Log's CI popover** (phases 7 and 33) gains "Open in CI tab", and Approve for a held pipeline.
- **Errors in words:**
  - 401: "The token for ci.ksu.ks.ua was refused: renew it".
  - 403: "This token has no push rights on ksu24.back".
  - A 404 or a timeout is reported the same way.
  - Nothing is retried by itself.
- **Tests**, against a fake Woodpecker server:
  - lookup, the pipeline list with filters and pages, and the tree;
  - each action sends its exact request with the token, and only to its own host;
  - a 401 and a 403 come out as their messages;
  - polling stops when nothing runs.
- **Check.** In the sandbox with the fake Woodpecker:
  - the tab on `theta`, with a running, a failed, a held and a passed pipeline;
  - Run build on a branch with a variable (the fake server's log shows the request body);
  - Restart, Cancel, Approve and Decline;
  - the Console's entries.
- **Stop and ask:** nothing is sent to the real server while building. The first real use of each action is the author's, on a pipeline they choose.

### 56. Deploys and environments (6–8 hours; done, see Progress)

- **A repo's targets** come from three places, merged:
  1. **The deploy pipelines at that commit.** These are the files under the repo's `config_file` (`woodpecker/` here) whose `when` has `event: deployment`. The targets are the arms of a `case` on `CI_PIPELINE_DEPLOY_TARGET`: `prod)`, `staging)`, `prod|staging|dev)`. They're read with `git show`; finding those lines needs no YAML library.
  2. **History:** every `deploy_to` of the repo's past deployments.
  3. **The author's own list**, edited in the repo's CI settings: a default (prod), and targets hidden or added.

  The default comes first, then the rest under "Other targets" in that order. They're never hidden unless the author hides them. A target named only in history, or only in the list, is marked as such.
- **Variables** come from `evaluate:` lines of the form `NAME in ["a", "b"]` in deployment pipelines. So `SITE` becomes a choice of staff, student, chat, census and all. Any other variable can be added by name and value. The last values used are remembered per repo and target.
- **Environments in the Log.**
  - **The label:** for each target, the commit of its latest successful deployment gets a label beside the branch labels. It's a diamond and the target's name (`◆ prod`), in a color of its own in both themes. Several targets on one commit read `◆ prod & staging`.
  - **Hover** shows when it was deployed, by whom, and the pipeline's number.
  - **While a deployment runs,** its label is drawn hollow on its commit.
  - **The view menu** sets Environments to all, the default target only, or off.
  - **Read** with the pipeline list (`event=deployment&status=success`, newest first, until every known target is found or after 10 pages), when the repo opens and after a fetch. Kept in memory.
- **Deploy from the Log.** A commit's row menu has "Deploy to prod" (the default target) and "Deploy…" (the dialog). The CI tab has both on a pipeline.
- **The dialog** keeps Woodpecker's fields and makes them safe:
  - **Target:** a list with the default first, not a text field.
  - **Variables:** the choices found, with free rows below.
  - **Deployment task:** under "More", empty.
  - **The build to deploy:** the commit's newest successful `push` or `manual` pipeline, by number. With none, Deploy is disabled and says "No passed build of 46423a91: its image does not exist", with Run build… beside it.
  - **The move**, which only a git client can show. The commits are listed; if the target's current commit isn't in the repo yet, refrail fetches it first:
    - "prod is at 1a2b3c4 (deployed 2 days ago, pipeline 113); this moves it 7 commits forward";
    - "back 3 commits: a rollback";
    - "to another line: 4 commits not on prod, 2 on prod dropped".
  - **The button names it all:** "Deploy 46423a91 to prod".
  - **Two warning lines**, in the warning color, without blocking:
    - a target other than the default: "Not your usual target";
    - a deployment to the same target still running: "A deployment to prod is running (pipeline 118)".
  - **Afterwards:** the request is sent, the CI tab opens on the new deployment pipeline, and the label moves once it passes.
- **Settings per repo**, in the `settings` JSON from phase 55's table: the default target, hidden and added targets, and remembered variable values.
- **Tests:**
  - **Target parsing** on fixtures copied from the five repos' `deploy.yml`: 8, 3 and 0 targets, front-angular's `prod|staging|dev)` arms, and its `SITE` lists.
  - **Merging** the three sources, and their order.
  - **Environments** from a fake pipeline list, including a newer failed deployment that does not move the label.
  - **The move summary** on a throwaway repo: forward, back and diverged.
  - **The deploy request:** Deploy sends `event=deployment&deploy_to=…&SITE=…` to the number of the commit's build pipeline, and is disabled when there's no passed build.
- **Check.** In the sandbox with the fake Woodpecker:
  - labels for prod and staging on `theta`;
  - "Deploy to prod" on a newer commit (7 forward) and on an older one (a rollback);
  - the dialog with `SITE`;
  - a commit with no build;
  - the fake server's log of each request.
- **Stop and ask:** no deploy goes to the real server during the build. The first real deploy is the author's, to a target they choose.
- **Done when** the author deploys a commit to prod from the Log and sees the `◆ prod` label move to it.

**Not in these phases:**
- GitHub Actions and Azure Pipelines as providers.
- TeamCity's remote run, which builds uncommitted changes. refrail can't offer it without touching working copies.
- Editing pipelines, secrets or cron schedules.
- Notices of pipeline results. Backlog: a toast when a pipeline the author started ends.

## From use after 0.1.8 (2026-12-15)

The author asked for three things from daily use: the worktrees under a repo kept folded ("not much interested in these mirrors or workspaces"), the repos put in an order of their own and kept in it, and the tab kept when another repo opens instead of going back to the Log.

### 57. The rail and the tabs keep the author's arrangement (1–1.5 hours; done, see Progress)

- **Worktrees folded.** A repo with linked worktrees shows them as "+N" until its ▸ is clicked; the repos unfolded are remembered (`refrail.worktrees.open`), so a repo stays as it was left. Before, every repo started unfolded and a fold was forgotten on restart.
- **An order of one's own.** A repo row is dragged to another place among its neighbours: the pinned repos, a project's repos (its pinned ones and the rest), or the repos of no project. A line shows where it lands, Escape puts it back, and a drop opens nothing. The repo menu has "Move up" and "Move down" for the same without a mouse. The pinned ones keep their order in the pins; a project's others in the project itself (its `repos` in the store); the rest in `refrail.repos.order`, ids in the author's order, a repo not in it coming after them as scanned (a new one goes to the end of its group). Projects keep their place: a project's own order is not asked for yet.
  - A project's order moved from the webview's storage to the store (2026-12-21): the author's order inside a project was lost after a restart or an update. The webview's storage on disk held none of the order or the pins written over three days, so what must last goes to `refrail.db`.
  - The rest of the rail's arrangement followed (2026-12-22): the pins, the order of the repos of no project, the folded projects and the repos shown with their worktrees are kept in the store under `rail` (`src-tauri/src/rail.rs`, the commands `rail_lists` and `save_rail_lists`), one list per key, the keys still named as they were in the webview's storage. `src/railLists.ts` reads them before the first draw, as the pane sizes are, and saves on every change. On the first start what the webview's storage still holds of a key the store lacks is moved to the store and dropped from the webview's.
  - Checked in a separate build (its own app id, data folder and throwaway repos, driven over the DevTools port): an old pin left in the webview's storage was moved to the store on start; a drag among the repos of no project and a folded project were in the store at once and came back the same after the copy was killed and started again.
- **The tab stays.** Opening another repo keeps the tab shown, Log, Files, CI, Stats or Console, now the new repo's; only the tabs of the repo left (diffs, histories, CI logs) give way to the Log, and an unreadable repo opens on it. Opening a repo to show something (a commit from Stats, a path, a file) still opens what was asked for.

### 58. Lines added and removed in the details pane (1 hour; done, see Progress)

The author asked (2026-12-17) to see `+xxx −yyy` for the commit or commits selected, in the right panel.

- **What.** A summary line above the changed-files tree: the number of commits (when more than one), the files, `+added −removed` in green and red, and how many binary files have no lines to count. Each file and folder in the tree gets its own `+added −removed` (a zero side left out).
- **Counted as the Diff tab counts.** One commit against its first parent; a first-parent chain as one diff from the oldest one's parent to the newest; any other pick as each commit's own changes, added up oldest first, a rename taking its old name's lines. The summary's tooltip says which. The summary adds up the files the tree lists, so a file added and deleted within the selection counts for nothing.
- **Core.** `diff::commit_lines`: `git diff --numstat -z` for a chain, `git log --no-walk --numstat -z --diff-merges=first-parent` otherwise, with `--no-ext-diff --no-textconv -M`. A command of its own, so the tree never waits for the counts.

## From use after 0.1.9 (2026-12-18)

The author asked why `dev` sat in the second lane of the ksu24.back log, under a worktree branch, with lines crossing it. Replayed on that repo, the JetBrains rule explained it: only heads are ordered, `dev`'s tip had branches on it so it was no head, and lane 0 went to the first local branch by name (`worktree-grb-…` at the top; for 13,704 commits of the history, a branch called `123`). It moved again with every rebase. The author asked for branch priorities `master`, `main`, `dev`, then the rest, with the trunk's dots flush left as the tree's trunk and the other branches growing to its right, and chose the four points below.

### 59. The trunk as a straight line on the left (2 hours; done, see Progress)

- **Trunks first.** The first-parent lines of the trunk branches are laid out before anything else, in the trunk order, whether or not anything grows from their tips: each takes the next layout index down to where it meets a line laid out before it. A trunk on another's line (an old `master` under `dev`, a local `dev` behind `origin/dev`) adds no line. Then what was merged into the trunks (found bottom-up, as the walk from their tips would), then the heads as before. The per-row sort is unchanged: the trunk's indexes are the lowest, so it is leftmost wherever it passes.
- **Lane 0 kept empty above the trunk.** In the rows above the topmost trunk commit every lane moves right by one, so a branch newer than the trunk never takes lane 0 and looks like the trunk until it steps aside.
- **`origin/<trunk>` before the local one.** The shared line is the trunk; a local `dev` with commits of its own is a branch off it.
- **The other branches as before**: local, remote, tags, by name. Ordering them by date would move lanes with every commit.
- **Kept whole.** An edge between two trunk commits is never cut into arrows, so a big merged branch does not take lane 0 halfway down.
- **Filtered views.** The full history tells a filtered view which rows are trunk (`Layout::build_with_trunk`), so the trunk stays left where the filter hides the commit that names it.
- **Not JetBrains any more.** Lanes now differ from PyCharm's wherever its trunk was not a head; colors already did. A merge in the wrong direction (the trunk merged into a feature branch, then fast-forwarded to it) makes the trunk follow the feature's line; the team's rebase workflow does not do that.
- **`--example lanes -- <repo> [rows] [offset]`** prints a stretch of a real log as lanes, read only, to check a layout by eye.

## From use after 0.1.10 (2026-12-20)

The author sent the ksu24.back Branches board with "does not seem to behave correctly". Every count on it matched git; three things on it misled. Eight of its ten rows had the orange ● ("running") for Woodpecker pipelines that were only waiting for approval, one of them since 3 December. The one branch ready to finalize, `fix/scale-wiring-lesson-set`, was missing because it existed only locally, so the header said none was ready. And "Last commit" showed commit dates where the log shows author dates, so a rebased branch read days newer on the board. The author chose to fix all three.

### 60. The Branches board as the repo is (3 hours; done, see Progress)

- **Waiting for approval.** A CI state of its own, `waiting`, beside passed, failed and running:
  - a commit status still pending whose description mentions approval (Woodpecker's "Pipeline is pending approval");
  - a check run in `WAITING` (a deployment waiting for its reviewers), or completed with `ACTION_REQUIRED` (a first-time contributor's run waiting for a maintainer);
  - a commit whose only unpassed checks wait, every check read, waits as a whole.
- **How it shows.** ⏸ in amber; the tooltip and the popover's header say how long ("waiting for approval for 3 days", from the status's time). The CI tab's `blocked` maps to it too. Finalize blocks on it with its own wording ("Please approve the pipeline, or ask someone who can"), and "Finalize anyway" stays. A waiting commit is never settled by age, as it can be approved any day; the CI cache is dropped once (store schema 10) so the old "running" answers are read again.
- **Local branches.** A local branch active in the period with commits no origin branch has gets a row of its own, marked "local", when origin has no row of its name, with "Push" in place of Finalize. An origin row whose local namesake has more says "+N local". The header counts local rows apart ("1 is only local, not pushed yet") and not as ready.
- **Push.** A new plan, `git push origin <tip>:refs/heads/<branch>`: a new branch on origin, or a fast-forward of origin's, never forced. Blocked for a trunk, for a branch origin already has at that commit, and for one origin has moved past (rebase it first). It names the commits that reach origin for the first time and says CI runs on the pushed branch, after which Finalize takes it.
- **Dates.** "Last commit" is the tip's author date, as the log shows it, and rows are ordered by it; the tooltip adds the commit date when a rebase or a pick moved it. The period still counts the commit date, so a branch rebased today stays on the board.
- **GitHub and unpushed commits.** The board does not ask GitHub about a local row's tip, and a commit GitHub does not know yet is asked again after a minute (it was ten), since it may have been pushed by then.

## From use after 0.1.12 (2026-12-21)

The author liked the `+N −N` of the details pane and asked for them in the Diff tab's file tree too.

### 61. Lines added and removed in the Diff tab's tree (1 hour; done, see Progress)

- **What.** The tree on the left of every Diff tab (commits, a compare, two trees, a worktree's Changes) shows `+added −removed` on each file and folder, and its head line the total, as the details pane does.
- **Counted as the tab shows the diff.** Commits as phase 58 counts them; a compare as `base...head`, two trees as `from to`; a worktree against HEAD with untracked files all added. Whitespace choices of the viewer do not change the counts.

## Dividers between stacked panes (2026-12-22)

The author noted that the panes side by side can be resized by their divider, but the stacked ones, such as Claude's digest over the log, cannot.

### 62. Dividers between stacked panes (1 hour; done, see Progress)

- **Which.** The digest over the log, and the changed files over the commit messages in the details pane. No other tab stacks two panes; the SQLite viewer's query box has its own grip.
- **The digest's height is a most.** A digest shorter than it takes only its own height. Until it is dragged it is 45% of the tab, as before; with no digest, or with it hidden, there is no divider.
- **Limits.** The log keeps 160 px, the messages 90 px, the digest and the files 60 px, also when the window shrinks; the kept size comes back with the room.
- **Double-click** puts the usual size back, on the side-by-side dividers too.
- **Kept in `refrail.db`**, all pane sizes, as the webview's storage loses its last writes; a width saved there before is used until that pane is dragged. The blame column's width is still in the webview's storage.

## Copy a path from the changed files (2026-12-22)

The author looked for the Files tab's copy path in the Diff tab's tree.

### 63. Copy a path from the changed files' tree (1 hour; done, see Progress)

- **Where.** The tree of the Diff tabs and the one of the details pane, on files and folders: "Copy path from repo root", "Copy path with backslashes" on Windows, "Copy file name" or "Copy folder name".
- **The key.** Ctrl+Shift+Alt+C copies the path of the row last clicked, outlined while the tree has the focus. Elsewhere in a Diff tab it copies the shown file's.
- **What.** A folder folded with its only child (`src\deep`) gives its whole path. A renamed file gives its new path, a deleted one the path it had.

## Targets

- The `django` repo (51.6k commits) draws its first graph screen in under 1 s and scrolls smoothly.
- Under 150 MB of RAM with the window open, under 40 MB in the tray.
- A background fetch of 24 repos finishes in under 30 s.

## Risks

- **Graph fidelity.** JetBrains lane colors and long-edge arrows are the hardest part; phase 2 ended with a side-by-side comparison (see Progress) whose remaining differences are cosmetic.
- **WebView2 memory.** The renderer keeps 35–45 MB more after a long scroll than when a log is first opened, whatever the app holds and however it scrolls (the cache plateaus); software compositing and a lean V8 keep the total near the target. If a teammate's machine scrolls poorly without GPU compositing, drop `--disable-gpu` from `tauri.conf.json` (it costs about 60 MB).
- **Expired credentials in background fetch** must fail quietly (invariant 3) and show on the repo, never pop a dialog. Phase 4 checked this against a local server that answers 401 and against an Azure DevOps repo whose sign-in fails: both failed in about a second with git's message, no dialog, and later rounds left them alone. A credential helper other than Git Credential Manager that ignores `GCM_INTERACTIVE` could still open a window; none is in use here.
- **`git replay`** is still marked experimental and does not replay merge commits; such branches get "rebase manually".
- **Teammates' git versions:** 2.44+ is needed for the replay operations.
- **Claude Code's flags move between versions.** The headless runs rely on `--restricted`, `--permission-prompts` and `--json-schema` (Claude Code 2.1). A version without them fails the run with Claude Code's own message, shown where the digest or review would be.
- **Unsigned builds:** each teammate clicks through one OS prompt on first launch (SmartScreen "Run anyway", macOS "Open anyway"), unless the Windows exe was fetched with `gh release download` or `curl.exe`. Smart App Control, where it is on, blocks the unsigned exe outright.
- **No self-update:** teammates replace the file by hand for each release, so an old version can linger on a machine. The Windows file keeps one name, so the same download command always fetches the newest.

## Before the first public push

Settled in phase 9: the MIT license, CI on fork pull requests kept (see Releases), and the history published as it is.
