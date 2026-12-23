#Requires -Version 7.4

<#
.SYNOPSIS
Builds the release programs of highwater for Linux, Windows and macOS on a Windows machine.

.DESCRIPTION
Writes one program per target and a SHA256SUMS file to dist\v<version>.
Linux and macOS are cross-compiled with zig. Nothing is uploaded, tagged or committed.

.PARAMETER Target
Targets to build. All of them by default.

.PARAMETER AllowDirty
Build even if the working tree has uncommitted changes.

.EXAMPLE
pwsh scripts\build.ps1

.EXAMPLE
.\scripts\build.ps1 -Target x86_64-pc-windows-msvc, x86_64-unknown-linux-gnu

Several targets need this form, inside a PowerShell session.
#>
[CmdletBinding()]
param(
    [ValidateSet('x86_64-unknown-linux-gnu', 'x86_64-pc-windows-msvc', 'aarch64-apple-darwin', 'x86_64-apple-darwin')]
    [string[]]$Target = @(
        'x86_64-unknown-linux-gnu', 'x86_64-pc-windows-msvc', 'aarch64-apple-darwin', 'x86_64-apple-darwin'
    ),
    [switch]$AllowDirty
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

# The oldest glibc that Rust supports, so that the program starts on old distributions too.
$glibc = '2.17'
$windowsTarget = 'x86_64-pc-windows-msvc'
$systemNames = @{
    'x86_64-unknown-linux-gnu' = 'Linux x64'
    'x86_64-pc-windows-msvc'   = 'Windows x64'
    'aarch64-apple-darwin'     = 'macOS Apple silicon'
    'x86_64-apple-darwin'      = 'macOS Intel'
}
$platforms = @{
    'x86_64-unknown-linux-gnu' = 'linux_x64'
    'x86_64-pc-windows-msvc'   = 'windows_x64'
    'aarch64-apple-darwin'     = 'macos_arm64'
    'x86_64-apple-darwin'      = 'macos_x64'
}

function Write-Step([string]$Text) { Write-Host "`n`u{25B6} $Text" -ForegroundColor Cyan }
function Write-Done([string]$Text) { Write-Host "  `u{2714} $Text" -ForegroundColor Green }
function Write-Note([string]$Text) { Write-Host "  `u{26A0} $Text" -ForegroundColor Yellow }

function Write-Banner([string]$Version, [string]$Detail) {
    Write-Host
    Write-Host "  `u{2501}`u{2501}`u{2501}`u{2501}`u{2501}`u{2501}`u{2501}`u{2501}`u{2501}`u{2501}`u{2501}`u{2501}`u{2501}`u{2501}`u{2501}`u{2501}" -ForegroundColor Yellow
    Write-Host "  `u{2581}`u{2582}`u{2583}`u{2585}" -ForegroundColor DarkBlue -NoNewline
    Write-Host "`u{2586}`u{2587}`u{2588}`u{2587}" -ForegroundColor Blue -NoNewline
    Write-Host "`u{2585}`u{2584}`u{2585}`u{2586}" -ForegroundColor Cyan -NoNewline
    Write-Host "`u{2587}`u{2585}`u{2583}`u{2581}" -ForegroundColor Blue -NoNewline
    Write-Host "   highwater $Version" -ForegroundColor White
    Write-Host "  $Detail" -ForegroundColor DarkGray
}

function Assert-Tools([bool]$NeedsZig) {
    $needed = [ordered]@{ cargo = 'https://rustup.rs'; rustup = 'https://rustup.rs'; git = 'https://git-scm.com' }
    if ($NeedsZig) {
        $needed['zig'] = 'scoop install zig, or https://ziglang.org/download/'
        $needed['cargo-zigbuild'] = 'cargo install --locked cargo-zigbuild'
    }
    $missing = @($needed.Keys | Where-Object { -not (Get-Command $_ -CommandType Application -ErrorAction Ignore) })
    if ($missing) {
        throw "missing tools:`n" + (($missing | ForEach-Object { "      $_  ->  $($needed[$_])" }) -join "`n")
    }
}

# Panic messages contain source paths, and those contain the user name on most machines.
function Get-PathFlags([string]$Root) {
    $metadata = cargo metadata --format-version 1 --locked | ConvertFrom-Json
    $crates = $metadata.packages.manifest_path | ForEach-Object { $_ -replace '([\\/]registry[\\/]src[\\/][^\\/]+).*', '$1' } |
        Where-Object { $_ -match 'registry[\\/]src' } | Select-Object -Unique
    @($crates | ForEach-Object { "--remap-path-prefix=$_=crates" }) +
    "--remap-path-prefix=$(rustc --print sysroot)=rust" +
    "--remap-path-prefix=$Root=highwater"
}

function Assert-NoUserName([string]$Program) {
    $content = [System.Text.Encoding]::Latin1.GetString([System.IO.File]::ReadAllBytes($Program))
    $user = [regex]::Escape([System.Environment]::UserName)
    if ($content -match "(?i)[\\/]$user[\\/]") { throw "$Program contains a path with your user name" }
}

function Invoke-Release {
    if (-not $IsWindows) { throw 'this script is for Windows; run scripts/build.sh on Linux and macOS' }
    $targets = @($Target | Select-Object -Unique)
    Assert-Tools ([bool]($targets | Where-Object { $_ -ne $windowsTarget }))

    $version = 'v' + ((cargo pkgid --package highwater) -split '[@#]')[-1]
    $commit = git rev-parse HEAD
    Write-Banner $version "commit $($commit.Substring(0, 7)) `u{00B7} $(rustc --version)"

    $changes = @(git status --porcelain)
    if ($changes) {
        if (-not $AllowDirty) {
            throw "the working tree has uncommitted changes. Commit them, or use -AllowDirty for a trial build"
        }
        Write-Host
        Write-Note 'Trial build: the working tree has uncommitted changes. Do not publish the result.'
    }

    $targetDir = Join-Path $root 'target'
    $dist = Join-Path $root 'dist' $version
    New-Item -ItemType Directory -Force $dist | Out-Null
    # Leftovers of an earlier build must not end up in this release.
    Get-ChildItem -LiteralPath $dist -File |
    Where-Object { $_.Name -match '^highwater_.+_(linux|windows|macos)_(x64|arm64)(\.exe)?$' -or $_.Name -eq 'SHA256SUMS' } |
    Remove-Item

    $pathFlags = (Get-PathFlags $root | ForEach-Object { "'$_'" }) -join ', '
    $installed = @(rustup target list --installed)
    foreach ($name in $targets | Where-Object { $_ -notin $installed }) {
        Write-Step "Install the Rust target $name"
        rustup target add $name
    }

    $results = @(foreach ($name in $targets) {
            Write-Step "[$([array]::IndexOf($targets, $name) + 1)/$($targets.Count)] $($systemNames[$name])  $name"
            $watch = [System.Diagnostics.Stopwatch]::StartNew()
            $common = '--release', '--locked', '--package', 'highwater', '--target-dir', $targetDir,
            '--config', "target.$name.rustflags = [$pathFlags]"
            # Out-Host keeps the output of cargo out of the results.
            if ($name -eq $windowsTarget) {
                cargo build @common --target $name | Out-Host
            }
            else {
                $zigTarget = $name -like '*-linux-gnu' ? "$name.$glibc" : $name
                cargo zigbuild @common --target $zigTarget | Out-Host
            }

            $extension = $name -eq $windowsTarget ? '.exe' : ''
            $program = Join-Path $targetDir $name 'release' "highwater$extension"
            Assert-NoUserName $program
            $check = 'not run'
            if ($name -eq $windowsTarget) {
                $reported = & $program --version
                if ($reported -ne "highwater $($version.Substring(1))") { throw "unexpected version: $reported" }
                $check = 'starts'
            }
            $file = Join-Path $dist "highwater_$($version.Substring(1))_$($platforms[$name])$extension"
            Copy-Item -LiteralPath $program -Destination $file
            Write-Done (Split-Path -Leaf $file)
            [pscustomobject]@{
                System = $systemNames[$name]
                File   = Split-Path -Leaf $file
                Size   = (Get-Item -LiteralPath $file).Length
                Hash   = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
                Check  = $check
                Time   = $watch.Elapsed
            }
        })

    # The format that sha256sum -c reads: line feeds only, no byte order mark.
    $sums = ($results | Sort-Object File | ForEach-Object { "$($_.Hash)  $($_.File)`n" }) -join ''
    [System.IO.File]::WriteAllText((Join-Path $dist 'SHA256SUMS'), $sums)

    Write-Step 'Summary'
    Write-Host ('  {0,-20} {1,9}  {2,6}  {3,-7}  {4}' -f 'System', 'Size', 'Time', 'Check', 'SHA-256') -ForegroundColor DarkGray
    foreach ($r in $results) {
        Write-Host ('  {0,-20}' -f $r.System) -ForegroundColor White -NoNewline
        Write-Host (' {0,5:N1} MiB  {1,6:m\:ss}  ' -f ($r.Size / 1MB), $r.Time) -NoNewline
        Write-Host ('{0,-7}' -f $r.Check) -ForegroundColor ($r.Check -eq 'starts' ? 'Green' : 'Yellow') -NoNewline
        Write-Host "  $($r.Hash)" -ForegroundColor DarkCyan
    }
    if ($results | Where-Object Check -EQ 'not run') {
        Write-Host
        Write-Note 'Programs marked "not run" were built here but never started. Try them on their own system.'
    }
    Write-Host "`n  Files: $dist" -ForegroundColor White
    if (-not $changes) {
        $quoted = $dist.Replace("'", "''")
        Write-Host "`n  Create a draft release on GitHub:" -ForegroundColor White
        Write-Host "  gh release create $version (Get-ChildItem -LiteralPath '$quoted').FullName --draft --target $commit --title 'highwater $version' --notes-file <notes.md>`n" -ForegroundColor Cyan
    }
}

$root = Split-Path -Parent $PSScriptRoot
Push-Location -LiteralPath $root
try {
    Invoke-Release
}
catch {
    Write-Host "`n  `u{2718} $($_.Exception.Message)`n" -ForegroundColor Red
    exit 1
}
finally {
    Pop-Location
}
