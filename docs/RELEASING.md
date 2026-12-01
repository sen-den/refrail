# Releasing refrail

## Once

1. **The update key.** `npx tauri signer generate -w ~/.tauri/refrail.key` asks for a password and writes the key pair. The public half (`refrail.key.pub`) goes into `src-tauri/tauri.conf.json` under `plugins.updater.pubkey`. The private half never leaves your machine except as a repository secret.
2. **The secrets** of the GitHub repository (Settings → Secrets and variables → Actions):
   - `TAURI_SIGNING_PRIVATE_KEY`: the contents of `~/.tauri/refrail.key` (`gh secret set TAURI_SIGNING_PRIVATE_KEY < ~/.tauri/refrail.key`).
   - `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`: its password (`gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD` asks for it).

Losing the key means installed copies can no longer update themselves: a new key needs a new public key in the app, and everyone installs that version by hand once.

## Each release

1. Set the new version in `package.json`, `src-tauri/Cargo.toml` and `src-tauri/tauri.conf.json`, and commit.
2. Tag it and push the tag: `git tag v0.2.0` then `git push origin v0.2.0`.
3. The **Release** workflow builds Windows, macOS (Apple silicon and Intel) and Linux installers into a **draft** release, with the signed update files and `latest.json`.
4. Try the draft's installer for your system, then **publish** the release. Installed copies see it within six hours, or at their next start.

The self-updater reads `https://github.com/sen-den/refrail/releases/latest/download/latest.json`, which only exists for a published release, so a draft reaches nobody.
