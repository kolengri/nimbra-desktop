# Calendar portal

Nimbra displays a 14-day agenda for one selected calendar at a time. Android, Windows, macOS, and hosted browsers can use the same portal and Supabase account. Reads and changes go to the calendar provider. The portal refreshes the visible agenda every minute, when brought to the foreground, and after a write. Each device sees the provider’s current state when it refreshes. The server stores connections and short-lived authorization state. Event records stay with the providers.

## Set up the backend

Apply [the calendar migration](../supabase/migrations/20261201000200_calendar.sql) and [the OAuth return migration](../supabase/migrations/20261201000400_calendar_return.sql) to the target Supabase database before deploying `calendar-api` and `calendar-oauth`. The latter accepts provider callbacks before a Supabase session is available. The callback requires the gateway JWT check to be disabled. These commands also allow asymmetric signing keys for the API, which validates the JWT in its handler. Select the target project explicitly before deploying.

```sh
supabase functions deploy calendar-api --no-verify-jwt
supabase functions deploy calendar-oauth --no-verify-jwt
```

`calendar-api` calls Supabase Auth to validate the user JWT on every POST, including its read-only route. OAuth callbacks validate one-time state and can stage an encrypted authorization code. Only an authenticated user with the original tab’s proof and the one-time receipt can finish a grant. PKCE uses S256. Provider connections are scoped to that user, and the calendar tables grant database access only to the service role. [Supabase function authorization](https://supabase.com/docs/guides/functions/auth-headers)

Set these values in the Edge Functions environment.

| Setting | Value |
| --- | --- |
| `CALENDAR_ENCRYPTION_KEY` | Deployment-specific random 32-byte key encoded as Base64 or Base64url. Back it up alongside the database. Changing it requires migration of stored ciphertext or reconnection of existing grants. |
| `CALENDAR_PORTAL_ORIGINS` | Comma-separated exact browser origins. Include `https://nimbra-device.invalid` for the bundled Android portal and the HTTPS host for a hosted portal. Add the literal `null` if a verified embedded WebView sends an opaque origin. |
| `CALENDAR_OAUTH_CALLBACK_URL` | Fixed public HTTPS URL ending in `/functions/v1/calendar-oauth`. The function appends the provider path below. |
| `CALENDAR_GOOGLE_CLIENT_ID`, `CALENDAR_GOOGLE_CLIENT_SECRET` | Google OAuth web client after enabling Calendar API. Register the callback URL with `/google` appended. |
| `CALENDAR_MICROSOFT_CLIENT_ID`, `CALENDAR_MICROSOFT_CLIENT_SECRET` | Microsoft Entra web app with delegated access. Select work/school and personal accounts to support Microsoft 365 and Outlook.com. Register the callback URL with `/microsoft` appended. |
| `CALENDAR_CALDAV_ORIGINS` | Comma-separated exact HTTPS origins for operator-approved CalDAV servers. Leave empty to disable CalDAV. The canonical Apple origin `https://caldav.icloud.com` also enables Apple-managed iCloud shards. Use public hosts under trusted DNS and TLS administration. Exclude local services and hosts whose DNS is controlled by untrusted tenants. |

Use calendar-specific OAuth clients to keep these grants separate from mail consents. The Edge Functions use the platform-provided Supabase URL, publishable key, and service key. Their build uses pinned Deno npm dependencies. Google grants calendar event read/write, calendar-list read access, and identity for account labeling. Microsoft grants `Calendars.ReadWrite`, `User.Read` for account identity, and `offline_access`. Both store refresh tokens encrypted server-side. The database lease serializes refreshes of one account and prevents stale refreshes from overwriting a reconnected grant. Disconnect removes the stored credentials for all of the user’s devices. The user can also revoke access in the provider’s security settings. [Google calendar scopes](https://developers.google.com/workspace/calendar/api/auth), [Microsoft identity platform authorization code flow](https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-auth-code-flow)

Android sends `returnTo: { kind: "app" }` in release builds and `{ kind: "app-debug" }` in debug builds so both can be installed together. Desktop sends `returnTo: { kind: "loopback", port }` with `oauth.begin`. On approval, the callback redirects to the app or the fixed IPv4 loopback path with a one-time receipt and an `attempt` matching the state of the authorization URL. The original signed-in portal supplies that receipt with its original proof to `oauth.finish`. A declined grant returns `cancelled=1` for the stored native destination. Callers that omit `returnTo` receive the closeable text page with the confirmation code. The portal calls `await window.nimbraOpenExternal(url)` when the shell supplies it. Only Google and Microsoft authorization origins are supported. Provider access tokens and refresh tokens stay on the server. The callback page is uncached and uses a no-referrer policy. [Supabase response content restrictions](https://supabase.com/docs/guides/functions/limits)

## Connect and use CalDAV

Enter an app password, username and the CalDAV server, calendar-home, or calendar URL. For Nextcloud, use the primary private CalDAV address from Calendar settings and a device app password. For iCloud, use the Apple Account email, an Apple app-specific password, and `https://caldav.icloud.com` or the Apple shard URL for your account. [Nextcloud Calendar settings](https://docs.nextcloud.com/server/stable/user_manual/en/groupware/calendar.html), [Apple app-specific passwords](https://support.apple.com/en-us/102654)

Discovery uses `PROPFIND` to resolve the principal, calendar home, and collections. When the deployment allowlists `https://caldav.icloud.com` and the supplied URL is in the iCloud CalDAV family, discovery can follow up to three HTTPS redirects within that family. It retains the method and request body and accepts Apple shard hosts in the exact `p<digits>-caldav.icloud.com` format. Discovered calendar references retain their shard for event access. Event reads and writes reject redirects. Other CalDAV servers, including Nextcloud, require an exact configured origin and a final non-redirecting endpoint. The portal can show a credential-free destination on the allowlist for copying. HTTP URLs, userinfo, certificate overrides, queries and fragments are rejected. Calendar listings use bounded `calendar-query` REPORTs. Mutations use strong provider ETags with `If-Match` and creates use `If-None-Match: *`. [RFC 4791](https://www.rfc-editor.org/rfc/rfc4791)

## Event behavior

- View, create, update and delete single events on writable calendars. The editor supports title, location, timed events and all-day dates. All-day end dates are exclusive. Start and end adjustments use the device timezone, reject nonexistent local times, and use the earlier offset for an entered repeated hour. Unchanged times retain the exact provider instants. Time changes to Microsoft and CalDAV items write UTC instants. All-day dates stay as calendar dates.
- Recurrence is viewable and read-only. Google and Microsoft expand occurrences through their calendar APIs. CalDAV uses iCalendar recurrence and `VTIMEZONE` data with bounded local expansion. Floating or unresolved CalDAV times, range overrides and resources that exceed parsing or expansion limits can produce an incomplete-list warning. Meetings, provider-managed items and events without an editable version are read-only.
- Google IDs, Microsoft immutable IDs and CalDAV resource paths identify events within their selected calendars. Each CalDAV recurrence instance adds its original recurrence ID. Repeated creates in the same editor use a stable request UUID. Google maps it to the provider event ID, Graph sends it as `transactionId`, and CalDAV uses it as the resource path and UID.
- The API compares current event versions and uses provider conditional writes. Stale versions surface a conflict. Google and CalDAV document their precondition behavior. Microsoft Graph tests here cover immutable ID and ETag transmission against a fake. Validate both PATCH and DELETE against a stale ETag in the target Graph service before release. [Google Calendar version resources](https://developers.google.com/workspace/calendar/api/guides/version-resources), [Microsoft Graph immutable IDs](https://learn.microsoft.com/en-us/graph/outlook-immutable-id), [Microsoft Graph event](https://learn.microsoft.com/en-us/graph/api/resources/event?view=graph-rest-1.0)

## Portal and assistant integration

`mountCalendar(root, supabase)` accepts a DOM element and a logged-in Supabase JS v2 client. It is browser ESM with relative modules and no CDN dependencies. It can be bundled with the portal shell. The return value is a callable cleanup function with methods for trusted portal code.

```js
const calendar = mountCalendar(root, supabase);
const unsubscribe = calendar.subscribeSelection((selection) => {
  // The trusted shell forwards this to its local assistant bridge.
});
const selection = calendar.getSelection();

const outcome = await calendar.reviewProposal({
  action: "update",
  accountId: selection.accountId,
  calendarId: selection.calendarId,
  eventId,
  version,
  event: {
    title: "Project review",
    location: "Room 2",
    allDay: false,
    start: "2026-12-03T10:00:00.000Z",
    end: "2026-12-03T11:00:00.000Z",
  },
});

unsubscribe();
calendar();
```

The selection is `null` when no account is selected. Otherwise it includes `accountId`, `accountName`, `provider`, `calendarId`, `calendarName`, and `writable`. The calendar fields are null while loading or when the account has no calendar. The subscriber receives the current snapshot immediately and then receives each changed snapshot.

Proposal actions are `create`, `update`, and `delete`. Create accepts a complete event and an optional `requestId` UUID for retries. Update accepts a complete event, provider event ID and exact version from a read. Delete accepts the event ID and version. All actions require the currently selected account and writable calendar. The reviewer sees the exact proposed values and, for update/delete, the current event. A trusted Confirm click is required to send a write. The assistant passes a `beforeCommit` callback that rechecks its grant and proposal on that click. A rejected check closes the request without writing to the calendar. The original expected version is forwarded unchanged even if the event has changed by then. The Promise resolves to an object with `status` of `applied`, `dismissed`, `rejected`, or `failed`. Non-success results can include a machine-readable `code` and a user-facing `message`. The assistant bridge can stage and observe the review through the trusted shell.

MCP reads go through the trusted local or portal broker after local assistant pairing. POST JSON to `/functions/v1/calendar-api/read` with the signed-in user’s access token in the Authorization header and the project publishable key in `apikey`. Keep that session token inside the broker. The read route accepts the following actions and rejects mutations, OAuth, and credential changes.

| Action | Fields | Result |
| --- | --- | --- |
| `accounts.list` | None | `{ items: [{ id, provider, label }] }`. The presence of an account confirms that grant completion was stored. |
| `calendars.list` | `accountId` | `{ items: [{ id, name, writable }], warnings }`. Success confirms a provider read with the current grant. |
| `events.list` | `accountId`, `calendarId`, `range` | `{ items, warnings }`. Use the calendar ID returned by `calendars.list`. |
| `events.get` | `accountId`, `calendarId`, `eventId`, `range` for CalDAV recurring instances | `{ event }`. Read back a provider event before proposing an edit or to confirm its current state. |

`range` has `start` and `end` UTC ISO instants, plus `startDate` and `endDate` calendar date strings for all-day comparisons. The upper bounds are exclusive and the range is at most 92 days. An event contains `id`, `version`, `readOnly`, `title`, `location`, `allDay`, `start`, and `end`. The `readOnly` field contains an explanation when present. The broker should limit reads to the user-approved calendar and treat event text as untrusted data.

## Local verification

```sh
deno check --lock=supabase/functions/calendar-api/deno.lock supabase/functions/calendar-api/index.ts supabase/functions/calendar-oauth/index.ts
deno lint supabase/functions/calendar-api supabase/functions/calendar-oauth
deno test --allow-env --lock=supabase/functions/calendar-api/deno.lock supabase/functions/calendar-api/*_test.ts
npm --prefix portal run build
```

The fixture tests use fake Auth, PostgREST, OAuth and provider responses. Before using live accounts, verify real Google and Microsoft consent and refresh, iCloud and Nextcloud discovery and conditional writes, and the bundled portal on each target platform.
