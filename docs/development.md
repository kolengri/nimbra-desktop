# Developing Nimbra

How to build and run Nimbra, open any screen directly, work on the engine beside it, and where the code lives. [CONTRIBUTING.md](../CONTRIBUTING.md) has what a good change looks like, and [testing.md](testing.md) how it is tested.

- [Building](#building)
- [Screenshot states](#screenshot-states)
- [Looking at the printed page](#looking-at-the-printed-page)
- [Working on the engine](#working-on-the-engine)
- [Layout](#layout)
- [Sidebar glass](#sidebar-glass)
- [App icon](#app-icon)
- [Live tests](#live-tests)
- [Releases](#releases)

## Building

For Windows development and packaging, see [Nimbra on Windows](windows.md).

```sh
npm ci --prefix portal
scripts/gpui-patch.sh sync
mail-oauth/prepare-core.sh desktop
cargo run
```

Nimbra builds GPUI 0.2.2 with a small patch (`patches/gpui.patch`: text in dark mode gets the weight it has in native apps). Cargo takes it from `third_party/gpui`, which is not in the repo: `scripts/gpui-patch.sh sync` downloads the published crate, checks its checksum and applies the patch. Run it once after cloning and again when the patch changes; it does nothing when the folder is current, and `run-dev.sh`, `bundle-macos.sh` and CI run it for you. To change the patch, edit `third_party/gpui` and run `scripts/gpui-patch.sh write`; `check` confirms the folder is exactly the crate plus the patch.

Nimbra's mail engine is its own repo, [nimbra-core](https://github.com/nimbra-mail/core); Cargo fetches it from GitHub at the release tag in `Cargo.toml`. To change the engine and the app together, see [Working on the engine](#working-on-the-engine).

Set `NIMBRA_DEMO=1` for sample mail. A configured workspace normally opens the sign-in screen. Saved accounts stay available for reconnection when the build lacks their native registration. To use a real account in a build of your own, see [Connecting your mail](accounts.md#gmail).

To build the Mac app:

```sh
./scripts/bundle-macos.sh
open target/bundle/Nimbra.app
```

This builds the release binary and wraps it in `Nimbra.app` with the app icon. It needs Xcode 26 or newer. The script signs the app with your Developer ID or Apple Development certificate if one is in the keychain (override with `NIMBRA_SIGN_IDENTITY`). Signing matters for day-to-day use: macOS ties Keychain permission to the app's signature, so an unsigned build asks for the Keychain after every rebuild. For development, `./scripts/run-dev.sh` builds, signs and runs the debug binary the same way.

GPUI is built with the `runtime_shaders` feature, so Xcode's Metal toolchain is not required.

Apple Contacts works only from the bundled, signed `Nimbra.app`: macOS asks for Contacts only on behalf of an app whose Info.plist has `NSContactsUsageDescription`, and the hardened runtime needs the `com.apple.security.personal-information.addressbook` entitlement (`scripts/entitlements.plist`, applied by `scripts/sign-macos.sh`). A bare `cargo run` binary has neither, so Settings shows Apple Contacts as not available on this Mac, as it does on Linux.

New-mail notifications show the sender's picture in place of the app's icon, as in Messages, only in a build signed with the Communication Notifications entitlement. That entitlement comes from a provisioning profile: in the Apple Developer portal, turn on Communication Notifications for the `com.riangle.nimbra` App ID, make a Developer ID provisioning profile for it, and point `NIMBRA_PROVISIONING_PROFILE` at the downloaded `.provisionprofile` when running `scripts/bundle-macos.sh` (or `scripts/sign-macos.sh`). The script embeds it and adds the entitlement. Without it the picture shows beside the notification's text instead.

## Screenshot states

`NIMBRA_SCREEN=welcome`, `palette`, `finder` (the search panel, holding `NIMBRA_SEARCH` if set), `zero`, `loading`, `compose`, `compose-full`, `compose-suggest`, `compose-account` (a new message with the Add account sheet over it), `send-later` (a new message with Send later's menu open) and `send-later-date` (its calendar), `scheduled-toast` (the notice Send later shows, with its View), `draft`, `bulk` (three threads picked), `window`, `more`, `offline`, `snooze`, `snooze-time`, `shortcuts`, `account` (and `account-servers`), `update`, `update-download`, `updated`, `up-to-date`, `settings`, `settings-accounts` (and `settings-accounts-picture`, where the first account shows as having a chosen picture, for its ×), `settings-remove`, `settings-appearance`, `settings-reading`, `settings-composing` (also `settings-composing-html` and `settings-composing-preview`, on the sample's HTML signature), `settings-notifications`, `settings-privacy` (`NIMBRA_APPLE_CONTACTS=off`, `waiting`, `authorized`, `reading`, `denied`, `denied-off`, `failed` or `restricted` picks the Apple Contacts row's state), `delete-label` (a label two accounts have, asking which to delete it from), `settings-shortcuts` (also `settings-shortcuts-record`, `settings-shortcuts-replace`, `settings-shortcuts-search` and `settings-shortcuts-reset`), `settings-about` or `about` opens that screen directly on the sample data. `NIMBRA_SHORTCUTS_TAB=<n>` switches the shortcuts sheet to tab n a second after it opens. `NIMBRA_THEME=light` starts in light mode. `NIMBRA_SIDEBAR=closed` (or `open`) starts with the sidebar hidden or docked, and `NIMBRA_LIST=closed` with the list hidden. `NIMBRA_LIST_WIDTH=<px>` sets the list's width. `NIMBRA_MAILBOX=sent` (or `starred`, `snoozed`, `scheduled`, `drafts`, `done`, `all`, `important`, `spam`, `trash`, or a Split Inbox tab: `primary`, `updates`, `promotions`, `social`) opens that mailbox first. `NIMBRA_OPEN=<row>` opens that thread first. `NIMBRA_READER=1` starts in the native reader view. `NIMBRA_SEARCH=<query>` starts with a search run. `NIMBRA_SHIFT=<px>` moves the window sideways. `NIMBRA_NOTIFY_TEST=1` posts one sample notification, to check the setup. `NIMBRA_PICTURES=<folder>` gives the sample senders profile pictures from `<folder>/<source>/<address>.png` (`apple`, `business`, `gravatar` or `website`), following the sources in Settings; sample data never asks the network for pictures.

## Looking at the printed page

The printed page (`src/print.rs`) can be looked at without printing: `NIMBRA_PRINT_OUT=<folder> cargo test print_sample -- --ignored` writes the sample thread as a conversation (in its reader text and in its own formatting) and as one message, as HTML files to open in Safari.

## Working on the engine

To build the app against your own copy of [nimbra-core](https://github.com/nimbra-mail/core) instead of the release, clone it next to this repo and switch to it:

```sh
git clone https://github.com/nimbra-mail/core ../core
scripts/local-core.sh on      # build nimbra-core from ../core
scripts/local-core.sh status  # which one is in use
scripts/local-core.sh off     # back to the release tag
```

`on` reads the sibling checkout and builds a snapshot under `target/mail-oauth`. Use a checkout based on the pinned `v0.1.21` revision. Edits and new files in its desktop crate are included. Files owned by the checked mail patch must match their pristine or patched version. After editing the sibling, run `mail-oauth/prepare-core.sh desktop` before Cargo. The development launcher does this automatically.

Both modes maintain a marked block in the active project Cargo config alongside your own settings. Use a regular project config file. The scripts stop if that file is a symlink or contains a conflicting override for the same engine. Local mode uses a Cargo path patch. Run `scripts/local-core.sh off` before sharing the lockfile to restore the upstream Git pin and its checked source replacement.

## Layout

The mail engine (providers, MIME, discovery, the encrypted store, sending, contacts, signatures, snooze) is not in
this repo: it is [nimbra-core](https://github.com/nimbra-mail/core), which the iOS app runs too. Cargo takes it from
GitHub at a release tag (or from `../core`, with [`scripts/local-core.sh on`](#working-on-the-engine)); `crate::mail`, `crate::gmail` and the rest are its
modules, brought in by name in `src/main.rs`. Changes to how mail is fetched, kept or sent go there.

**The Mac app** (`src/`, GPUI):

- `src/theme.rs`: colours for dark and light, fonts, gradients
- `src/usage.rs`: the anonymous usage count
- `src/update.rs`: the app's own updates (the feed, the download and its checks)
- `src/checking.rs`, `src/arrival.rs`, `src/quitting.rs`: checks for mail, Inbox Zero at launch, and what quitting has to finish
- `src/signature_images.rs`: signature images drawn natively, from the core's downloaded copies
- `src/pictures.rs`: sender pictures in place of initials, from the sources in Settings › Appearance (`nimbra_core::avatars`)
- `src/webview.rs`, `src/mail_views.rs`: the locked-down web view, and the emails in their own formatting inside a conversation
- `src/editor.rs`, `src/editor.html`: the formatted message editor, a system web view running Nimbra's own page
- `src/app.rs`: the app's state, key actions and the window's layout; the rest of the `Nimbra` type continues in `accounts.rs`, `mailbox.rs`, `threads.rs`, `labels.rs`, `finder.rs`, `composer.rs`, `outgoing.rs` and `menus.rs`
- `src/sidebar.rs`, `src/list.rs`, `src/reading.rs`, `src/snooze_menu.rs`, `src/palette.rs`: the sidebar, the thread list (with Inbox Zero), the reading pane, the Snooze menu and the command palette
- `src/integration.rs`, `src/system_events.rs`, `src/notify.rs`, `src/system.rs`: what macOS tells the app (links, notification answers, wake, network, appearance, display options) and what the app does with it; notifications, the Dock badge and opening at login
- `src/settings_window.rs`, `src/message_window.rs`, `src/add_account.rs`: the Settings window, a conversation in a window of its own, and the sheet that adds an IMAP account
- `src/window_frame.rs`, `src/place.rs`: the main window's frame, and the account and mailbox it shows, across launches
- `src/wallpaper.rs`, `src/blur.rs`: the sidebar's glass (see [Sidebar glass](#sidebar-glass))
- `src/ui.rs`, `src/input.rs`: shared building blocks and the text field
- `assets/`: the app icon, bundled Geist and Instrument Serif fonts (OFL) and Lucide-style icons

## Sidebar glass

The sidebar is glass over the desktop picture. `src/wallpaper.rs` puts a native layer with the desktop picture, blurred, under the app's drawing, placed where the picture is on screen, so the glass shows the desktop and never another app's window; macOS moves it with the window, so it never lags. Under it, `src/blur.rs` still asks the window server for a backdrop blur, because GPUI's own blurred window mode did not blur on macOS 27. That call is a private API: fine for now, but a risk for App Store review. Windows and Linux fall back to GPUI's built-in behaviour.

## App icon

The icon source is `assets/AppIcon.icon`, an Icon Composer document (SVG layers plus `icon.json`); the same file works for iOS. Its layers are designed in Figma as one 1024×1024 frame per layer, inside the Light, Eclipse and Flap groups, and exported as SVG into `assets/AppIcon.icon/Assets`.

`icon.json` gives it all of macOS's appearances: Default is the light icon (a cream-to-lavender background, the flap and disc in ink, a softer glow), Dark is the violet-to-black one with the paper-white flap, and Clear and Tinted hide the glow and the dark disc, so the mark is a ring over an envelope flap. Layers that use glass must be filled shapes: outline strokes in Figma before exporting, because an open stroke is filled as a closed shape.

Render a preview from the command line (`--rendition` takes `Default`, `Dark`, `ClearLight`, `ClearDark`, `TintedLight` or `TintedDark`):

```sh
"/Applications/Xcode.app/Contents/Applications/Icon Composer.app/Contents/Executables/ictool" \
  assets/AppIcon.icon --export-image --output-file icon.png \
  --platform macOS --rendition Default --width 512 --height 512 --scale 1
```

Settings › About shows `assets/app-icon.png` in light mode and `assets/app-icon-dark.png` in dark mode, and the README shows `.github/assets/icon-light.png` and `icon-dark.png`. After changing the icon, render them again with the command above (`--rendition Default` for the light ones, `--rendition Dark` for the dark ones; 192 px for the app, 256 px for the README).

### Alternate icons

Settings › Appearance › App Icon offers eleven alternates beside the default (`src/app_icon.rs`). Each is an Icon Composer document, `assets/app-icons/<key>.icon`, made from the default's layers in the theme's colours, and rendered to `assets/app-icons/<key>.png` (512 px, the icon 412 px in the middle, the Dock's margin around it). After changing a theme in `scripts/app-icons.py`, run it again; it needs Xcode's Icon Composer and ImageMagick. The themes are designed in Figma (🎨 Brand · App icon › Alternate app icons). A picked icon is set as the Dock icon while the app runs. While it is closed, the Dock tile plug-in (`macos/DockTile`, built into `Contents/PlugIns` by `scripts/bundle-macos.sh` and signed before the app) shows it: it reads the choice from the app's preferences (`DockIcon`) and the picture from `Contents/Resources/AppIcons`, and the app tells it of a change with a distributed notification. Finder still shows the bundle's own icon. A Dock that ran before the plug-in was installed may need `killall Dock` to load it.

## Live tests

The IMAP and SMTP code, in [nimbra-core](https://github.com/nimbra-mail/core), has live tests against local Dovecot and Mailpit servers (OrbStack or Docker); its `docs/testing.md` has the setup.

## Releases

`./scripts/release <version>` builds, signs, notarizes and publishes a release; see [releasing.md](releasing.md). What changed in each version is in [CHANGELOG.md](../CHANGELOG.md).
