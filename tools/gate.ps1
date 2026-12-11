<#
.SYNOPSIS
  Wave 0 shard gate for the Rust/Bevy PC + VR port (run before every push / PR).

.DESCRIPTION
  1. Enforces CARGO_TARGET_DIR=H:\vr-builds\mayhem-rust\target and RUSTC_WRAPPER= (no sccache on this PC:
     the variable is cleared and the repo's build.rustc-wrapper is overridden on the command line).
  2. Checks H: has more than -MinFreeGB free and H:\vr-builds\mayhem-rust stays under -MaxFootprintGB
     (before and after building).
  3. cargo check: default (--all-targets), --features vr, and the game / launcher binaries.
  4. Fast headless smoke (unless -SkipSmoke): builds game.exe (release, feature game), then runs a muted,
     hidden, headless LOADER boot on the US disc read in place from the NAS, holding the questvr FIFO GPU
     lock for under 5 minutes. No SCOOBY_UNTESTED_DISC: the US disc must boot as a supported release.
  Never starts SteamVR, never sends input, never touches other processes (only the PID it started).

.EXAMPLE
  powershell -NoProfile -File tools\gate.ps1
  powershell -NoProfile -File tools\gate.ps1 -SkipSmoke
  powershell -NoProfile -File tools\gate.ps1 -LogDir '\\lokey-nas\Games\Scooby_Doo_Mystery_Mayhem\VR_Tests\rust\wave0'
#>
param(
  [switch]$SkipSmoke,
  [int]$SmokeFrames = 600,
  [string]$LogDir = '',
  [double]$MinFreeGB = 15,
  [double]$MaxFootprintGB = 30
)
$ErrorActionPreference = 'Stop'
$Root     = 'H:\vr-builds\mayhem-rust'
$Target   = "$Root\target"
$Iso      = '\\lokey-nas.lan\Game_Rips\PS2\Scooby-Doo! Mystery Mayhem (USA) (En,Fr).iso'
$GpuLock  = 'H:\questvr-work\dist\questvr-0.2.9\tools\gpu-lock.ps1'
$Recomp   = Join-Path (Split-Path -Parent $PSScriptRoot) 'recomp'
$Stamp    = Get-Date -Format 'yyyyMMdd-HHmmss'
if (-not $LogDir) { $LogDir = "$Root\logs\gate-$Stamp" }
New-Item -ItemType Directory -Force $LogDir | Out-Null
$Summary = @()
function Note($s) { Write-Host $s; $script:Summary += $s }

# 1. environment
$env:CARGO_TARGET_DIR = $Target
Remove-Item Env:RUSTC_WRAPPER -ErrorAction SilentlyContinue        # = RUSTC_WRAPPER= (Windows has no empty env values)
Remove-Item Env:CARGO_BUILD_RUSTC_WRAPPER -ErrorAction SilentlyContinue
$Cargo = @('--config', "build.rustc-wrapper=''")                     # overrides recomp/.cargo/config.toml (sccache)
if ($env:CARGO_TARGET_DIR -ne $Target) { throw "CARGO_TARGET_DIR must be $Target" }
if ($Target -like '\\*' -or $Target -like 'N:*') { throw 'target/ must never be on the NAS' }

# 2. disk
function Check-Disk($when) {
  $free = [math]::Round((Get-PSDrive H).Free / 1GB, 1)
  $size = [math]::Round(((Get-ChildItem $Root -Recurse -Force -File -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum) / 1GB, 2)
  Note ("disk {0}: H: free {1} GB, {2} = {3} GB" -f $when, $free, $Root, $size)
  if ($free -le $MinFreeGB) { throw "H: has only $free GB free (need > $MinFreeGB GB)" }
  if ($size -ge $MaxFootprintGB) { throw "$Root is $size GB (limit $MaxFootprintGB GB): clean $Target" }
}
Check-Disk 'before'

# 3. cargo check
$checks = @(
  @{ n = 'check-default';  a = @('check', '--all-targets') },
  @{ n = 'check-vr';       a = @('check', '--features', 'vr') },
  @{ n = 'check-game';     a = @('check', '--all-targets', '--features', 'game,launcher') }
)
Push-Location $Recomp
try {
  foreach ($c in $checks) {
    $log = Join-Path $LogDir "$($c.n).log"
    $t0 = Get-Date
    & cargo @Cargo @($c.a) *> $log
    $ok = $LASTEXITCODE -eq 0
    $warn = (Select-String -Path $log -Pattern '^warning: ' -ErrorAction SilentlyContinue | Measure-Object).Count
    Note ("{0}: {1} ({2} s, {3} warning lines) -> {4}" -f $c.n, $(if ($ok) { 'PASS' } else { 'FAIL' }), [int]((Get-Date) - $t0).TotalSeconds, $warn, $log)
    if (-not $ok) { Get-Content $log -Tail 40; throw "$($c.n) failed" }
  }

  # 4. headless smoke under the GPU lock
  if (-not $SkipSmoke) {
    $log = Join-Path $LogDir 'build-game-release.log'
    & cargo @Cargo build --release --features game --bin game *> $log
    if ($LASTEXITCODE -ne 0) { Get-Content $log -Tail 40; throw 'release build of game.exe failed' }
    $exe = "$Target\release\game.exe"
    $out = Join-Path $LogDir 'smoke-loader'
    New-Item -ItemType Directory -Force "$out\shots", "$out\saves" | Out-Null
    . $GpuLock
    $lk = Enter-QvrGpuLock -Who 'mayhem-rust gate smoke'
    try {
      Remove-Item Env:SCOOBY_UNTESTED_DISC -ErrorAction SilentlyContinue
      $env:SCOOBY_MUTE = '1'; $env:GAME_SAVEDIR = "$out\saves"
      $a = @('LOADER', '--headless', '--frames', "$SmokeFrames", '--shots', "`"$out\shots`"", '--iso', "`"$Iso`"")
      $t0 = Get-Date
      $p = Start-Process -FilePath $exe -ArgumentList $a -WorkingDirectory $out -WindowStyle Hidden -PassThru `
             -RedirectStandardOutput "$out\stdout.txt" -RedirectStandardError "$out\stderr.txt"
      if (-not $p.WaitForExit(240000)) { Stop-Process -Id $p.Id -Force; Note "smoke: TIMEOUT (stopped our own pid $($p.Id))" }
      $secs = [int]((Get-Date) - $t0).TotalSeconds
    } finally { Exit-QvrGpuLock $lk; Remove-Item Env:SCOOBY_MUTE, Env:GAME_SAVEDIR -ErrorAction SilentlyContinue }
    $err = Get-Content "$out\stderr.txt" -Raw -ErrorAction SilentlyContinue
    $done = $err -match "$SmokeFrames frames done"
    $bad = $err -match 'UNSUPPORTED DISC|panicked|isn''t supported'
    $ok = ($p.ExitCode -eq 0) -and $done -and -not $bad
    Note ("smoke LOADER: {0} (exit {1}, {2} s, frames done {3}) -> {4}" -f $(if ($ok) { 'PASS' } else { 'FAIL' }), $p.ExitCode, $secs, $done, $out)
    if (-not $ok) { throw 'headless LOADER smoke failed' }
  }
} finally { Pop-Location }

Check-Disk 'after'
$Summary | Set-Content (Join-Path $LogDir 'gate-summary.txt')
Note "gate: PASS (logs in $LogDir)"
