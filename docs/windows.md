# Nimbra on Windows

## Install and update

Use the x64 MSIX channel on Windows 11 with Microsoft App Installer and the Evergreen WebView2 Runtime. Download and open `Nimbra-x64.appinstaller` from the fork's Windows channel once it is published. App Installer verifies the package signature and checks for updates on launch after four hours and in the background. Installing the `.msix` directly does not register that feed. If WebView2 is missing, install Microsoft's [Evergreen Runtime](https://developer.microsoft.com/microsoft-edge/webview2/#download-section).

Nimbra keeps its settings, encrypted mail and browser cache under the current user's Local AppData, using the MSIX app's redirected profile when packaged. Account credentials and mail encryption keys use Windows Credential Manager. Attachments are saved to the Windows Downloads known folder, marked as downloaded and revealed in Explorer. Saving requires a filesystem that supports that download mark. Apple Contacts, Dock integration and Quick Look are macOS features.

## Build and test

Install Git for Windows, PowerShell 7.4 or newer, Node.js 24, stable Rust, Visual Studio 2022 Build Tools with **Desktop development with C++**, the Windows SDK (`fxc.exe` and `MakeAppx.exe`), and native Windows Perl such as Strawberry Perl. GPUI compiles the release Direct3D shaders with `fxc.exe`. The pinned core uses SQLCipher with a statically built OpenSSL provider on Windows.

In Git Bash at the repository root, run `scripts/gpui-patch.sh sync` and `mail-oauth/prepare-core.sh desktop`. In an x64 Visual Studio developer shell at the same root, run:

```powershell
npm ci --prefix portal --no-audit --no-fund
rustup target add x86_64-pc-windows-msvc
cargo test --locked --target x86_64-pc-windows-msvc
$env:NIMBRA_DEMO = '1'
cargo run --locked --target x86_64-pc-windows-msvc
```

Open a sample message in original formatting, open a compose window, and close the main window. This uses the bundled fonts and assets and exercises WebView2 without a mailbox. The Windows test suite also round-trips temporary settings and credentials and checks that the SQLCipher database is encrypted. The [Windows CI recipe](../.github/workflows/windows.yml) builds the package and starts and closes the unsigned release executable in demo mode.

Set OAuth environment variables from [Connecting your mail](accounts.md) for Google or Microsoft developer sign-in. For a distribution that supports legacy direct grants, set `$env:NIMBRA_DESKTOP_OAUTH_ENV` to the dedicated installed-app registration file before packaging. [Desktop registration inputs](releasing.md) IMAP with a password needs no OAuth registration.

## Prepare a signed release

Prepare the release source using `mail-oauth/prepare-core.sh package` in Git Bash. If the project is in local engine mode, use `scripts/local-core.sh off` first. Run the bundler in the same x64 developer shell, using the subject from the production code-signing certificate:

```powershell
npm ci --prefix portal --no-audit --no-fund
pwsh -File scripts/bundle-windows.ps1 -Publisher 'CN=Your signing certificate subject'
```

Cargo bundles the portal into the executable. To connect it to Supabase, set both `NIMBRA_SUPABASE_URL` and `NIMBRA_SUPABASE_PUBLISHABLE_KEY` in the build environment or as repository variables for Windows CI.

The script writes an unsigned `Nimbra_<version>.0_x64.msix` and `Nimbra-x64.appinstaller` to `artifacts/windows`. It takes the version from Cargo. `-MetadataOnly` generates the two XML files without building the package. `-Repository` defaults to `kolengri/nimbra-desktop`.

Keep the identity `Kolengri.Nimbra`, the certificate subject and the stable feed URL consistent across releases. Use a code-signing certificate trusted by destination devices. In an authorized signing environment, sign the MSIX with SHA-256 and a trusted RFC 3161 timestamp, then verify it before uploading. The example uses a certificate in the current user's store:

```powershell
signtool sign /sha1 <thumbprint> /fd SHA256 /tr <timestamp-url> /td SHA256 <package.msix>
signtool verify /pa /v <package.msix>
```

Publish the signed MSIX on the fork's `v<version>` release using the generated filename. Publish `Nimbra-x64.appinstaller` as the asset of the `windows-stable` channel release and replace that asset only after the referenced MSIX is available. The stable channel release needs to allow asset updates. Leave GitHub's Latest designation with the release carrying the macOS feed when publishing Windows-only assets. The [Microsoft App Installer documentation](https://learn.microsoft.com/en-us/windows/msix/app-installer/app-installer-file-overview) describes the GitHub release setup.

Before a production rollout, install through the feed on a clean Windows 11 profile, start and close Nimbra in demo mode, then validate an upgrade to a higher signed version. Check that the upgraded app opens with the settings from the previous version and the same package identity.
