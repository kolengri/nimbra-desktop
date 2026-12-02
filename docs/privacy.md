# Privacy and security

What Nimbra keeps, where it keeps it, what it sends, and to whom.

- [Your mail and your Mac](#your-mail-and-your-mac)
- [Telemetry](#telemetry)

## Connected devices, calendars and assistants

Signing in to the device workspace connects this installation to the Supabase project configured by its publisher. The project keeps the enrolled account configuration, portable preferences and signatures. An IMAP mailbox is enrolled when you select it and supply its app password. Supabase Vault encrypts this password at rest. The authenticated sync API can restore it over TLS to another device signed in to your profile. The operator of this service is trusted with the enrolled credentials.

Linking a Google or Microsoft mailbox gives the workspace a provider refresh grant. The server encrypts the grant and issues short-lived provider access tokens to the signed-in native mail client. Removing a linked mailbox from the profile stops further access-token issuance.

Connecting a calendar grants the service access to events at that provider. Calendar operations pass through that service. Calendar connection secrets are encrypted using the key configured for its server functions. Disconnecting workspace sync on this device keeps mailboxes already stored locally. Revoke a provider grant or app password at the provider to invalidate it there.

An assistant granted MCP access can receive the contents of the mail and calendar items its tools read. Its own service and data-retention policy then apply. [Desktop MCP access](mcp.md)

## Your mail and your Mac

- **Local mail accounts.** The desktop mail engine communicates directly with the configured provider and caches mail on this device.
- **Encrypted at rest.** Mailboxes, opened threads, counts, the offline queue and snoozes are kept in `~/Library/Application Support/Nimbra/store`. Each record is encrypted with ChaCha20-Poly1305 using a key kept only in the system keychain (`nimbra` / `store-key`); the files alone, or a backup of them, are unreadable. Search results are never stored. When an account's sign-in ends, that account's store and its key are deleted; a keychain that cannot be read deletes nothing.
- **Mail kept on this Mac.** **Settings › Privacy & Security › Mail on this Mac › Keep mail on this Mac for** sets how far back mail is kept (1 year by default, or 3 months up to Everything), filled in slowly in the background; older mail is deleted. **Clear mail kept on this Mac** deletes all of it, with the pictures and the address suggestions, and Apple Contacts data when that is on (which also turns it off). Your mail stays on the server.
- **Secrets in the Keychain.** Device-local mail credentials are stored in the system keychain. Enrolled account credentials also follow the device-sync policy above. OAuth client files stay in `~/.config/nimbra`, never in the repo.
- **Locked-down email.** Mail opens in its original formatting by default: its own HTML in a system web view with scripts off, navigation blocked, and remote scripts, frames, fonts and forms blocked by a content security policy; mail that tries to send you somewhere by itself (a meta refresh) is stopped. Only `http`, `https` and `mailto` links are clickable, and they open in your browser when you click them. `V` switches to the native reader view, which drops scripts, styles and forms.
- **Remote images.** Loading an image from the sender's server can tell them you opened the mail. Mail opens in its original formatting, which loads remote images by default, tracking pixels included; turn off **Settings › Reading › Load remote images** to hold them back, and **Load images** over an email then shows them for that conversation. In the reader view (`V`) they always wait until you click **Load images**, and images marked as 3 pixels or smaller (the usual tracking pixels) are never fetched there.
- **Profile pictures.** To find a sender's picture Nimbra asks the sources on in **Settings › Appearance › Profile Pictures**, in their order: Business Logos only for mail that passed DMARC, the others for any mail that did not fail it. **Business Logos** (on by default) asks the sender's domain for its BIMI logo. **Gravatar** (off until you turn it on) is sent a SHA-256 hash of the sender's address, which is easy to reverse for an address someone already knows or guesses, and sees your IP address, so it can learn who writes to you. **Website Icons** (off until you turn it on) asks the sender's company website for its icon, which shows that site your IP address. Each request goes over HTTPS to public addresses only, with size limits. Pictures and misses are kept encrypted like your mail, and **Settings › Privacy & Security › Clear mail kept on this Mac** deletes them.
- **Private picture requests.** In **Settings › Privacy & Security › Profile Pictures**, **Encrypted DNS** (on by default) looks picture sites and their logo records up at 1.1.1.1 over HTTPS, so your network's resolver and the sender's DNS server do not see them.
- **Apple Contacts.** **Apple Contacts** is off by default. If you turn it on in **Settings › Privacy & Security**, Nimbra asks macOS for permission to read your contacts, and uses their names, addresses and photos to suggest people as you write, to find them in search, and to show their photo. They are read on your Mac and never sent anywhere. A contact's photo is shown on mail unless it failed DMARC. What Nimbra keeps from your contacts is encrypted like your mail, and deleted when you turn the setting off, when you take the permission away, when you choose **Clear mail kept on this Mac** in Privacy & Security, and when you sign out of your last account. You can withdraw the permission at any time in System Settings › Privacy & Security › Contacts. Nimbra never syncs contacts from Google, Microsoft or any other server.
- **Your account's picture.** Nimbra asks your provider for your own profile photo (Google's People API; Microsoft Graph's `/me/photo`, with the `User.Read` permission alone). With **Gravatar** on, it also asks Gravatar for the picture of your own address when the provider has none, which sends Gravatar a hash of that address and your IP address. With **Apple Contacts** on, the photo on your own card is used when the provider has none, read on this Mac, and Gravatar is then not asked. A picture you choose in **Settings › Accounts** is read from the file you pick, kept encrypted with that account's mail, and never sent anywhere. Your picture shows on your own mail from what is on this Mac, with no request for it.
- **TLS everywhere.** IMAP and SMTP use rustls with certificates always checked.
- **Updates.** Downloaded builds look for a new version at `nimbra.me/releases/latest.json` a minute after opening and every six hours after that; that request carries nothing about you or your mail. A new version is downloaded from GitHub and only kept if its checksum matches, it is signed with Nimbra's Developer ID (Team 62TSR9B3L6) and notarized by Apple, and it is the version it says. Then the sidebar offers **Restart**, and it replaces the old app when Nimbra quits. Turn it off in **Settings › General › Update automatically**; builds you make yourself never update.
- **Telemetry: two anonymous counts, nothing else.** See [Telemetry](#telemetry) for exactly what is sent and how to turn it off.

## Telemetry

Nimbra has telemetry, and this is all of it. We count two things: how many Macs open Nimbra each day, and how many times a day it is opened. That's how we know whether anyone uses it.

**What is sent.** Each time an official build of Nimbra is launched, it sends this one event to [PostHog](https://posthog.com), hosted in the EU:

```json
{
  "api_key": "<Nimbra's PostHog project key: public, and can only send events>",
  "event": "app_opened",
  "distinct_id": "<random, new for every event>",
  "properties": {
    "first_today": true,
    "app_version": "0.1.0",
    "macos_version": "26",
    "$process_person_profile": false,
    "$geoip_disable": true
  }
}
```

- `first_today` is true on the first launch of the day on that Mac. Counting those gives daily users; counting every event gives opens. The day of the last launch is kept on your Mac in `~/Library/Application Support/Nimbra/last-opened`, and never sent.
- `distinct_id` is random and new every time, so two launches can't be linked to each other or to you.
- `$process_person_profile: false` tells PostHog to keep no profile, and `$geoip_disable: true` to skip working out where you are. The project is also set to discard IP addresses.

**What is never sent.** Your name, your addresses, your accounts or which providers you use, anything about your mail (senders, subjects, counts, labels), what you do in the app, crash data, or any ID that lasts beyond one event.

**When it isn't sent.** When you turn off **Settings › Privacy & Security › Anonymous usage counts**; in debug builds and test runs; in builds made without `NIMBRA_POSTHOG_KEY`, which includes any build you make yourself; and whenever you're offline (that launch just isn't counted).

**Check it yourself.** [`src/usage.rs`](../src/usage.rs) is the whole thing, and a test there fails if the event ever carries anything more.
