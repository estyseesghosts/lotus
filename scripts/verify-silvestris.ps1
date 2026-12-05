<#
.SYNOPSIS
    Verifies that the build resolves the exact pinned Silvestris revision.

.DESCRIPTION
    Checks that both desktop dependencies use the pinned git revision, that
    Cargo.lock resolves that revision, that the checkout is present for offline
    builds, and that Lotus still shares Silvestris's GPUI and Rust pins.
    Exits with 1 when any check fails.
#>
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
if (Get-Variable -Name PSNativeCommandUseErrorActionPreference -ErrorAction SilentlyContinue) {
    $PSNativeCommandUseErrorActionPreference = $false
}
Import-Module (Join-Path $PSScriptRoot 'Pins.psm1') -Force

$root = Split-Path -Parent $PSScriptRoot
$pins = Read-Pins -Path (Join-Path $root 'config/pins.toml')
$revision = $pins['silvestris']['rev']
$repository = $pins['silvestris']['repository']
$expectedSource = 'git+{0}?rev={1}#{1}' -f $repository, $revision
$failures = 0

function Test-Pin {
    param(
        [string]$Name,
        [bool]$Ok,
        [string]$Detail
    )

    if ($Ok) {
        Write-Host ("PASS  {0}: {1}" -f $Name, $Detail) -ForegroundColor Green
    } else {
        Write-Host ("FAIL  {0}: {1}" -f $Name, $Detail) -ForegroundColor Red
        $script:failures++
    }
}

# 1. Both desktop dependency entries use the exact git revision, not a path.
$manifest = Get-Content -LiteralPath (Join-Path $root 'crates/desktop/Cargo.toml') -Raw
$entries = @([regex]::Matches($manifest, 'silvestris\s*=\s*\{[^}]*\}') | ForEach-Object { $_.Value })
Test-Pin -Name 'silvestris dependency entries' `
    -Ok ($entries.Count -eq 2 -and
        @($entries | Where-Object { $_ -notlike "*$repository*" -or $_ -notlike "*$revision*" -or $_ -like '*path =*' }).Count -eq 0) `
    -Detail ("expected two git entries at $revision, found $($entries.Count)")

# 2. Cargo.lock resolves the exact revision.
$lock = Get-Content -LiteralPath (Join-Path $root 'Cargo.lock') -Raw
Test-Pin -Name 'silvestris lock entry' -Ok ($lock.Contains($expectedSource)) `
    -Detail ("expected $expectedSource in Cargo.lock")

# 3. The source is present locally for offline builds and packaging.
$metadata = & cargo metadata --format-version 1 --offline --locked 2>$null | ConvertFrom-Json -AsHashtable
$framework = @($metadata.packages | Where-Object { $_.name -eq 'silvestris' -and $_.source -eq $expectedSource })
Test-Pin -Name 'silvestris source checkout' `
    -Ok ($framework.Count -eq 1 -and (Test-Path -LiteralPath $framework[0].manifest_path)) `
    -Detail ($(if ($framework.Count -eq 1) { $framework[0].manifest_path } else { 'not resolved' }))

# 3b. The session crate's GPUI-free model comes from the same pin, and its
# dependency graph contains no framework code.
$sessionManifest = Get-Content -LiteralPath (Join-Path $root 'crates/session/Cargo.toml') -Raw
$modelEntries = @([regex]::Matches($sessionManifest, 'silvestris-tiling-model\s*=\s*\{[^}]*\}') |
    ForEach-Object { $_.Value })
Test-Pin -Name 'session model dependency' `
    -Ok ($modelEntries.Count -eq 1 -and
        @($modelEntries | Where-Object { $_ -notlike "*$repository*" -or $_ -notlike "*$revision*" -or $_ -like '*path =*' }).Count -eq 0) `
    -Detail ("expected one git entry at $revision, found $($modelEntries.Count)")
$tree = & cargo tree -p lotus-session -e normal --offline --locked 2>$null
$treeModel = @($tree | Where-Object { $_ -match 'silvestris-tiling-model v' })
$treeGpui = @($tree | Where-Object { $_ -match 'gpui v' })
Test-Pin -Name 'session dependency graph' `
    -Ok ($treeModel.Count -eq 1 -and $treeGpui.Count -eq 0) `
    -Detail 'lotus-session depends on the model and not on GPUI'

# 4. The shared GPUI and toolchain pins are unchanged.
$checkout = Split-Path -Parent (Split-Path -Parent (Split-Path -Parent $framework[0].manifest_path))
$sourcePins = Read-Pins -Path (Join-Path $checkout 'config/pins.toml')
Test-Pin -Name 'gpui pin' -Ok ($sourcePins.gpui.rev -eq $pins.gpui.rev) `
    -Detail ("expected $($pins.gpui.rev), found $($sourcePins.gpui.rev)")
Test-Pin -Name 'rust pin' -Ok ($sourcePins.rust.channel -eq $pins.rust.channel) `
    -Detail ("expected $($pins.rust.channel), found $($sourcePins.rust.channel)")

if ($failures -gt 0) {
    Write-Host ''
    Write-Host "$failures pin check(s) failed." -ForegroundColor Red
    exit 1
}

Write-Host ''
Write-Host 'Silvestris and shared pins verified.' -ForegroundColor Green
exit 0
