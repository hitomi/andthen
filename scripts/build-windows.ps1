#Requires -Version 5.1
<#
.SYNOPSIS
Build the Rust desktop app and script worker for local testing on Windows.
.DESCRIPTION
Run from a Windows checkout with Rust (MSVC), Visual Studio C++ build tools
and a Windows SDK including rc.exe and fxc.exe. GPUI finds fxc in the SDK or
uses GPUI_FXC_PATH. No Swift compiler or additional Cargo tools are required.
The folder is for local testing only. It is not a Windows release.
.EXAMPLE
.\scripts\build-windows.ps1
.EXAMPLE
.\scripts\build-windows.ps1 -OutputDirectory 'D:\Test builds\AndThen'
#>
[CmdletBinding()]
param([string] $OutputDirectory)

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

if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
    throw 'Build this validation package on Windows with the Rust MSVC toolchain.'
}
$repo = Split-Path -Parent $PSScriptRoot
if ($OutputDirectory) {
    $OutputDirectory = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
} else {
    $stamp = Get-Date -Format 'yyyyMMdd-HHmmss-fff'
    $OutputDirectory = Join-Path $repo "dist/AndThen-Windows-Validation-$stamp"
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
    $job = '{"code":"return params.encode ? base64.encode(input + params.end) : input","text":"o","arguments":{"end":"k","encode":true}}'
    $result = $job | & $worker.FullName --andthen-script-worker
    if ($LASTEXITCODE -ne 0 -or ($result | ConvertFrom-Json).text -cne 'b2s=') {
        throw 'QuickJS worker failed its isolated Base64 check.'
    }

    # Stage next to the destination. Never merge a partial build into a
    # previous package or silently leave stale DLLs in the output.
    $parent = Split-Path -Parent $OutputDirectory
    $stage = Join-Path $parent ('.andthen-' + [Guid]::NewGuid().ToString('N'))
    [void][IO.Directory]::CreateDirectory($stage)
    try {
        Copy-Item -LiteralPath $desktop.FullName -Destination (Join-Path $stage 'AndThen.exe')
        Copy-Item -LiteralPath $worker.FullName -Destination $stage
        Copy-Item -LiteralPath 'LICENSE', 'crates/desktop/LICENSE-LUCIDE' -Destination $stage
        Write-DependencyNotices -Target $target -File (Join-Path $stage 'THIRD-PARTY-NOTICES.txt')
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
    } finally {
        if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse }
    }
    Write-Output "Windows validation folder: $OutputDirectory"
} finally {
    Pop-Location
    [Console]::OutputEncoding = $previousEncoding
}
