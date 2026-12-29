# sesync per-user installer for Windows. No administrator rights are needed.
#
#   powershell -ExecutionPolicy Bypass -File install.ps1               install
#   powershell -ExecutionPolicy Bypass -File install.ps1 -Uninstall    remove
#   powershell -ExecutionPolicy Bypass -File install.ps1 -NoService    install, no login start
#
# Writes only under the user profile and HKCU:
#   %LOCALAPPDATA%\Programs\sesync\bin   the three .exe files
#   %LOCALAPPDATA%\Programs\sesync\share hook files and MANIFEST.txt
#   HKCU\Software\Microsoft\Windows\CurrentVersion\Run   login start (sesync)
#   user PATH (HKCU\Environment)                          adds the bin folder
param(
  [switch]$Uninstall,
  [switch]$NoService
)
$ErrorActionPreference = "Stop"

$Root    = Split-Path -Parent $MyInvocation.MyCommand.Path
$Prefix  = Join-Path $env:LOCALAPPDATA "Programs\sesync"
$Bin     = Join-Path $Prefix "bin"
$Share   = Join-Path $Prefix "share"
$Manifest = Join-Path $Share "MANIFEST.txt"
$RunKey  = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
$EnvKey  = "HKCU:\Environment"

function Add-UserPath([string]$dir) {
  $current = (Get-ItemProperty -Path $EnvKey -Name Path -ErrorAction SilentlyContinue).Path
  if (-not $current) { $current = "" }
  $parts = $current -split ";" | Where-Object { $_ -ne "" }
  if ($parts -notcontains $dir) {
    $new = (@($parts) + $dir) -join ";"
    Set-ItemProperty -Path $EnvKey -Name Path -Value $new
  }
}

function Remove-UserPath([string]$dir) {
  $current = (Get-ItemProperty -Path $EnvKey -Name Path -ErrorAction SilentlyContinue).Path
  if (-not $current) { return }
  $parts = $current -split ";" | Where-Object { $_ -ne "" -and $_ -ne $dir }
  Set-ItemProperty -Path $EnvKey -Name Path -Value ($parts -join ";")
}

if ($Uninstall) {
  if (Test-Path $Manifest) {
    Get-Content $Manifest | Where-Object { $_ } | ForEach-Object {
      if (Test-Path $_) { Remove-Item -Force $_ }
    }
  }
  Remove-ItemProperty -Path $RunKey -Name "sesync" -ErrorAction SilentlyContinue
  Remove-UserPath $Bin
  if (Test-Path $Prefix) { Remove-Item -Recurse -Force $Prefix }
  Write-Host "removed sesync from $Prefix"
  exit 0
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
  throw "cargo is required (install Rust stable, per-user, from rustup.rs)"
}

Write-Host "== building"
foreach ($crate in "sesync-lock", "sesync-conv", "sesync") {
  cargo build --release --quiet --manifest-path (Join-Path $Root "$crate\Cargo.toml") --target-dir (Join-Path $Root "$crate\target")
  # PowerShell does not stop when a program fails, and an older build may still be there to install.
  if ($LASTEXITCODE -ne 0) { throw "building $crate failed; nothing was installed" }
}

New-Item -ItemType Directory -Force -Path $Bin, (Join-Path $Share "hooks") | Out-Null
$recorded = @()
function Install-File([string]$src, [string]$dst) {
  # A running .exe cannot be overwritten, but it can be renamed: the new file is copied beside it, the old one moved
  # aside, and the new one moved in (the old copy is removed when Windows lets go of it).
  $tmp = "$dst.new"
  Copy-Item -Force $src $tmp
  if (Test-Path $dst) { Move-Item -Force $dst "$dst.old" }
  Move-Item -Force $tmp $dst
  Remove-Item -Force "$dst.old" -ErrorAction SilentlyContinue
  $script:recorded += $dst
}

Write-Host "== installing to $Prefix"
Install-File (Join-Path $Root "sesync-lock\target\release\sesync-lock.exe")          (Join-Path $Bin "sesync-lock.exe")
Install-File (Join-Path $Root "sesync-conv\target\release\sesync-conv.exe")        (Join-Path $Bin "sesync-conv.exe")
Install-File (Join-Path $Root "sesync\target\release\sesync.exe") (Join-Path $Bin "sesync.exe")
Get-ChildItem (Join-Path $Root "hooks") -File | ForEach-Object {
  Install-File $_.FullName (Join-Path $Share "hooks\$($_.Name)")
}

Add-UserPath $Bin

if (-not $NoService) {
  # Login start through the per-user Run key. No scheduled task, no service, no admin.
  $cmd = "`"$(Join-Path $Bin 'sesync.exe')`" --watch"
  Set-ItemProperty -Path $RunKey -Name "sesync" -Value $cmd
  Write-Host "login start registered (HKCU Run)"
}

$recorded | Set-Content -Path $Manifest
Write-Host "== installed. Run: $(Join-Path $Bin 'sesync.exe') --once"
