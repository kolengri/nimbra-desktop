# Connecting your mail

Nimbra works with Gmail and Google Workspace, Outlook.com and Microsoft 365, and any IMAP account. Add one from the welcome screen, or later from **Settings › Accounts**.

- [Gmail](#gmail)
- [Other providers](#other-providers)
- [Several accounts](#several-accounts)

## Gmail

In a workspace-enabled build, **Add account** opens the provider’s consent page through your Nimbra profile. The steps below configure direct Google sign-in for a local build.

An upgrade continues using its direct Google or Microsoft grant when the build has the original desktop registration. If it is missing, select the existing mailbox, click **Reconnect**, sign in to your Nimbra profile and choose that same provider address. Nimbra reopens the existing account ID and encrypted mail store, including its drafts. In a local-only build, install the native registration described below and restart Nimbra.

1. In Google Cloud Console, create a project, enable the Gmail API, and create an OAuth client of type "Desktop app". Keep the consent screen in Testing mode and add yourself as a test user.
2. Put the client in `~/.config/nimbra/oauth.env` (mode 600), never in the repo:

   ```sh
   NIMBRA_GOOGLE_CLIENT_ID=...
   NIMBRA_GOOGLE_CLIENT_SECRET=...
   ```

3. `cargo run`, then click **Connect Gmail**. Google opens in your browser.

Nimbra asks for the `gmail.modify` scope only. It covers reading, archiving, labelling and sending; it does not allow permanent deletion (the first permanent delete in Trash asks Google for that permission, and every one asks for confirmation). Nimbra sends only when you press Send. Signing in again takes only that same Google account: another one picked in the browser is refused before anything is saved.

Your Google profile photo comes from the People API (turn it on in your Cloud project), which tells your own photo from the letter Google draws.

### Account pictures

Each account shows a picture in the sidebar, the composer's From and Settings: the one you chose, else your provider's profile photo (Google's, or Microsoft's for Outlook and Microsoft 365), else the photo on your own card in Apple Contacts when it lists the account's address and [Apple Contacts](#apple-contacts) is on (read on this Mac; Gravatar is then not asked), else the Gravatar of your address while **Gravatar** is on in **Settings › Appearance › Profile Pictures**, else your initial. Click an account's picture in **Settings › Accounts** to choose one of your own: a PNG, JPEG, GIF or WebP of at most 1 MB for that account, kept encrypted on this Mac, sent nowhere, and kept when you clear the mail kept on this Mac. Hovering a chosen picture shows an × in place of the provider's badge, which removes it and shows the provider's again. A Microsoft account signed in before Nimbra asked for your profile shows its photo once you sign in to it again: **Sign in again** in its row opens Microsoft in your browser, from the main window.

Your own mail wears your account's picture: in Sent, Drafts and anything waiting to be sent, and on your own messages in a conversation. Mail that arrives with your address in its From shows it only when it passed DMARC, so a forged message from "you" never looks like yours. This uses what is already on this Mac: nothing is asked of the network for it.

## Other providers

**Add account** takes Google, or any address with a password (Zoho, iCloud, Fastmail, Yahoo, a company's own server). A Gmail or Google Workspace address can also be added this way with an [app password](https://myaccount.google.com/apppasswords), over IMAP and SMTP; Nimbra says so if Google wants one rather than your Google password. Yahoo and AOL take only an app password, never the account's own; when theirs is turned down, Nimbra says so, and its **How?** link opens [the steps for each provider](https://nimbra.me/help/app-passwords). Nimbra finds the servers from the address (or you type them), checks that both take the password, and keeps the password in the keychain. A custom domain hosted at Google, Microsoft or Zoho is recognised from its mail (MX) records.

Such an account's folders are its labels and archiving moves to its Archive folder. New mail arrives at once where the server can say so (IMAP IDLE), and only what changed is asked for (CONDSTORE).

Outlook.com, Hotmail and Microsoft 365 sign in with Microsoft in the browser (**Continue with Microsoft**). That needs `NIMBRA_MICROSOFT_CLIENT_ID` (an app registered with Microsoft) in `~/.config/nimbra/oauth.env`; the sign-in is kept in the keychain, and IMAP and SMTP use it (XOAUTH2).

## Apple Contacts

**Settings › Privacy & Security › Apple Contacts** is off until you turn it on. Turning it on asks macOS for permission to read your contacts, the first time only. While it is on, Nimbra uses their names, addresses and photos to suggest people as you write, to find them in search, and to show their photo on mail that passed DMARC; the photo on your own card becomes an account's picture when its provider has none. Contacts are read on this Mac and never sent anywhere; Nimbra never syncs contacts from Google, Microsoft or any other server. They are read again moments after Contacts changes, and when Nimbra comes to the front (every 15 minutes at most).

The row says how many contacts are kept, or what is wrong in a full sentence: if macOS was told no, **Open System Settings** goes to Privacy & Security › Contacts to allow it; if they could not be read, **Try Again** reads them again. What Nimbra keeps from your contacts is encrypted like your mail, and deleted when you turn the switch off, when you take the permission away in System Settings, when you choose **Clear mail kept on this Mac** in Privacy & Security, and when you sign out of your last account (the last two also turn the switch off).

## Several accounts

For a cloud-linked mailbox, **Remove** and mailbox **Sign out** apply to this device. Signing back in to the same Nimbra profile keeps the removed link hidden here. **Account and calendars › Unlink** asks for confirmation and removes the cloud link on every device. Linking the mailbox again after unlink creates a new link that devices can restore.

Switch from the Accounts list in the sidebar. Each account has its own sign-in in the keychain and its own encrypted store and key; Sign out removes only that account. With several accounts, **Settings › Composing › Send new messages from** picks the account a new message is written from on All inboxes and from links in other apps (the first account until you pick one); its profile is at the bottom of the sidebar. In a single account, a new message is from that account's own address. Drag an account by its handle in Settings › Accounts to change the order the sidebar and From list them in.

With two or more accounts the sidebar adds **All inboxes**: every account's inbox merged, newest first, loading further as you scroll. Every account is checked for new mail and notifies, snoozes and scheduled sends run for all of them, and the Dock badge counts them all. In All inboxes, actions and replies go to the message's own account; labels stay per account.
