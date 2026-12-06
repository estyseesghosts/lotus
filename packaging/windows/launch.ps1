<# Portable desktop/MCP launcher.
   Configuration is resolved by the binaries (crates/session/src/host_resolve.rs): the
   data directory (-DataDir; `data_dir` in lotus.json beside this script; `data_dir` in
   %APPDATA%\LOTUS\lotus.json; else data/ beside this script), backend subdirectory,
   sessions storage and the bundled worker. host.json is created once by the first start
   and never rewritten. -SetDataDir writes the %APPDATA% file, so the choice survives
   extracting a new release. A relative `data_dir` resolves against the file that names it.
   Desktop: the window; open content from its sidebar or pass/drop a .3dsx.
   MCP: isolated headless MCP on stdio. WindowedMCP: stdio bridge to a shared window.
   SharedDesktop: open that same persistent host from the desktop. #>
[CmdletBinding()]
param(
    [ValidateSet('CITnLO', 'AZAHAR')][string]$Backend = 'CITnLO',
    [ValidateSet('Desktop', 'MCP', 'WindowedMCP', 'SharedDesktop')][string]$Mode = 'Desktop',
    [Parameter(Position = 0)][string]$Fixture,
    [string]$DataDir,
    [string]$SetDataDir,
    [switch]$ConfigureOnly
)
$ErrorActionPreference = 'Stop'
$utf8 = New-Object Text.UTF8Encoding($false)
# Relative paths resolve against the caller's location, not .NET's process directory.
function Get-FullPath([string]$path) { [IO.Path]::GetFullPath([IO.Path]::Combine((Get-Location).ProviderPath, $path)) }
$userConfig = if ($env:APPDATA) { Join-Path $env:APPDATA 'LOTUS/lotus.json' } else { $null }
if ($SetDataDir) {
    if (-not $userConfig) { throw 'APPDATA is not set; pass -DataDir instead' }
    [IO.Directory]::CreateDirectory((Split-Path $userConfig)) | Out-Null
    $SetDataDir = Get-FullPath $SetDataDir
    [IO.File]::WriteAllText($userConfig, (@{ data_dir = $SetDataDir } | ConvertTo-Json), $utf8)
    Write-Host "LOTUS data directory: $SetDataDir (saved in $userConfig)"
    return
}
$common = @('--backend', $Backend)
if ($DataDir) { $common += @('--data-dir', (Get-FullPath $DataDir)) }
if ($Fixture) {
    $content = (Resolve-Path -LiteralPath $Fixture).Path
    if ([IO.Path]::GetExtension($content) -ine '.3dsx') { throw 'Select a .3dsx homebrew file' }
    $common += @('--fixture', $content)
}
if ($ConfigureOnly) { $common += '--configure-only' }
$exit = switch ($Mode) {
    'MCP' { & (Join-Path $PSScriptRoot 'bin/lotus-mcp.exe') @common; $LASTEXITCODE }
    'WindowedMCP' { & (Join-Path $PSScriptRoot 'bin/lotus-desktop.exe') '--mcp' @common; $LASTEXITCODE }
    'SharedDesktop' { & (Join-Path $PSScriptRoot 'bin/lotus-desktop.exe') '--mcp-host' @common; $LASTEXITCODE }
    default { & (Join-Path $PSScriptRoot 'bin/lotus-desktop.exe') @common; $LASTEXITCODE }
}
exit $exit
