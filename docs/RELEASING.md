# Releasing refrail

## Each release

1. Set the new version in `package.json`, `src-tauri/Cargo.toml` and `src-tauri/tauri.conf.json` (and the lock files, which follow on the next `npm install` and build), and commit.
2. Tag it and push the tag: `git tag -a v0.2.0 -m "refrail 0.2.0"` then `git push origin v0.2.0`.
3. The **Release** workflow builds into a **draft** release:
   - Windows: the bare `refrail_windows_x64.exe`, built with `--no-bundle`. No installer is made, so nothing of NSIS or WiX is in it, and the workflow fails if `nsis_tauri_utils` or other NSIS parts turn up in the exe.
   - macOS: a `.dmg` each for Apple silicon and Intel.
   - Linux: an AppImage, a `.deb` and an `.rpm`.
4. Try the draft's file for your system, then **publish** the release.

There is no self-updater and no update key: a new version is a new download (docs/INSTALL.md, "New versions"). GitHub sometimes cancels a macOS job; re-run the failed jobs (`gh run rerun <id> --failed`) and the draft gets the missing files.
