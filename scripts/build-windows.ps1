#Requires -Version 5.1
<#
.SYNOPSIS
Build the Rust desktop app and script worker on Windows.
.DESCRIPTION
Run from a Windows checkout with Rust (MSVC), Visual Studio C++ build tools
and a Windows SDK including rc.exe and fxc.exe. GPUI finds fxc in the SDK or
uses GPUI_FXC_PATH. No Swift compiler or additional Cargo tools are required.
By default verify the worker and stage a local validation folder. Use -Package
to produce an unsigned x64 ZIP and SHA-256 checksum without running the binaries.
.EXAMPLE
.\scripts\build-windows.ps1
.EXAMPLE
.\scripts\build-windows.ps1 -OutputDirectory 'D:\Test builds\AndThen'
.EXAMPLE
.\scripts\build-windows.ps1 -Package -OutputDirectory 'D:\Release' -ReleaseTag v0.1.0-rc.4
#>
[CmdletBinding()]
param(
    [string] $OutputDirectory,
    [switch] $Package,
    [string] $ReleaseTag
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Write-DependencyNotices {
    param([string] $Target, [string] $File)
    # Include the platform-filtered locked workspace inventory (also includes
    # build tools). This is for validation and does not certify redistribution.
    $metadata = & cargo metadata --format-version 1 --locked --filter-platform $Target
    if ($LASTEXITCODE -ne 0) { throw 'Cargo could not resolve the locked Windows dependencies.' }
    $packages = ($metadata | ConvertFrom-Json).packages
    $text = [System.Text.StringBuilder]::new()
    foreach ($package in ($packages | Sort-Object name, version)) {
        if (!$package.source -and $package.name -ne 'accesskit_windows') { continue }
        $root = Split-Path -Parent $package.manifest_path
        [void]$text.AppendLine("===== $($package.name) $($package.version) - $($package.license) =====")
        $files = @(Get-ChildItem -LiteralPath $root -File | Where-Object {
            $_.Name -match '^(LICENSE|LICENCE|COPYING|NOTICE|UNLICENSE)([._-].*)?$'
        } | Sort-Object Name)
        if ($package.name -eq 'rquickjs-sys') {
            $files += Get-Item -LiteralPath (Join-Path $root 'quickjs/LICENSE')
        }
        if ($package.name -eq 'qrcodegen') {
            $source = [IO.File]::ReadAllText((Join-Path $root 'src/lib.rs'))
            $notice = [regex]::Match($source, '(?s)^/\*.*?\*/')
            if (!$notice.Success) { throw 'Missing qrcodegen license header.' }
            [void]$text.AppendLine($notice.Value)
        }
        foreach ($item in $files) {
            [void]$text.AppendLine([IO.File]::ReadAllText($item.FullName))
        }
        [void]$text.AppendLine()
    }
    [IO.File]::WriteAllText($File, $text.ToString(), [Text.UTF8Encoding]::new($false))
}

function Write-AndThenWindowsArchive {
    param([string] $Source, [string] $Destination, [string] $Tag)
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $name = if ($Tag) { "AndThen-$Tag-Windows-x86_64.zip" } else { 'AndThen-Windows-x86_64.zip' }
    $path = Join-Path $Destination $name
    [void][IO.Directory]::CreateDirectory($Destination)
    [IO.Compression.ZipFile]::CreateFromDirectory($Source, $path)
    $zip = [IO.Compression.ZipFile]::OpenRead($path)
    try {
        foreach ($file in 'AndThen.exe', 'andthen-worker.exe', 'LICENSE', 'LICENSE-LUCIDE', 'THIRD-PARTY-NOTICES.txt') {
            $entry = $zip.GetEntry($file)
            if (!$entry -or !$entry.Length) { throw "Missing or empty Windows package entry: $file" }
        }
    } finally {
        $zip.Dispose()
    }
    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText("$path.sha256", "$hash  $name`n", [Text.Encoding]::ASCII)
}

if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
    throw 'Build on Windows with the Rust MSVC toolchain.'
}
if ($ReleaseTag -and (!$Package -or $ReleaseTag -cnotmatch '\Av[0-9]+\.[0-9]+\.[0-9]+(-(alpha|beta|rc)\.[0-9]+)?\z')) {
    throw 'Supply a valid version tag with -Package or omit -ReleaseTag.'
}
$repo = Split-Path -Parent $PSScriptRoot
if ($OutputDirectory) {
    $OutputDirectory = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
} else {
    $stamp = Get-Date -Format 'yyyyMMdd-HHmmss-fff'
    $kind = if ($Package) { 'Package' } else { 'Validation' }
    $OutputDirectory = Join-Path $repo "dist/AndThen-Windows-$kind-$stamp"
}
if (Test-Path -LiteralPath $OutputDirectory) {
    throw "Choose a new output directory. Already exists: $OutputDirectory"
}

$previousEncoding = [Console]::OutputEncoding
Push-Location -LiteralPath $repo
try {
    # Native stdout from Cargo is UTF-8 even on localized Windows systems.
    [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
    $rustInfo = & rustc -vV
    if ($LASTEXITCODE -ne 0) { throw 'Unable to query rustc.' }
    $target = ($rustInfo | Where-Object { $_ -like 'host: *' }) -replace '^host: ', ''
    if (!$target -or $target -notmatch '^(x86_64|aarch64)-pc-windows-msvc$') {
        throw 'Select an x64 or ARM64 Rust MSVC toolchain for Windows.'
    }
    if ($Package -and $target -ne 'x86_64-pc-windows-msvc') {
        throw 'Use the x86_64-pc-windows-msvc toolchain for the Windows release ZIP.'
    }
    if ($env:GPUI_FXC_PATH -and !(Test-Path -LiteralPath $env:GPUI_FXC_PATH -PathType Leaf)) {
        throw 'GPUI_FXC_PATH must point to the Windows SDK fxc.exe compiler.'
    }
    # Specify the target explicitly so user Cargo defaults cannot silently
    # change either the platform or the paths we collect binaries from.
    $targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repo 'target' }
    & cargo build --locked --release --target $target --target-dir $targetDir -p andthen-desktop --bin windows
    if ($LASTEXITCODE -ne 0) { throw 'Windows desktop build failed.' }
    & cargo build --locked --release --target $target --target-dir $targetDir -p andthen-worker --bin andthen-worker
    if ($LASTEXITCODE -ne 0) {
        throw 'Windows build failed. Check the Cargo diagnostics, MSVC C++ tools and Windows SDK (rc.exe and fxc.exe).'
    }
    $bin = Join-Path $targetDir "$target/release"
    $desktop = Get-Item -LiteralPath (Join-Path $bin 'windows.exe')
    $worker = Get-Item -LiteralPath (Join-Path $bin 'andthen-worker.exe')
    if (!$Package) {
        $job = '{"code":"return params.encode ? base64.encode(input + params.end) : input","text":"o","arguments":{"end":"k","encode":true}}'
        $result = $job | & $worker.FullName --andthen-script-worker
        if ($LASTEXITCODE -ne 0 -or ($result | ConvertFrom-Json).text -cne 'b2s=') {
            throw 'QuickJS worker failed its isolated Base64 check.'
        }
    }

    # Stage next to the destination. Never merge a partial build into a
    # previous package or silently leave stale DLLs in the output.
    $parent = Split-Path -Parent $OutputDirectory
    $work = Join-Path $parent ('.andthen-' + [Guid]::NewGuid().ToString('N'))
    $stage = Join-Path $work 'app'
    [void][IO.Directory]::CreateDirectory($stage)
    try {
        Copy-Item -LiteralPath $desktop.FullName -Destination (Join-Path $stage 'AndThen.exe')
        Copy-Item -LiteralPath $worker.FullName -Destination $stage
        Copy-Item -LiteralPath 'LICENSE', 'crates/desktop/LICENSE-LUCIDE' -Destination $stage
        Write-DependencyNotices -Target $target -File (Join-Path $stage 'THIRD-PARTY-NOTICES.txt')
        if ($Package) {
            $release = Join-Path $work 'release'
            Write-AndThenWindowsArchive -Source $stage -Destination $release -Tag $ReleaseTag
            [IO.Directory]::Move($release, $OutputDirectory)
            Write-Output "Windows package folder: $OutputDirectory"
        } else {
            @'
AndThen for Windows - local validation only
Unsigned. Captures, imported PNGs and items you add from the clipboard persist
in %LOCALAPPDATA%\AndThen Content 5. Background clipboard history requires opt-in.
Run AndThen.exe for image import, clipboard, QR generation, PNG copy/save and pins.
Ctrl+Alt+Shift+A opens the capture overlay. Drag to select an area.
Full recording and some cross-application features remain under development.
Ctrl+Alt+Shift+V globally or Ctrl+Shift+Q in the app opens clipboard text as a QR
code or pins a clipboard image. Ctrl+Shift+V pastes text into the QR editor.
The QuickJS worker is a separate command-line helper, not a second UI.
The dependency inventory includes build tools and is not a release license audit.
'@ | Set-Content -LiteralPath (Join-Path $stage 'VALIDATION.txt') -Encoding UTF8
            [IO.Directory]::Move($stage, $OutputDirectory)
            Write-Output "Windows validation folder: $OutputDirectory"
        }
    } finally {
        if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force }
    }
} finally {
    Pop-Location
    [Console]::OutputEncoding = $previousEncoding
}
