# Restore Google and Microsoft mailboxes across devices

The Nimbra profile owns the mailbox links. Existing provider connections need one explicit cloud link per mailbox from **Account and calendars**. A new Nimbra login can then list those links and attach them to the native mail engine. Existing direct OAuth grants stay in their device keychain. The broker obtains its own grants through the provider's browser consent.

## Deployment inputs

Apply the mail migrations to the same Supabase project as the Nimbra profile. Existing deployments apply `supabase/migrations/20261201000500_mail_return.sql` before replacing the Edge functions. Configure these Edge secrets:

| Setting | Purpose |
| --- | --- |
| `MAIL_OAUTH_ENCRYPTION_KEY` | Base64url encoding of 32 random bytes, dedicated to mail OAuth |
| `MAIL_OAUTH_CALLBACK_URL` | `https://<project>.supabase.co/functions/v1/mail-oauth` |
| `MAIL_GOOGLE_CLIENT_ID` and `MAIL_GOOGLE_CLIENT_SECRET` | Google confidential web OAuth app |
| `MAIL_MICROSOFT_CLIENT_ID` and `MAIL_MICROSOFT_CLIENT_SECRET` | Entra confidential web OAuth app with Outlook account types enabled |
| `MAIL_OAUTH_PORTAL_ORIGINS` | For the bundled clients, set `https://nimbra-device.invalid,null`. Windows and Android use the HTTPS origin, and macOS uses the literal `null`. Append the exact origin of your hosted portal if you use one. |

Register the exact `/google` and `/microsoft` suffixes on the respective provider app. Enable the Gmail API and register the `https://www.googleapis.com/auth/gmail.modify` restricted scope plus `openid email profile`. The broker handles ordinary Gmail actions. Permanent deletion stays with the existing direct Google sign-in and its separate consent. Google verification and applicable restricted-scope assessment are production prerequisites. For Microsoft, grant delegated Exchange `IMAP.AccessAsUser.All` and `SMTP.Send`, Graph `User.Read` and `offline_access`. Mail is read and written using the existing Outlook IMAP/SMTP engine. Organizations may require admin consent or block authenticated SMTP.

For this project's ES256 sessions, deploy both `mail-api` and `mail-oauth` with `verify_jwt = false` at the gateway. `mail-api` verifies each application request with Supabase Auth `getUser(accessToken)` and checks that the Auth session still exists before it runs a caller-scoped action. The public provider callback sends a one-time receipt to the return target selected when consent began. The original signed-in portal supplies that receipt and its private proof to finish the link. Back up the dedicated encryption key through the project's secret management. Rotating it requires re-encryption or fresh provider consent. The client uses its existing public Supabase URL and publishable key.

```sh
supabase functions deploy mail-api --no-verify-jwt
supabase functions deploy mail-oauth --no-verify-jwt
```

- [Google Gmail OAuth scopes](https://developers.google.com/workspace/gmail/api/auth/scopes)
- [Microsoft Exchange OAuth scopes](https://learn.microsoft.com/en-us/exchange/client-developer/legacy-protocols/how-to-authenticate-an-imap-pop-smtp-application-by-using-oauth)
- [Supabase Edge Function configuration](https://supabase.com/docs/guides/functions/function-configuration)

## Portal and native contract

All `mail-api` requests are JSON POSTs with a Nimbra access bearer and the Supabase `apikey` header. The API derives the owner from Supabase Auth. Error bodies contain `{error:{code,message}}`.

| Action | Fields | Success |
| --- | --- | --- |
| `mailboxes.list` | None | `{user_id,mailboxes:[{id,provider,email,identity}],oauthAvailable:{google,microsoft}}` |
| `oauth.begin` | `provider` (`google` or `microsoft`), `proof` (client-generated 32 random bytes in unpadded base64url), optional `returnTo` | `{url}` |
| `oauth.finish` | Original `proof` and returned `receipt` | `{mailbox:{id,provider,email}}` |
| `mailboxes.disconnect` | `id` | `{ok:true}` |
| `mailboxes.access` | `id`, `audience` (`mail`, or `profile` for Microsoft Graph), optional `force` (boolean) | `{access_token,expires_at}` with Unix expiry in milliseconds |

Each grant has its own `id`. The opaque `identity` remains stable for the same provider account within one Nimbra profile. Desktop uses it to recognize a replacement grant for a native mailbox the user already reconnected on this device. Older brokers omit `identity` and support explicit reconnection.

The portal opens the returned consent URL in the external system browser. `returnTo: {kind:"app"}` selects `nimbrafork://oauth/complete` for the release build. Debug Android installations request `{kind:"app-debug"}` and receive `nimbrafork-debug://oauth/complete`. `returnTo: {kind:"loopback",port:43220}` selects `http://127.0.0.1:43220/nimbra/oauth/complete` after desktop starts its listener. Ports must be integers from 1024 through 65535. Both return URLs carry `resource=mail`, `provider`, and `attempt`, which matches the state of the authorization URL opened for this request. A successful return includes a `receipt`. A declined request includes `cancelled=1`. Clients ignore returns from earlier attempts. The grant stores only the validated port, with zero representing the release app and -1 the debug app URL. A grant begun without `returnTo` keeps the legacy confirmation page.

After sign-in, session renewal, link, or unlink, send the native bridge `{id,method:"mailSession",userId,accessToken}` with the signed-in Supabase session. Sign-out sends `userId:null` and `accessToken:null`. The method applies to both the foreground and background portal. Provider credential responses stay in native code and never cross the portal bridge. The broker checks that the verified JWT's Auth session still exists before granting access and locks the session when committing a new link. Disconnect deletes the provider grant from the broker. Previously issued access tokens can remain valid until provider expiry. Users can also remove Nimbra from the provider's connected-app settings.

Desktop calls `mail_oauth::BrokerSession` and constructs the existing Gmail and Outlook clients with a broker token source. For Android, apply `mail-oauth/prepare-core.sh apply "$core_dir"` to the pinned checkout before the existing `nimbra-ffi` builds and binding generation. The patch extends `libnimbra_ffi.so` and `uniffi.nimbra_ffi` with `BrokerMailbox`, `MailboxAccess` and `Engine.setBrokerMailboxes`. The host binding generator still uses `--features bindgen`. On the Android serial worker, list and verify the `user_id`, set the records and a `MailboxAccess` callback that uses current Nimbra auth state, and clear the records and callback on sign-out. Android routes the mail return URI to the original workspace authorization flow.

The patched core uses the same native listing, search, attachments, drafts, send and mailbox operations for these connections. Brokered connections use native polling and IMAP IDLE. They do not register provider tokens with the upstream push service. Only two providers are accepted. Exchange hosts come from core's Microsoft configuration. The edge service keeps refresh tokens encrypted and binds ciphertext to the owner, provider and mailbox identity. Provider responses are accepted only from fixed HTTPS origins with redirects disabled.

## Prepare and check the pinned core

Run `mail-oauth/prepare-core.sh desktop` before desktop Cargo commands. It prepares a checksummed directory source replacement from the pinned core revision. The lockfile retains the original Git source, and the same patch is checked before Android binds the engine. Preparation maintains a marked block in the active project Cargo config and preserves unrelated user settings. `scripts/local-core.sh on` prepares a patched snapshot of the sibling developer checkout, and `off` restores the pinned release. Both modes use the same checked desktop patch. [Developer workflow](../docs/development.md#working-on-the-engine)

```sh
deno test --allow-env supabase/functions/mail-api/broker_test.ts
cargo check --locked --all-targets
```
