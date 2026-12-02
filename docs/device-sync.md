# Device sync

Sign in with the same Nimbra workspace email and password on each installation. The local portal owns the Supabase Auth session. Once the user enables device sync, the app can pull portable preferences, signatures, and previously enrolled IMAP/SMTP mailboxes. Mail itself is fetched from the original mail provider.

An existing mailbox becomes eligible for device sync when the user explicitly enrolls it with a provider-issued app-specific mail password. The enrollment flow should identify the mailbox and both servers and explain that Nimbra's workspace backend can decrypt the credential for the signed-in workspace owner. Require the user to enter or select a credential with that provenance. A generic existing keychain entry could hold the provider's primary password. Keep the Supabase password, database keys, provider OAuth client secrets, provider access and refresh tokens, and unrelated keychain entries out of this flow.

## Android and desktop integration

The shared crate is `device-sync/Cargo.toml`, package `nimbra-device-sync`, Rust library `device_sync`. It uses nimbra-core v0.1.21. Android builds it as a separate `libdevice_sync.so` alongside `libnimbra_ffi.so`. The two libraries use the same UniFFI version. Only `nimbra_ffi.Engine` initializes its core paths, real settings and secure platform store. Use `--features uniffi --lib` for the Android target. The manifest selects vendored SQLCipher/OpenSSL for Android. The Kotlin package is `uniffi.device_sync`.

The following macOS host commands can generate the bindings for development. Android can also generate them from the target ELF using the matching UniFFI 0.33 CLI.

```sh
cargo build --manifest-path device-sync/Cargo.toml --locked --features bindgen \
  --lib --bin device-sync-bindgen --target-dir target/device-sync
target/device-sync/debug/device-sync-bindgen generate target/device-sync/debug/libdevice_sync.dylib \
  --config device-sync/uniffi.toml --language kotlin --no-format \
  --out-dir target/device-sync/kotlin
```

Construct `SyncClient` with `SyncConfig { endpoint, publishable_key }` from trusted native build configuration. The URL must be a project origin. Release builds require HTTPS and redirects are disabled. The API accepts a current user access JWT from the bundled portal and sends it to the configured project in the Authorization header. Supabase verifies it and the RPC derives the owner from `auth.uid()`. Use the project publishable key or a legacy anon key. Native sync never creates, persists, or refreshes an Auth session.

Desktop and Android workspaces use `SyncClient::reconcile_device(access_jwt, request, credentials, applied_profile)`. The generated Kotlin method is `client.reconcileDevice(accessJwt, request, credentials, appliedProfile): DeviceDelta`. Both credentials and the last settled `SyncScope` are optional. Serialize the entire snapshot, network call, guarded local apply, settings flush and bookkeeping save on each installation. Run blocking work off the UI thread.

The older `sync_device` and `SyncOperation.SyncDevice` entry points implement single-profile seeding. An absent remote field can receive the caller's current local value. Reserve that contract for explicitly seeding a known single profile. `SyncOperation::Snapshot` returns the verified user ID and versioned profile metadata. The other operations serve explicit writes, conflict resolution and native credential reads. The portal should receive a summary of outcomes and safe error categories. Keep `DeviceDelta`, raw signatures, app passwords, and credential results in native code. An authenticated RPC client has access to its own enrolled credentials, so the portal code and access JWT are part of the trust boundary.

On sign-out or a portal account change, stop submitting work, discard old-session responses before applying them, and drop in-memory JWTs and credentials. Use the portal's session generation as well as the verified scope when applying a result. Supabase access JWTs ordinarily remain valid through their expiry even after Auth sign-out. The portal can refresh once and resubmit a pending explicit sync on `SignInRequired`. [Supabase Auth sessions](https://supabase.com/docs/guides/auth/sessions)

### Read, reconcile and apply

1. Capture the platform's current settings and account state. Desktop uses `DeviceLocal::from_settings(&settings)`. Android reads its live engine through `androidSyncSettings()`, `androidSyncImapServers()` and `androidSyncSignatures()`. Integrations with a flushed core settings snapshot can also use `deviceLocalFromSettingsJson`. Each projection includes the local account IDs and only the account-owned signatures eligible for sync.
2. Pass the current portal user ID as `expected_user_id`, any saved `DeviceState`, opted-in `setting_keys` and `signature_upload_local_ids`, and the explicit restore flags. An IMAP enrollment or rotation is a `MailboxUpload` for one selected local ID. Generate and retain its new `sync_id` across enrollment retries, and use revision zero. Rotation uses the existing link and expected revision. The native `EnrollmentCredentials` callback runs only for valid selected uploads after scope verification. Do not retain, log or return the credential from the platform callback except to that native operation.
3. Read one encrypted installation-wide owner record shared across users and fork endpoints. Supply its scope as `applied_profile` only when settled. Pass `None` / `null` for a missing or interrupted record. Keep the per-user `DeviceState` keyed by project and user. Rust verifies the authenticated snapshot and returns its normalized scope. Recheck the portal session before applying. If the returned scope differs from the last settled owner, durably mark the installation as restoring before the first local mutation.
4. Persist the returned `delta.state` **before the first credential or live settings write**. The scoped encrypted state contains mailbox reservations, signature ownership journals and expected preference values needed to recover an interrupted apply. Older state JSON decodes with empty `mailbox_reservations`, `signature_restores` and `setting_guards`. This initial save acknowledges only operations that have already converged.
5. Apply against current native state under the same Auth session. After durable application and flush, save each successful acknowledgment in the scoped state. Rust provides `accept_setting`, `accept_mailbox` and `accept_signatures`. A signature limit or guard failure on one account leaves that account pending while independent mailbox, preference and signature changes commit.
6. Mark the new owner settled after each selected preference has either applied or acquired a durable blocked guard and the updated state has been saved. A crash before settlement leaves the owner unknown. Reconcile from the current local snapshot even when the user switches back. Logout retains this installation record.

#### IMAP restore and recovery

For each new cloud UUID, Rust returns a `MailboxReservation` in both `delta.state.mailbox_reservations` and the corresponding `MailboxDelta.reservation`. Its enclosing state supplies the verified project and user. The reservation contains the cloud UUID, a random installation-local 12-character hex ID, normalized password-mailbox configuration and observed revision. URI, account or credential data from the portal cannot nominate a local mailbox to adopt.

Verify the supplied app password against the reserved mail servers. Recheck the live accounts immediately before the keychain write. An empty ID and address slot permits creation at that exact reserved ID. An existing account can be recovered only when it is the sole claimant of the address and its ID, username, servers, transport and password authentication match the reservation. An unreserved same-address mailbox stays local. A retry can use a newer credential revision for the same configuration. After committing the settings, save the resulting `MailboxLink` and remove its reservation in the same scoped write. On Android use the reserved-ID engine installer for `mailbox.reservation != null`. Acknowledged rotations still use the linked local ID. Desktop reopens the live connection with the installed credential.

Before removing or signing out a local mailbox, persist an installation-wide removal marker for its exact native ID. Record the intent even when the row is already absent, offline or signed out of the workspace. Abort removal if the marker cannot be saved. A manual account added later at the same address receives its own ID.

Before reconciliation, apply the markers to the scoped state with `suppress_device_mailboxes(state, removed_local_ids)` (Kotlin `suppressDeviceMailboxes(state, removedLocalIds)`). Matching links become suppressed. Matching reservations become suppressed links for the same cloud UUID, so future syncs skip credential retrieval even when installation was interrupted before acknowledgment. Project the markers again onto newly planned reservations before saving the journal. Under the same native serialization used for mailbox removal, recheck just before credential installation, skip every suppressed change and persist the projected state. Desktop holds its mailbox mutation lock through the settings flush.

#### Preference conflicts

Persist `delta.state.setting_guards` alongside the mailbox reservations. Each guard holds the snapshot's expected value, the intended versioned value and a blocked flag. Check each preference against the current engine. On success acknowledge its version and remove its guard. If the check rejects a concurrent edit, mark that field blocked and save the scoped state. In Rust, call `state.reject_setting(key)`. Android updates the matching `SettingGuard.blocked` before saving. Rust can also recover a missed rejection after a process exit when the current local value differs from both values in the saved guard.

Automatic sync, **Sync now** and enrollment preserve blocked values locally and never publish them. The native `sync` reply contains `{summary, preferenceConflicts}`. The latter is a list of blocked portable field names in snake case. Only the visible **Use saved profile settings** control submits action `restorePreferences` with empty enrollments. Its native handler calls `resolve_workspace_settings(access_jwt, request, applied_profile)` or Kotlin `client.resolveWorkspaceSettings(accessJwt, request, appliedProfile)`. This runs reconciliation with permission to pull the latest workspace value for each previously blocked field. An absent remote field resolves to the pinned default at revision zero. Guard and acknowledge the resulting local changes normally. A second edit during explicit resolution leaves the field blocked.

A cloud unenrollment tombstones the cloud ID, removes its Vault credential, and suppresses matching local links. Existing local mail settings, passwords, and stored mail are left to local account controls. To remove an app password at the mail provider, use that provider's credential-management flow.

### Portable settings and signatures

Portable fields are theme, original view, remote images, dark email presentation, thread order, subject line layout, mark-as-read policy, undo-send seconds, reply quoting and reader text size. Apply only the selected keys. On first observation or a project/user switch, Rust restores each selected field from the target profile. For an absent cloud field the delta carries the pinned core default and revision zero. These defaults are applied only to the selected portable fields, through the same expected-value guards as saved cloud values. A local edit made while the request is in flight is preserved. After initial restore, concurrent changes are detected against the last acknowledged revision. An unchanged revision-zero default stays local. A later same-profile edit can create that cloud field with CAS revision zero. App-owned state such as recent searches, window geometry, system contacts, notification permissions, mail storage limits, and shortcuts stays outside these records.

Signature sets are versioned by canonical address. The sync plan maps the address to one current local account and maps cloud signature IDs to locally generated signature IDs, including the default. New remote signatures add to the account, and the initial restore keeps any existing local default. Identical preexisting signatures can satisfy a cloud entry without handing ownership of local content to that entry. An unchanged sync preserves that ownership bit. Cloud deletion leaves an unmanaged local signature in place, and the next sync keeps that detached signature local. On profile restore, the planner records preexisting unlinked signatures on opted-in accounts as local-only. A new signature created under the settled profile can sync. Concurrent local and remote edits to the same set surface a conflict. Account-shared signatures stay local. Signature opt-in is separate from uploading a mailbox credential. It also works for an OAuth account after native provider sign-in on the receiving device.

Before guarded application, save the whole scoped state including `signature_restores` (Kotlin `signatureRestores`). Each pending account retains its previous ownership links and the expected IDs and contents after application. A pending journal makes that account restore-only through profile switches, preference settlement and restarts. Recovery compares local IDs and contents against both sides of the interrupted write. A subsequent remote edit or deletion can still target an exact managed signature, while divergent local contents remain local.

Android passes each signature delta to `androidSyncApplySignatures`. Check the expected account ID, canonical address and current signature set, and apply the edits and default as a unit. For `SignatureEdit.Add`, check the reserved `localId` against all native signatures and install that exact ID. Return it in the managed link. After a successful durable account apply, call `state.accept_signatures(baseline)` in Rust or `acknowledgeDeviceSignatures(state, applied)` in Kotlin and save the updated state. Keep the journal intact for each account whose apply was skipped or failed.

## Google and Microsoft mail

Open **Add account** and choose the provider. The platform opens its authorization screen and the workspace links the resulting grant to the signed-in Nimbra profile. The mail broker stores the provider refresh grant encrypted on the server. On a second device, the native mail engine lists the linked mailboxes and requests short-lived access using its Nimbra session. Existing direct OAuth connections require a one-time link to the profile. The core retains its local credential flow for direct accounts. Calendar permissions use their own provider grants. [OAuth mailbox setup and native integration](../mail-oauth/README.md)

## Supabase setup and local verification

Apply `supabase/migrations/20261201000100_device_sync.sql` as the project's migration owner. Vault and the Auth roles must be available. The private tables hold mailbox metadata and a Vault UUID, setting values and revisions, or signature bundles. The authenticated RPCs derive every owner from Auth claims. Credential retrieval requires both mailbox ID and the exact observed revision. The migration removes direct access to private rows, the Vault view and Vault writes from API roles. Database owners and the trusted backend can decrypt credentials. Keep RPC parameters and responses out of request, statement, and audit logs, and retain the project-specific Vault key with backups. [Supabase Vault](https://supabase.com/docs/guides/database/vault)

Run the SQL fixture as a local database owner. It impersonates the HTTP roles and two synthetic users in a single transaction that rolls back after the assertions.

```sh
psql "$LOCAL_DATABASE_URL" -v ON_ERROR_STOP=1 < device-sync/tests/isolation.sql
```

The ignored Rust integration test uses synthetic accounts on a disposable, loopback Supabase project with email/password signup and email auto-confirm enabled. The tests cover two logins for one user, two-device CAS, isolated users, A/B/A ownership changes, recovery after an interrupted switch, sticky preference conflicts and explicit resolution, reserved-ID mailbox recovery before and after the settings write, offline removal of an unacknowledged installation, later credential rotation, unrelated same-address conflicts, and signature ownership across crashes before and after the local settings write. The test uses a mock local keyring and leaves its synthetic auth users in the disposable project.

```sh
NIMBRA_DEVICE_SYNC_URL=http://127.0.0.1:54321 \
NIMBRA_DEVICE_SYNC_PUBLIC_KEY="$LOCAL_SUPABASE_PUBLIC_KEY" \
cargo test --manifest-path device-sync/Cargo.toml --locked --features uniffi \
  --test local_supabase -- --ignored
```
