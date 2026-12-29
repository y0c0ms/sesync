# Installer lifecycle on Windows: fresh install, the commands a user runs, uninstall keeps
# state, and an update from an earlier release's package. Uses a throwaway LOCALAPPDATA so the real
# profile is never touched. No administrator rights needed.
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$Sandbox = Join-Path $env:RUNNER_TEMP ("hs-pkg-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $Sandbox | Out-Null
$oldLocal = $env:LOCALAPPDATA
$env:LOCALAPPDATA = $Sandbox
$Bin = Join-Path $Sandbox "Programs\sesync\bin"
$env:SESYNC_DIR = Join-Path $Sandbox "user-state"
$env:OMP_AGENT_DIR = Join-Path $Sandbox "omp"
$env:PI_AGENT_DIR = Join-Path $Sandbox "pi"
$env:CLAUDE_CONFIG_DIR = Join-Path $Sandbox "claude"
$env:OPENCODE_DB = Join-Path $Sandbox "none.db"
$env:SESYNC_CONV = Join-Path $Bin "sesync-conv.exe"

function Assert-Help {
  $exe = Join-Path $Bin "sesync.exe"
  $out = (& $exe --help) -join "`n"
  if ($LASTEXITCODE -ne 0) { throw "--help failed" }
  foreach ($word in @("view", "bridge", "machine", "team", "herdr")) {
    if ($out -notmatch "(?m)^\s+$word\s") { throw "--help does not name $word" }
  }
  & $exe --status | Out-Null
  if ($LASTEXITCODE -ne 0) { throw "--status failed" }
  $vout = (& $exe view --help) -join "`n"
  if ($LASTEXITCODE -ne 0 -or $vout -notmatch "sesync view") { throw "view --help failed" }
}

function Assert-State {
  if (-not (Test-Path (Join-Path $env:SESYNC_DIR "state.json"))) { throw "state.json was not kept" }
  if (-not (Test-Path (Join-Path $env:SESYNC_DIR "archive\one.hsar"))) { throw "archive was not kept" }
}

try {
  Write-Host "== fresh install"
  & (Join-Path $Root "install.ps1") -NoService
  foreach ($b in @("sesync-lock.exe", "sesync-conv.exe", "sesync.exe")) {
    if (-not (Test-Path (Join-Path $Bin $b))) { throw "missing $b" }
  }
  Write-Host "== binaries run: --help, --status, view --help"
  & (Join-Path $Bin "sesync-lock.exe") list | Out-Null
  New-Item -ItemType Directory -Force -Path (Join-Path $env:SESYNC_DIR "archive") | Out-Null
  Set-Content -Path (Join-Path $env:SESYNC_DIR "state.json") -Value '{"keep":"me"}'
  Set-Content -Path (Join-Path $env:SESYNC_DIR "archive\one.hsar") -Value "archive"
  Assert-Help
  Write-Host "== uninstall keeps state"
  & (Join-Path $Root "install.ps1") -Uninstall
  if (Test-Path (Join-Path $Sandbox "Programs\sesync")) { throw "install folder left behind" }
  Assert-State

  $from = if ($env:SESYNC_UPDATE_FROM) { $env:SESYNC_UPDATE_FROM } else { "v0.3.0" }
  Write-Host "== update from $from"
  $zip = Join-Path $Sandbox "sesync-$from-windows-x64.zip"
  try {
    Invoke-WebRequest -Uri "https://github.com/y0c0ms/sesync/releases/download/$from/sesync-$from-windows-x64.zip" -OutFile $zip -UseBasicParsing
  } catch {
    # The first release of a repository has none before it to update from.
    Write-Host "== no release $from to update from: update not tried"
    return
  }
  $v020 = Join-Path $Sandbox "v020"
  Expand-Archive -Path $zip -DestinationPath $v020 -Force
  $prefix = Join-Path $Sandbox "Programs\sesync"
  New-Item -ItemType Directory -Force -Path $prefix | Out-Null
  Copy-Item -Recurse -Force (Join-Path $v020 "bin") (Join-Path $prefix "bin")
  Copy-Item -Recurse -Force (Join-Path $v020 "share") (Join-Path $prefix "share")
  $oldHash = (Get-FileHash (Join-Path $Bin "sesync.exe")).Hash
  Set-Content -Path (Join-Path $env:SESYNC_DIR "state.json") -Value '{"keep":"me"}'
  & (Join-Path $Root "install.ps1") -NoService
  foreach ($b in @("sesync-lock.exe", "sesync-conv.exe", "sesync.exe")) {
    if (-not (Test-Path (Join-Path $Bin $b))) { throw "missing $b after update" }
  }
  if ((Get-FileHash (Join-Path $Bin "sesync.exe")).Hash -eq $oldHash) { throw "the update did not replace sesync.exe" }
  Assert-Help
  Assert-State
  Write-Host "== uninstall after update keeps state"
  & (Join-Path $Root "install.ps1") -Uninstall
  if (Test-Path (Join-Path $Sandbox "Programs\sesync")) { throw "install folder left behind after update" }
  Assert-State
  Write-Host "== install/run/uninstall/update passed"
} finally {
  $env:LOCALAPPDATA = $oldLocal
  Remove-Item -Recurse -Force $Sandbox -ErrorAction SilentlyContinue
}
