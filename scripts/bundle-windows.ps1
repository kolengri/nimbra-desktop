# Build a Windows x64 MSIX and its App Installer metadata. Signing is a separate step.
[CmdletBinding()]
param(
    [ValidateNotNullOrEmpty()]
    [string] $Publisher = 'CN=Nimbra CI Preview',
    [ValidatePattern('^[A-Za-z0-9-]+/[A-Za-z0-9_.-]+$')]
    [string] $Repository = 'kolengri/nimbra-desktop',
    [string] $OutputDirectory = (Join-Path $PSScriptRoot '..' 'artifacts' 'windows'),
    [switch] $MetadataOnly
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$feedName = 'Nimbra-x64.appinstaller'
$target = 'x86_64-pc-windows-msvc'
$stage = $null
$oldFxcPath = $env:GPUI_FXC_PATH
$oldRustFlags = $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS

Push-Location $root
try {
    if ($MetadataOnly -or -not $IsWindows) {
        node scripts/release-engine.mjs verify
        if ($LASTEXITCODE -ne 0) { throw 'Release engine preflight failed.' }
        if (-not $MetadataOnly) {
            throw 'MSIX packaging requires Windows and the Windows SDK. Use -MetadataOnly to generate XML on another host.'
        }
        $metadataJson = cargo metadata --format-version 1 --locked --no-deps
    } else {
        $metadataJson = node scripts/release-engine.mjs metadata $target
    }
    if ($LASTEXITCODE -ne 0) { throw 'Release engine metadata failed.' }
    $metadata = $metadataJson | ConvertFrom-Json
    $output = (New-Item -ItemType Directory -Force -Path $OutputDirectory).FullName
    $stage = [IO.Directory]::CreateTempSubdirectory('nimbra-msix-').FullName
    $version = ($metadata.packages | Where-Object name -eq 'nimbra').version
    if ($version -notmatch '^\d{1,5}\.\d{1,5}\.\d{1,5}$' -or ($version.Split('.') | Where-Object { [int] $_ -gt 65535 })) {
        throw "Cargo version '$version' cannot be represented in this MSIX channel."
    }
    $packageVersion = "$version.0"
    $msixName = "Nimbra_${packageVersion}_x64.msix"
    $downloads = "https://github.com/$Repository/releases/download"

    $payload = (New-Item -ItemType Directory -Path (Join-Path $stage 'payload')).FullName
    $manifestPath = Join-Path $payload 'AppxManifest.xml'
    [xml] $manifest = Get-Content -Raw 'windows/AppxManifest.xml'
    $identity = $manifest.Package.Identity
    $identity.SetAttribute('Publisher', $Publisher)
    $identity.SetAttribute('Version', $packageVersion)
    $manifest.Save($manifestPath)

    $feedPath = Join-Path $stage $feedName
    [xml] $feed = Get-Content -Raw "windows/$feedName"
    $feed.AppInstaller.SetAttribute('Version', $packageVersion)
    $feed.AppInstaller.SetAttribute('Uri', "$downloads/windows-stable/$feedName")
    $mainPackage = $feed.AppInstaller.MainPackage
    foreach ($attribute in 'Name', 'Publisher', 'Version', 'ProcessorArchitecture') {
        $mainPackage.SetAttribute($attribute, $identity.GetAttribute($attribute))
    }
    $mainPackage.SetAttribute('Uri', "$downloads/v$version/$msixName")
    $feed.Save($feedPath)

    if ($MetadataOnly) {
        Copy-Item $manifestPath, $feedPath -Destination $output
        return
    }

    $sdk = Get-ChildItem (Join-Path ${env:ProgramFiles(x86)} 'Windows Kits' '10' 'bin') -Directory |
        Where-Object { $_.Name -match '^10\.\d+\.\d+\.\d+$' } |
        Sort-Object { [version] $_.Name } -Descending |
        ForEach-Object { Join-Path $_.FullName 'x64' } |
        Where-Object { (Test-Path (Join-Path $_ 'fxc.exe')) -and (Test-Path (Join-Path $_ 'makeappx.exe')) } |
        Select-Object -First 1
    if (-not $sdk) { throw 'Install an x64 Windows SDK with fxc.exe and MakeAppx.exe.' }
    if (-not $env:GPUI_FXC_PATH) { $env:GPUI_FXC_PATH = Join-Path $sdk 'fxc.exe' }
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = "$oldRustFlags -C target-feature=+crt-static".Trim()
    $exe = node scripts/release-engine.mjs build $target
    if ($LASTEXITCODE -ne 0) { throw 'Nimbra Windows release build failed.' }
    Copy-Item $exe (Join-Path $payload 'Nimbra.exe')
    Copy-Item 'LICENSE' $payload
    $licenses = (New-Item -ItemType Directory -Path (Join-Path $payload 'Licenses')).FullName
    Copy-Item 'assets/fonts/OFL-*.txt' $licenses
    Copy-Item 'third_party/gpui/LICENSE-APACHE' (Join-Path $licenses 'GPUI.txt')
    $core = Split-Path ($metadata.packages | Where-Object name -eq 'nimbra-core').manifest_path
    Copy-Item (Join-Path $core 'LICENSE') (Join-Path $licenses 'Nimbra-Core.txt')
    $openssl = Split-Path ($metadata.packages | Where-Object name -eq 'openssl-src').manifest_path
    Copy-Item (Join-Path $openssl 'openssl' 'LICENSE.txt') (Join-Path $licenses 'OpenSSL.txt')

    Add-Type -AssemblyName System.Drawing
    $assets = (New-Item -ItemType Directory -Path (Join-Path $payload 'Assets')).FullName
    $source = [Drawing.Image]::FromFile((Join-Path $root 'assets' 'app-icon.png'))
    try {
        foreach ($size in 44, 50, 150) {
            $logo = [Drawing.Bitmap]::new($source, $size, $size)
            try {
                $name = if ($size -eq 50) { 'StoreLogo.png' } else { "Square${size}x${size}Logo.png" }
                $logo.Save((Join-Path $assets $name), [Drawing.Imaging.ImageFormat]::Png)
            } finally {
                $logo.Dispose()
            }
        }
    } finally {
        $source.Dispose()
    }

    $msix = Join-Path $stage $msixName
    & (Join-Path $sdk 'makeappx.exe') pack /h SHA256 /d $payload /p $msix
    if ($LASTEXITCODE -ne 0) { throw 'MakeAppx failed.' }
    Copy-Item $msix, $feedPath -Destination $output
    Write-Output "Built unsigned $msixName and $feedName in $output."
} finally {
    Pop-Location
    $env:GPUI_FXC_PATH = $oldFxcPath
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = $oldRustFlags
    if ($stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
}
