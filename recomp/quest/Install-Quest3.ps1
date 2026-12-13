<#
Puts Scooby-Doo! Mystery Mayhem VR on a Quest 3 over adb (USB cable or wireless adb) as a standalone game.
Like Night of 100 Frights Q3, no disc image goes to the headset: the disc is extracted ONCE on this PC into loose
game files (levels, models, textures, voices, music, movies) and those are copied into the app's own folder
/sdcard/Android/data/com.duffhughes.mysterymayhemvr/files/data. After that the headset needs no PC, NAS or Steam Link.
  .\Install-Quest3.ps1                 # install / update the APK, extract the disc (first time) and push the game files
  .\Install-Quest3.ps1 -SkipData       # APK only (game files already on the headset)
  .\Install-Quest3.ps1 -Iso "D:\x.iso" # extract another copy of the disc
  .\Install-Quest3.ps1 -Logs           # pull ScoobyMM\logs from the headset into .\quest-logs
  .\Install-Quest3.ps1 -SkipApk -SkipData   # only (re)push the HD texture pack (files/hd_textures, picked up automatically)
  .\Install-Quest3.ps1 -SkipHd        # leave the HD texture pack out (the game then uses the original textures)
Needs: developer mode on the headset, "Allow USB debugging" accepted in the headset, exactly one adb device.
Only touches this app's package (adb install -r replaces it in place, keeping its saves); never stops other apps.
#>
param(
    [string]$Apk = (Join-Path $PSScriptRoot "MysteryMayhemVR-Quest3.apk"),
    [string]$Iso = "\\lokey-nas.lan\Game_Rips\PS2\Scooby-Doo! Mystery Mayhem (USA) (En,Fr).iso",
    [string]$DataCache = "H:\vr-builds\mayhem-quest-data\data",
    [switch]$SkipData,
    [switch]$SkipApk,
    [switch]$ForceData,
    [switch]$Logs,
    # HD texture pack (Night of 100 Frights recipe, recomp/src/engine/gfx/hd_textures.rs): <name>_<crc8>.png files, cached
    # on this PC next to the game files and pushed to files/hd_textures; delete that folder on the headset to go back
    [string]$HdTextures = "\\lokey-nas\Games\Scooby_Doo_Mystery_Mayhem\Quest_Scratch\hd-textures\hd",
    [string]$HdCache = "H:\vr-builds\mayhem-quest-data\hd_textures",
    [switch]$SkipHd,
    [string]$Serial = ""
)
$ErrorActionPreference = "Stop"
$pkg = "com.duffhughes.mysterymayhemvr"
$dir = "/sdcard/Android/data/$pkg/files"
$adb = (Get-Command adb -ErrorAction SilentlyContinue).Source
if (-not $adb) { $adb = "$env:LOCALAPPDATA\Android\Sdk\platform-tools\adb.exe" }
if (-not (Test-Path $adb)) { throw "adb not found (Android SDK platform-tools)" }
if (-not (Test-Path $Apk)) { $Apk = "H:\vr-builds\mayhem-rust\dist\MysteryMayhemVR-Quest3.apk" }

# 1. game files: extract the disc once (7-Zip reads ISO-9660), cached on this PC, never in git
if (-not $SkipData -and -not $Logs -and -not (Test-Path "$DataCache\SYSTEM.CNF")) {
    if (-not (Test-Path -LiteralPath $Iso)) { throw "Disc image not found: $Iso (pass -Iso <your Scooby-Doo! Mystery Mayhem .iso>)" }
    $7z = (Get-Command 7z -ErrorAction SilentlyContinue).Source
    if (-not $7z) { throw "7-Zip (7z) is needed once to extract the disc" }
    "Extracting the game files from the disc into $DataCache ..."
    $tmp = "$DataCache.tmp"
    & $7z x -y "-o$tmp" $Iso | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "7z failed ($LASTEXITCODE)" }
    if (-not (Test-Path "$tmp\SYSTEM.CNF") -or -not (Test-Path "$tmp\LEVEL")) { throw "that disc has no SYSTEM.CNF / LEVEL: not Scooby-Doo! Mystery Mayhem?" }
    Rename-Item $tmp (Split-Path $DataCache -Leaf)
}

$devs = & $adb devices | Select-Object -Skip 1 | Where-Object { $_ -match '\S' } | ForEach-Object { $p = $_ -split '\s+'; [pscustomobject]@{ Serial = $p[0]; State = $p[1] } }
if ($Serial) { $devs = $devs | Where-Object Serial -eq $Serial }
if (-not $devs) { throw "No headset over adb. Plug the Quest 3 in (or pair wireless adb), put it on and accept 'Allow USB debugging', then run this again." }
$un = $devs | Where-Object State -ne 'device'
if ($un) { throw "Headset $($un[0].Serial) is '$($un[0].State)': put it on and accept 'Allow USB debugging' (tick 'Always allow')." }
if (@($devs).Count -gt 1) { throw "More than one adb device: pass -Serial (one of: $(($devs.Serial) -join ', '))" }
$s = @($devs)[0].Serial
$model = (& $adb -s $s shell getprop ro.product.model).Trim()
"Headset: $model ($s)"

if ($Logs) {
    $out = Join-Path (Get-Location) "quest-logs"
    New-Item -ItemType Directory -Force $out | Out-Null
    & $adb -s $s pull "$dir/ScoobyMM/logs/." $out
    "Logs in $out"
    return
}

if (-not $SkipApk) {
    "Installing $Apk ($([math]::Round((Get-Item $Apk).Length / 1MB)) MB)..."
    & $adb -s $s install -r $Apk
    if ($LASTEXITCODE -ne 0) {
        throw "adb install failed. If it says INSTALL_FAILED_UPDATE_INCOMPATIBLE (a build signed with another key), uninstall the old one in the headset (Library > Unknown Sources) and run this again - that also deletes its saves."
    }
}

& $adb -s $s shell mkdir -p "$dir" | Out-Null
if (-not $SkipData) {
    $files = Get-ChildItem $DataCache -Recurse -File
    $stamp = "files=$($files.Count) bytes=$(($files | Measure-Object Length -Sum).Sum)"
    $have = (& $adb -s $s shell "cat '$dir/data/.mmvr-data' 2>/dev/null")
    if (-not $ForceData -and "$have".Trim() -eq $stamp) {
        "Game files already on the headset ($stamp)."
    } else {
        "Copying the game files to the headset ($stamp, a few minutes over USB)..."
        & $adb -s $s shell rm -rf "$dir/data"
        # adbd can't create folders inside Android/data on Quest (secure_mkdirs: Operation not permitted),
        # so stage the files in /sdcard/Download first and move them in with the shell user.
        $stage = '/sdcard/Download/mmvr-stage'
        & $adb -s $s shell rm -rf "$stage"
        & $adb -s $s shell mkdir -p "$stage"
        & $adb -s $s push "$DataCache" "$stage/"
        if ($LASTEXITCODE -ne 0) { throw "adb push failed" }
        & $adb -s $s shell "mv '$stage/data' '$dir/data' && chmod -R o+rX '$dir/data' && rm -rf '$stage'"
        if ($LASTEXITCODE -ne 0) { throw "moving the game files into place failed" }
        & $adb -s $s shell "echo '$stamp' > '$dir/data/.mmvr-data'"
        "Game files copied."
    }
}
if (-not $SkipHd) {
    if (Test-Path -LiteralPath $HdTextures) {
        New-Item -ItemType Directory -Force $HdCache | Out-Null
        robocopy $HdTextures $HdCache *.png /MIR /NFL /NDL /NJH /NJS /NP /R:2 /W:2 | Out-Null
        if ($LASTEXITCODE -ge 8) { throw "copying the HD textures from $HdTextures failed (robocopy $LASTEXITCODE)" }
    }
    $hd = @(Get-ChildItem $HdCache -Filter *.png -File -ErrorAction SilentlyContinue)
    if ($hd.Count -gt 0) {
        $hstamp = "files=$($hd.Count) bytes=$(($hd | Measure-Object Length -Sum).Sum)"
        $hhave = (& $adb -s $s shell "cat '$dir/hd_textures/.mmvr-hd' 2>/dev/null")
        if (-not $ForceData -and "$hhave".Trim() -eq $hstamp) {
            "HD textures already on the headset ($hstamp)."
        } else {
            "Copying the HD texture pack to the headset ($hstamp)..."
            $stage = '/sdcard/Download/mmvr-hd-stage'
            & $adb -s $s shell rm -rf "$stage" "$dir/hd_textures"
            & $adb -s $s shell mkdir -p "$stage"
            & $adb -s $s push "$HdCache" "$stage/"
            if ($LASTEXITCODE -ne 0) { throw "adb push of the HD textures failed" }
            $leaf = Split-Path $HdCache -Leaf
            & $adb -s $s shell "mv '$stage/$leaf' '$dir/hd_textures' && chmod -R o+rX '$dir/hd_textures' && rm -rf '$stage'"
            if ($LASTEXITCODE -ne 0) { throw "moving the HD textures into place failed" }
            & $adb -s $s shell "echo '$hstamp' > '$dir/hd_textures/.mmvr-hd'"
            "HD textures copied."
        }
    }
}
""
"Done. In the headset: Library > Unknown Sources > Scooby-Doo! Mystery Mayhem VR."
"Optional tuning: a quest.env file (KEY=VALUE lines, e.g. SCOOBY_VR_EYE_SCALE=0.8 or SCOOBY_VR_MSAA=4) in $dir"
"Logs: .\Install-Quest3.ps1 -Logs"
