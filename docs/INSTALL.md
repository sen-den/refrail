# Installing refrail

refrail is a git viewer in the spirit of the JetBrains Git log. It reads your repositories and only ever moves refs: it never touches a working tree or an index.

## Download

From the [latest release](https://github.com/sen-den/refrail/releases/latest):

| System | File | What to do with it |
|---|---|---|
| Windows 10/11 | `refrail_windows_x64.exe` | Nothing to install: put it in a folder of your choice and run it. Pin it to the taskbar or Start if you like. |
| macOS, Apple silicon | `refrail_<version>_aarch64.dmg` | Open it and drag refrail into Applications. |
| macOS, Intel | `refrail_<version>_x64.dmg` | Open it and drag refrail into Applications. |
| Linux | `refrail_<version>_amd64.AppImage` | Make it executable (`chmod +x refrail_*.AppImage`) and run it. |
| Linux, Debian or Ubuntu | `refrail_<version>_amd64.deb` | `sudo apt install ./refrail_*.deb` |
| Linux, Fedora or RHEL | `refrail-<version>-1.x86_64.rpm` | `sudo dnf install ./refrail-*.rpm` |

On Windows the newest exe always has the same link, so a command fetches it:

```powershell
gh release download -R sen-den/refrail -p refrail_windows_x64.exe --clobber
```

## First launch

The builds are not code-signed, so the system asks once.

- **Windows:** SmartScreen says "Windows protected your PC". Click **More info**, then **Run anyway**. It asks only about files a browser downloaded: an exe fetched with `gh release download` (above) or `curl.exe` starts without the prompt.
- **macOS:** "refrail cannot be opened". Open **System Settings → Privacy & Security** and click **Open Anyway** next to refrail. In a terminal, `xattr -dr com.apple.quarantine /Applications/refrail.app` does the same.

## What it needs

- **git 2.44 or newer** on the PATH. The rebase operation uses `git replay`, which arrived in 2.44, and the branch board counts ahead and behind with git 2.41+.
- **Windows:** the WebView2 runtime, which Windows 11 has and Windows 10 gets with Edge updates.
- Optional, **the GitHub CLI** signed in (`gh auth login`), for open pull requests, the CI column and the CI gate on finalize. Without it, a personal access token can be saved from the **GitHub** item in the status bar.
- Optional, **Claude Code** signed in (`claude auth login`), for the catch-up digest and the pre-finalize review. They run only when you click, with your own login, read only.

## Setting it up

- **Root folders.** refrail looks for repositories in `C:\dev` on Windows and `~/dev` elsewhere. Click **⚙** at the top of the repository list to choose other folders.
- **The tray.** Closing the window leaves refrail running in the tray, where it fetches every 10 minutes and notifies you about what matters to you. Quit from the tray icon's menu. On Windows the bare exe has no installed app identity, so its notifications show under PowerShell's name and icon.
- **Notifications.** Right-click a repository to set its level: by the rules (the default), about everything, or off. "Pin to top" is in the same menu, and so is "Hide": a hidden repository moves to "Hidden" at the bottom of the list and is no longer fetched or counted until you unhide it there.
- **Projects.** "New project…" in the same menu groups repositories under one name (repositories sharing a name prefix, such as `team.back` and `team.front`, are offered together). The project's row opens Stats across its repositories; right-click it to edit or delete it.

## New versions

refrail does not update itself. When a release is out, quit refrail from the tray and replace the file: the exe on Windows (the command above), the app in Applications on macOS, the AppImage or the package on Linux. Your settings and caches stay, since they live in the data folder below, not next to the app.

Quit the old one first: refrail runs once, so starting the new file while the old one runs only brings the old window forward. The right end of the status bar shows the version that is running (from the release after 0.1.3).

## What refrail talks to

- Your git remotes: `git fetch` in the background, and `git push` only when you run an operation and confirm its commands.
- `api.github.com`, for repositories whose origin is on GitHub, when GitHub is connected. It only reads.
- Claude Code on your machine, only when you click Summarize or Review.

## Removing it

Quit it from the tray and delete the exe (Windows), the app (macOS) or the AppImage, or uninstall the package (Linux). Its own data (unread snapshots, caches, settings) lives in `%APPDATA%\io.github.sen-den.refrail` on Windows, `~/Library/Application Support/io.github.sen-den.refrail` on macOS, and `~/.local/share/io.github.sen-den.refrail` on Linux; delete that folder too to leave nothing behind.
