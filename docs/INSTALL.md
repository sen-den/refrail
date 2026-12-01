# Installing refrail

refrail is a git viewer in the spirit of the JetBrains Git log. It reads your repositories and only ever moves refs: it never touches a working tree or an index.

## Download

From the [latest release](https://github.com/sen-den/refrail/releases/latest):

| System | File | Updates itself |
|---|---|---|
| Windows 10/11 | `refrail_<version>_x64-setup.exe` (installs for you alone, no admin rights) or `refrail_<version>_x64_en-US.msi` | yes |
| macOS, Apple silicon | `refrail_<version>_aarch64.dmg` | yes |
| macOS, Intel | `refrail_<version>_x64.dmg` | yes |
| Linux | `refrail_<version>_amd64.AppImage` | yes |
| Linux, Debian or Ubuntu | `refrail_<version>_amd64.deb` | no: install each new `.deb` |
| Linux, Fedora or RHEL | `refrail-<version>-1.x86_64.rpm` | no: install each new `.rpm` |

## First launch

The builds are not code-signed, so the system asks once.

- **Windows:** SmartScreen says "Windows protected your PC". Click **More info**, then **Run anyway**.
- **macOS:** "refrail cannot be opened". Open **System Settings → Privacy & Security** and click **Open Anyway** next to refrail. In a terminal, `xattr -dr com.apple.quarantine /Applications/refrail.app` does the same.
- **Linux:** make the AppImage executable (`chmod +x refrail_*.AppImage`) and run it.

## What it needs

- **git 2.44 or newer** on the PATH. The rebase operation uses `git replay`, which arrived in 2.44, and the branch board counts ahead and behind with git 2.41+.
- Optional, **the GitHub CLI** signed in (`gh auth login`), for open pull requests, the CI column and the CI gate on finalize. Without it, a personal access token can be saved from the **GitHub** item in the status bar.
- Optional, **Claude Code** signed in (`claude auth login`), for the catch-up digest and the pre-finalize review. They run only when you click, with your own login, read only.

## Setting it up

- **Root folders.** refrail looks for repositories in `C:\dev` on Windows and `~/dev` elsewhere. Click **⚙** at the top of the repository list to choose other folders.
- **The tray.** Closing the window leaves refrail running in the tray, where it fetches every 10 minutes and notifies you about what matters to you. Quit from the tray icon's menu.
- **Notifications.** Right-click a repository to set its level: by the rules (the default), about everything, or off. "Pin to top" is in the same menu.

## Updates

When a new version is out, the status bar says **Update x.y.z ready**. Click it, then **Install and restart**. The update is checked against refrail's signing key before it installs.

## What refrail talks to

- Your git remotes: `git fetch` in the background, and `git push` only when you run an operation and confirm its commands.
- `api.github.com`, for repositories whose origin is on GitHub, when GitHub is connected. It only reads.
- Claude Code on your machine, only when you click Summarize or Review.
- GitHub releases, to look for updates.

## Removing it

Uninstall it like any app. Its own data (unread snapshots, caches, settings) lives in `%APPDATA%\io.github.sen-den.refrail` on Windows, `~/Library/Application Support/io.github.sen-den.refrail` on macOS, and `~/.local/share/io.github.sen-den.refrail` on Linux.
