# Releasing Nimbra

A release is one command on the maintainer's Mac:

```sh
./scripts/release 0.2.0
```

It builds Nimbra, signs it with the Developer ID, has Apple notarize it, packs a disk image, and publishes it as a
GitHub Release with the changelog as its notes. Nothing is released by pushing to `main`; only this command
releases, and only the maintainer runs it.

## One-time setup

You need, on the Mac you release from:

1. **Xcode 26** (for the icon compiler and `notarytool`) and the **GitHub CLI**, signed in: `gh auth login`.
2. The fork publisher’s Developer ID Application certificate. Set `NIMBRA_UPDATE_TEAM` to its ten-character team ID. The release script verifies the signer against this ID.
3. **A notarytool profile** for the same team, saved in the keychain:

   ```sh
   xcrun notarytool store-credentials nimbra --apple-id <your Apple ID> --team-id "$NIMBRA_UPDATE_TEAM"
   ```

   It asks for an app-specific password (appleid.apple.com › Sign-In and Security › App-Specific Passwords).
   `xcrun notarytool history --keychain-profile nimbra` should then work.
4. **`~/.config/nimbra/build.env`** (mode 600, never in the repo):

   ```sh
   NIMBRA_UPDATE_TEAM=YOURTEAMID      # the team that signs the fork's updates
   NIMBRA_NOTARY_PROFILE=nimbra    # the notarytool profile above (default: nimbra)
   ```

Release from the pinned mail engine. If `scripts/local-core.sh status` reports `local`, run `scripts/local-core.sh off` and check the tracked `Cargo.lock` before starting. The packagers verify the entire patched engine, resolve Cargo with `--locked`, and take the executable named by Cargo's build output. When updating the engine pin or its patch, derive the release tree digest from a fresh checkout of that revision with the checked patch and the repository LICENSE in the crate.

## What the command does

`./scripts/release <version>` goes through these steps and stops at the first problem. Nothing is committed or
pushed until the notarized disk image exists, so a failed run leaves nothing half-released (the version in
`Cargo.toml` is put back).

1. **Checks** that you're on `main`, it's clean (except `CHANGELOG.md`) and up to date with GitHub, CI passed for
   this commit, the version is newer than the last release, and `gh`, the notary profile and the signing team are configured.
2. **Changelog.** If `CHANGELOG.md` already has a section for the version, it's used as it is. If not, one is drafted
   from the commits since the last release, `feat:` under New and `fix:`/`perf:` under Fixed, and the script waits
   for you to edit it (it opens `$EDITOR` if set).
3. **Version.** Bumps only the desktop package entry in the tracked manifest and lockfile. The script checks both files against this exact edit before staging.
4. **App.** Builds `Nimbra.app` (`scripts/bundle-macos.sh`) and signs it for distribution
   (hardened runtime, secure timestamp: `scripts/sign-macos.sh`), and notarizes and staples it
   (`scripts/notarize-macos.sh`). Export `NIMBRA_PROVISIONING_PROFILE` first to ship notifications that show the
   sender in place of the app's icon ([Developing](development.md#building)).
5. **Disk image.** Packs `dist/Nimbra-<version>.dmg` (`scripts/dmg-macos.sh`): it opens on the Inbox zero sky
   (`assets/dmg/background.png` and `@2x`), with Nimbra and an Applications shortcut either side of an arrow. Then it
   signs, notarizes and staples it too, and checks both with Gatekeeper. The window's layout is in
   `scripts/dmg-settings.py`, written by [dmgbuild](https://dmgbuild.readthedocs.io), which the script installs once
   into its own Python environment in `~/.cache/nimbra`.
6. **Commit and tag.** Commits `chore(release): <version>`, tags `v<version>`, and pushes both.
7. **GitHub Release.** Publishes `v<version>` with `Nimbra-<version>.dmg`, a copy named `Nimbra.dmg`, and
   `SHA256SUMS.txt`, with the changelog section as the notes.

Notarizing takes a minute or two per upload, so a whole release takes about five to ten minutes.

### Try it first

```sh
./scripts/release 0.2.0 --dry-run
```

does steps 1 to 5 and stops: you get the notarized disk image in `dist/` to open and test, and nothing is committed,
tagged or published. `--skip-ci` skips the CI check, for when CI is down and you've run the checks yourself.

### The changelog

Write each user-facing change under `## [Unreleased]` at the top of `CHANGELOG.md` as it lands. The release turns
that section into `## [<version>] - <date>` and uses it as the release notes; without one it drafts the notes from the
`feat`, `fix` and `perf` commits since the last release, for you to review.

### Alpha and beta

```sh
./scripts/release 0.1.0 --alpha
```

marks the GitHub Release as a pre-release titled "Nimbra 0.1.0 alpha" (`--beta` for a beta). The version stays a plain
`0.1.0`, as macOS wants numbers only in an app's version. A pre-release is not what GitHub's "latest release" links
point to, so the README links to the Releases page.

### Updates

The macOS build reads the manifest attached to the fork’s latest stable release. It verifies the versioned download URL, SHA-256, Developer ID team, bundle identifier and notarization. The first check runs a minute after launch, then every six hours while running. After downloading an update, the app offers to restart. Development builds skip these checks. [Stable update feed](https://github.com/kolengri/nimbra-desktop/releases/latest/download/latest.json)

### Sign-in clients

The client ships the Nimbra workspace URL and Supabase publishable key. Store the Google and Microsoft web registrations in the workspace server's Edge Function secrets. Users authorize a provider from **Add account**. [Workspace configuration](workspace.md)

To preserve existing direct OAuth grants across an upgrade, explicitly set `NIMBRA_DESKTOP_OAUTH_ENV` to an external `oauth.env` with the original **Google Desktop app** registration (`NIMBRA_GOOGLE_CLIENT_ID` and `NIMBRA_GOOGLE_CLIENT_SECRET`) and/or **Microsoft public/native client** registration (`NIMBRA_MICROSOFT_CLIENT_ID`). The packager embeds these selected values in the executable. Google distributes the installed-app secret to each client. Confirm the application type and ownership in the provider console. Keep all confidential Web application registrations in Edge secrets. Both desktop bundlers use this file allowlist. Without the file, the account recovery flow can reconnect a saved mailbox using its Nimbra profile.

## Versions

Nimbra follows [semantic versioning](https://semver.org). You pick the number:

| Since the last release | Example |
| --- | --- |
| Only fixes | 0.2.0 → 0.2.1 |
| Anything new | 0.2.1 → 0.3.0 |
| Something that breaks (a changed data format, a removed feature) | 0.3.0 → 0.4.0 while on 0.x, then 1.0.0 → 2.0.0 |

## Writing the changelog

`CHANGELOG.md` is what users read, and it becomes the release notes. Each release is a `## [x.y.z] - YYYY-MM-DD`
section with `### New` and `### Fixed`.

- One line per change, in user words: what a person notices, not what the code does.
  "Snoozed threads show when they come back", not "add snooze_chip to list.rs".
- Lead with the change in bold when it matters most: `- **Block senders.** Their mail goes straight to Blocked.`
- Add the issue or pull request number where it helps: `(#42)`.
- Credit contributors. When a merged pull request's author is anyone other than the owner (`luangjokaj`), its line
  ends with a thanks linking their GitHub profile, by their login: `Thanks, [slukedev](https://github.com/slukedev).`
  `gh pr view <number> --json author` shows the author. The credit stays when the release turns Unreleased into a
  version.
- Leave out internal changes (refactors, CI, docs) and fixes for bugs that never shipped.

The draft from commits is a starting point. Rewrite its lines the way you'd tell a friend what changed.

## Downloads

Every release has `Nimbra.dmg`. For a link that always gets the newest version, alphas and
betas included, use the website's:

```
https://nimbra.me/download
```

It redirects to the newest release's DMG, found the same way as the update feed. GitHub's
`/releases/latest/download/Nimbra.dmg` skips pre-releases, so it only works once there is a
stable release.

## When something goes wrong

- **Apple rejects the app.** The script prints Apple's log. The usual causes are a binary signed without the hardened
  runtime or a timestamp, or a certificate other than the Developer ID.
- **The notary profile doesn't work.** Run `xcrun notarytool history --keychain-profile nimbra`; if it fails, save the
  profile again (setup step 3). The keychain item can't be read while the screen is locked.
- **It stopped after the tag was pushed** (the GitHub Release failed). Publish it by hand:
  `gh release create v<version> dist/Nimbra-<version>.dmg dist/Nimbra.dmg dist/SHA256SUMS.txt dist/latest.json --title "Nimbra <version>" --notes-file dist/notes.md`.
- **A release went out broken.** Don't delete or move its tag. Fix the problem and release the next patch version.

## Later

- **Homebrew:** `brew install --cask nimbra`, once releases are public.
- **Releasing from GitHub Actions** instead of a Mac: the same script on a macOS runner, with the certificate, the
  notary credentials as repository secrets.
