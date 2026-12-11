<#
.SYNOPSIS
  Wave 0: US disc level-pack sweep (66 packs) with the WP-V1 runner (recomp/tests/all/v1_all_levels.rs).

.DESCRIPTION
  One process per pack (release test binary, V1_LEVEL / V1_FRAMES), the US disc read in place from the NAS
  (SCOOBY_ISO, never copied), no SCOOBY_UNTESTED_DISC. CPU only, but it still runs inside the questvr FIFO GPU
  lock, re-taken in holds of at most -HoldSec seconds (under 5 minutes) so other test lanes are never starved.
  Writes sweep.csv / sweep-summary.txt / one log per pack into -LogDir. Touches only the processes it starts.

.EXAMPLE
  powershell -NoProfile -File tools\sweep.ps1 -LogDir '\\lokey-nas\Games\Scooby_Doo_Mystery_Mayhem\VR_Tests\rust\wave0\sweep'
#>
param(
  [string]$LogDir = '',
  [int]$Frames = 600,
  [int]$HoldSec = 240,
  [int]$PerPackSec = 150,
  [string[]]$Levels = @()
)
$ErrorActionPreference = 'Stop'
$Root    = 'H:\vr-builds\mayhem-rust'
$Target  = "$Root\target"
$Iso     = '\\lokey-nas.lan\Game_Rips\PS2\Scooby-Doo! Mystery Mayhem (USA) (En,Fr).iso'
$GpuLock = 'H:\questvr-work\dist\questvr-0.2.9\tools\gpu-lock.ps1'
$Recomp  = Join-Path (Split-Path -Parent $PSScriptRoot) 'recomp'
if (-not $LogDir) { $LogDir = "$Root\logs\sweep-$(Get-Date -Format yyyyMMdd-HHmmss)" }
New-Item -ItemType Directory -Force $LogDir | Out-Null
if (-not $Levels) {
  $Levels = Get-Content (Join-Path $Recomp 'VERIFY.md') -Encoding UTF8 | Select-String '^\| \S+ ([A-Z0-9]+(/[A-Z0-9]+)?) \| ' | ForEach-Object { $_.Matches[0].Groups[1].Value }
}
# the release test binary (build it first: cargo test --release --test all --no-run)
$env:CARGO_TARGET_DIR = $Target
Remove-Item Env:RUSTC_WRAPPER, Env:SCOOBY_UNTESTED_DISC -ErrorAction SilentlyContinue
$exe = Get-ChildItem "$Target\release\deps\all-*.exe" | Sort-Object LastWriteTime -Descending | Select-Object -First 1
if (-not $exe) { throw "no release test binary in $Target\release\deps (cargo test --release --test all --no-run)" }
"sweep: $($Levels.Count) packs, $Frames frames, binary $($exe.Name), iso $Iso" | Tee-Object (Join-Path $LogDir 'sweep-summary.txt')

. $GpuLock
$rows = @(); $i = 0
while ($i -lt $Levels.Count) {
  $lk = Enter-QvrGpuLock -Who 'mayhem-rust wave0 US sweep'
  $hold = [Diagnostics.Stopwatch]::StartNew()
  try {
    while ($i -lt $Levels.Count -and $hold.Elapsed.TotalSeconds -lt ($HoldSec - $PerPackSec / 2)) {
      $lv = $Levels[$i]; $i++
      $log = Join-Path $LogDir ("{0}.log" -f ($lv -replace '/', '_'))
      $env:SCOOBY_ISO = $Iso; $env:V1_LEVEL = $lv; $env:V1_FRAMES = "$Frames"
      $t0 = Get-Date
      $p = Start-Process -FilePath $exe.FullName -ArgumentList @('--exact', 'v1_all_levels::v1_level', '--nocapture', '--test-threads=1') `
             -WorkingDirectory $Recomp -WindowStyle Hidden -PassThru -RedirectStandardOutput $log -RedirectStandardError "$log.err"
      $timedOut = -not $p.WaitForExit($PerPackSec * 1000)
      if ($timedOut) { Stop-Process -Id $p.Id -Force }
      $secs = [int]((Get-Date) - $t0).TotalSeconds
      $txt = (Get-Content $log, "$log.err" -Raw -ErrorAction SilentlyContinue) -join "`n"
      $m = [regex]::Match($txt, 'V1RESULT\|([^\r\n]*)')
      $f = if ($m.Success) { $m.Groups[1].Value.Split('|') } else { @($lv, 'no-result', '0', '', '', '', '', '', '') }
      $pass = $m.Success -and $f[1] -eq 'ok' -and [int]$f[2] -ge $Frames -and -not $f[3] -and -not $f[6] -and -not $timedOut
      $row = [pscustomobject]@{ level = $lv; result = $(if ($pass) { 'PASS' } else { 'FAIL' }); load = $f[1]; frames = $f[2]; nan = $f[3]; fall = $f[4]; stuck = $f[5]; panic = $f[6]; todo = $f[7]; secs = $secs; timeout = $timedOut; exit = $p.ExitCode }
      $rows += $row
      ("{0,-16} {1} load={2} frames={3} secs={4}{5}{6}" -f $lv, $row.result, $row.load, $row.frames, $secs, $(if ($row.panic) { " panic=$($row.panic)" }), $(if ($timedOut) { ' TIMEOUT' })) | Tee-Object (Join-Path $LogDir 'sweep-summary.txt') -Append
    }
  } finally { Exit-QvrGpuLock $lk; Remove-Item Env:V1_LEVEL, Env:V1_FRAMES, Env:SCOOBY_ISO -ErrorAction SilentlyContinue }
}
$rows | Export-Csv (Join-Path $LogDir 'sweep.csv') -NoTypeInformation
$np = ($rows | Where-Object result -eq 'PASS').Count
"sweep: $np / $($rows.Count) packs PASS (load ok, $Frames frames, no NaN / panic)" | Tee-Object (Join-Path $LogDir 'sweep-summary.txt') -Append
