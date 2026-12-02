# Connecting the device workspace

The fork's default build connects to the dedicated Nimbra Supabase project in Frankfurt. Its URL and publishable client key are in `portal/project.json`. Supabase Auth handles the Nimbra login. Use a dedicated project for this workspace. The migrations install private mailbox tables, the Vault extension and restrictions on client access to Vault. Set up a fresh project or inspect those changes before applying them to an existing one.

## Configure another project

1. Enable email and password sign-in in Supabase Auth. For a personal installation, the project owner can provision a confirmed user in the dashboard. With the default email confirmation link, set the Auth Site URL to `https://PROJECT_REF.supabase.co/functions/v1/profile-confirmation`. Keep the confirmation screen open and follow the link in the email. Nimbra checks when you return and signs you in automatically. You may also open the link on another device. If the app was closed or the wait expired, sign in with your email and password. For public sign-ups, configure an SMTP sender. With custom SMTP, the template in `supabase/templates/confirmation.html` sends a confirmation link. Supabase's default mail service restricts delivery to project team members. [Supabase SMTP](https://supabase.com/docs/guides/auth/auth-smtp)
2. Link this checkout to the intended project and apply the migrations once. Check the project reference before applying them.
3. Configure the calendar provider registrations, credential-encryption key and CalDAV origins. Set both `CALENDAR_PORTAL_ORIGINS` and `MAIL_OAUTH_PORTAL_ORIGINS` to `https://nimbra-device.invalid,null` for the bundled clients. Windows and Android use `https://nimbra-device.invalid`. The macOS WebView sends the opaque origin `null`. If you also host the portal, append its exact HTTPS origin to both lists. Each API request still requires its owner's authenticated session. [Calendar setup](calendar.md)
4. Configure the [mail provider registrations and encryption key](../mail-oauth/README.md). Deploy both pairs of functions. The authenticated API verifies its caller with Supabase Auth. The browser callback validates the provider's authorization response.

```sh
supabase link --project-ref YOUR_PROJECT_REF
supabase db push
supabase functions deploy calendar-api
supabase functions deploy calendar-oauth
supabase functions deploy mail-api
supabase functions deploy mail-oauth
supabase functions deploy profile-confirmation
```

## Build the clients

Use Node.js 22 or newer and install the locked frontend dependencies at the root of the checkout. The compiled clients use the same project URL and publishable key. Only the publishable key belongs in a client build. Keep provider client secrets, the calendar encryption key and Supabase service-role credentials on the server.

```sh
npm ci --prefix portal
export NIMBRA_SUPABASE_URL=https://YOUR_PROJECT_REF.supabase.co
export NIMBRA_SUPABASE_PUBLISHABLE_KEY=sb_publishable_YOUR_KEY
```

Then run the [desktop build](development.md), [Windows packaging](windows.md) or [Android build](../android/README.md) with those variables set. For a local-mail-only build, set both fields of `portal/project.json` to empty strings and omit the environment overrides.

## Add a device

For a Google or Microsoft mailbox, select the provider under **Add account**. Sign in to your Nimbra profile if prompted. Approve access on the provider's page. The native app receives the one-time return and shows the linked mailbox. On your next device, sign in to the same Nimbra profile to restore it. The Android app uses a browser-managed tab and desktop uses the system browser.

Open **Settings → General → Account and calendars** on the desktop, or **Account and calendars** in the Android app. Sign in with your Nimbra profile. To enroll a password-based mailbox, first connect it in the local mail client. Choose **Add local accounts**, select the mailbox and enter the app password supplied by its provider. Another device signed in to the same profile can restore the connection without repeating that step. The workspace synchronizes upon sign-in and while the application is open. **Sync now** requests a fresh reconciliation. **Manage synced mailboxes** removes a selected IMAP app password from the shared profile. Devices that already connected to that mailbox can still access it. Revoke the app password at the mail provider to end that access.

Disconnecting sync closes this device's profile session. Mailboxes already added to the native client stay available until removed from the client. A provider can revoke mailbox or calendar access independently of the Nimbra session. [Device sync](device-sync.md) · [Privacy and security](privacy.md)

## Hosting and releases

A free Supabase project has room for a personal profile and its connection metadata. Mail content remains with the mail provider apart from the client's local cache. Supabase can pause free projects after a week without activity, so continuous background service has no availability guarantee on this tier. A paused project must resume before another device can restore its profile. [Free plan limits](https://supabase.com/pricing)

App updates follow the publisher's platform channel. macOS reads the fork's stable GitHub release manifest, Windows App Installer reads its signed package feed, and Android installations distributed through Google Play follow the user's Play auto-update settings. A local debug APK and an unsigned Windows package do not receive production-channel updates. [macOS release signing](releasing.md) · [Windows update channel](windows.md)
