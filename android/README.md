# Nimbra for Android

The Android client uses native Android views and the same mail engine as desktop. Connect with an IMAP password or app password. Choose a provider folder, open messages as plain text, mark them read or unread, star them, and refresh. Compose or reply with plain text over SMTP. Refresh applies any queued flag changes and reads the provider's current state. The provider handles propagation to other mail clients. The app has no background mailbox refresh.

Use **Fill known server settings** for a supported provider or enter its IMAP and SMTP hosts, ports and security modes. Both logins must succeed over certificate-validated TLS or mandatory STARTTLS. Google and Microsoft OAuth mailboxes linked through **Account and calendars** use the native mail engine with short-lived broker access. Android displays mail bodies as plain text and lists attachment names.

Select **Google** or **Outlook** from the native account picker to open that provider in the workspace. After signing in to your Nimbra profile, approve the provider connection in your browser’s Custom Tab. Android accepts a receipt or cancellation only for the current browser authorization state and signed-in workspace. The return expires after ten minutes and can be consumed once. Release builds receive the `nimbrafork` scheme and debug builds receive `nimbrafork-debug`, so both can be installed together.

The mail engine stores downloaded mail encrypted. Its account passwords and database keys go through the Android Keystore and stay in the app’s no-backup directory. If SMTP delivery is unconfirmed, check Sent before trying again. The app never automatically retries an unconfirmed send.

**Account and calendars** opens the bundled device workspace. The native sync bridge shares enrolled IMAP profiles, portable preferences and account-owned signatures with the signed-in workspace. After the sync service verifies the profile and mailbox revision, enrollment checks the requested app password with both IMAP and SMTP before uploading it. A retry reuses the pending mailbox ID until the server link is acknowledged on this device. When restoring a mailbox, Android reserves its local ID and server configuration before installing credentials. An interrupted restore resumes against the same mailbox. **Remove mailbox from this device** records that local ID even when offline. Reconnecting or rotating the saved password leaves the mailbox removed. Android Keystore protects the per-profile baseline and the installation’s last settled project and user. Switching profiles or recovering an interrupted switch restores the target’s preferences. If an edit conflicts with the restore, the workspace lists the affected fields. Choose **Use saved profile settings** to apply their saved values. For a missing cloud preference, the device uses the core default until the user edits it. Use **Menu > Appearance** on the welcome screen or in a mailbox to choose System, Light or Dark. A saved workspace session reconciles the edit through the usual sync pass. The Android UI uses the restored theme, reader size, message order, subject layout, read timing, undo timing, quote preference and default signatures. HTML and remote-image preferences are preserved for other platforms. Android continues to display a plain-text reader.

With a saved workspace session, Nimbra checks the profile when the native mail UI opens and about every five minutes while it stays visible. The same workspace bridge owns session refresh whether the workspace is visible or hidden. A hidden pass requests only the profile data needed to reconcile mailboxes, preferences and signatures.

## Build and install

Use macOS or x86-64 Linux, JDK 21, Rust stable, Node.js 24 and the Android SDK. On Linux, install the OpenSSL headers (`libssl-dev` on Ubuntu) and build tools (`make` and Perl). Set `ANDROID_HOME` to the SDK root. The build obtains the pinned MIT-licensed v0.1.21 `nimbra-core` and `nimbra-ffi` revision from GitHub. It verifies the original checkout and applies the shared OAuth patch and Android sync extension to a separate checkout with the same lockfile. UniFFI generates Kotlin bindings for the mail engine and device sync libraries. The APK includes `arm64-v8a` and `x86_64`, with support for Android 8.0 and up.

From the repository root:

```sh
sdkmanager --install 'platforms;android-36' 'build-tools;36.0.0' 'ndk;28.2.13676358'
rustup target add aarch64-linux-android x86_64-linux-android
npm ci --prefix portal
android/gradlew -p android :app:lintDebug :app:assembleDebug
adb install -r android/app/build/outputs/apk/debug/app-debug.apk
```

Set `ANDROID_NDK_HOME` to use an isolated copy of the same NDK. The Gradle build runs `node portal/build.mjs` and packages `portal/dist` as local app assets. The workspace uses the public configuration in `portal/project.json`. Set both `NIMBRA_SUPABASE_URL` and `NIMBRA_SUPABASE_PUBLISHABLE_KEY` before building to override that project.

## Play-managed updates

Keep the Play package identifier `mail.nimbra.android` and enroll the app in [Play App Signing](https://support.google.com/googleplay/android-developer/answer/9842756). Set a `nimbraVersionCode` greater than the last uploaded build. Use a human-readable `nimbraVersionName` for that release.

```sh
android/gradlew -p android :app:bundleRelease -PnimbraVersionCode=2 -PnimbraVersionName=0.1.1
jarsigner -keystore "$NIMBRA_PLAY_UPLOAD_KEYSTORE" \
  android/app/build/outputs/bundle/release/app-release.aab "$NIMBRA_PLAY_UPLOAD_ALIAS"
jarsigner -verify -verbose -certs android/app/build/outputs/bundle/release/app-release.aab
```

Use your existing Play upload key and verify its certificate against Play Console. Upload the signed AAB to an authorized testing track and install through Play. Test the next greater version code as an update on the same device before promoting a release. Google Play delivers signed updates to installations from its own distribution channel, according to the device’s auto-update settings. Debug APKs use a local debug certificate and the separate package ID `mail.nimbra.android.debug`. [Play update requirements](https://support.google.com/googleplay/android-developer/answer/9859350).

CI checks lint and builds the debug APK and unsigned release AAB. Signing keys and Play publishing stay outside CI.
