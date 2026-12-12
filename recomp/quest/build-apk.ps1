<#
Quest 3 standalone APK for Scooby-Doo! Mystery Mayhem VR (arm64-v8a, NativeActivity, OpenXR).
  1. cargo build --release --target aarch64-linux-android (this folder's Cargo.toml: src/bin/game.rs as libscooby_mayhem.so)
  2. aapt2 link (AndroidManifest.xml, no resources / no Java), lib/arm64-v8a/{libscooby_mayhem.so, libopenxr_loader.so} stored
     uncompressed (extractNativeLibs=false), zipalign -P 16 (16 KB pages), apksigner (v2+v3), verify, SHA256.
Usage: .\build-apk.ps1 [-SkipBuild] [-Out H:\vr-builds\mayhem-rust\dist\MysteryMayhemVR-Quest3.apk] [-VersionCode N]
Never touches a device (Install-Quest3.ps1 does that) and never starts SteamVR.
#>
param(
    [switch]$SkipBuild,
    [string]$Out = "H:\vr-builds\mayhem-rust\dist\MysteryMayhemVR-Quest3.apk",
    [int]$VersionCode = 0,
    [string]$VersionName = "",
    [string]$Profile = "release",
    [string]$Keystore = "$env:USERPROFILE\.android\debug.keystore",
    [string]$KeyAlias = "androiddebugkey",
    [string]$KeyPass = "android",
    [string]$OpenXrLoader = "H:\questvr-work\dist\questvr-0.2.12\lib\arm64-v8a\libopenxr_loader.so"
)
$ErrorActionPreference = "Stop"
$here = $PSScriptRoot
if (-not $env:ANDROID_HOME) { $env:ANDROID_HOME = "$env:LOCALAPPDATA\Android\Sdk" }
$env:ANDROID_SDK_ROOT = $env:ANDROID_HOME
if (-not $env:ANDROID_NDK_HOME) { $env:ANDROID_NDK_HOME = (Get-ChildItem "$env:ANDROID_HOME\ndk" -Directory | Sort-Object Name | Select-Object -Last 1).FullName }
$env:ANDROID_NDK_ROOT = $env:ANDROID_NDK_HOME
$NB = "$env:ANDROID_NDK_HOME\toolchains\llvm\prebuilt\windows-x86_64\bin"
$BT = (Get-ChildItem "$env:ANDROID_HOME\build-tools" -Directory | Where-Object Name -notmatch 'rc' | Sort-Object Name | Select-Object -Last 1).FullName
$JAR = (Get-ChildItem "$env:ANDROID_HOME\platforms" -Directory | Sort-Object Name | Select-Object -Last 1).FullName + "\android.jar"
$env:CC_aarch64_linux_android = "$NB\aarch64-linux-android29-clang.cmd"
$env:CXX_aarch64_linux_android = "$NB\aarch64-linux-android29-clang++.cmd"
$env:AR_aarch64_linux_android = "$NB\llvm-ar.exe"
$env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = "$NB\aarch64-linux-android29-clang.cmd"
if (-not $env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = "H:\vr-builds\mayhem-rust\target" }

if (-not $SkipBuild) {
    Push-Location $here
    try {
        & cargo --config "build.rustc-wrapper=''" build --profile $Profile --target aarch64-linux-android
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
    } finally { Pop-Location }
}
$so = Join-Path $env:CARGO_TARGET_DIR "aarch64-linux-android\$Profile\libscooby_mayhem.so"
if (-not (Test-Path $so)) { throw "missing $so" }
if (-not (Test-Path $OpenXrLoader)) { throw "missing OpenXR loader $OpenXrLoader" }

if ($VersionCode -le 0) { $VersionCode = [int]((Get-Date).ToUniversalTime() - [datetime]'2026-01-01').TotalMinutes }
if (-not $VersionName) {
    $v = (Select-String "$here\Cargo.toml" -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
    $sha = (& git -C $here rev-parse --short HEAD 2>$null)
    $VersionName = "$v+$sha"
}

$stage = Join-Path $env:CARGO_TARGET_DIR "quest-apk"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force "$stage\lib\arm64-v8a" | Out-Null
& "$NB\llvm-strip.exe" --strip-unneeded -o "$stage\lib\arm64-v8a\libscooby_mayhem.so" $so
if ($LASTEXITCODE -ne 0) { throw "llvm-strip failed" }
Copy-Item $OpenXrLoader "$stage\lib\arm64-v8a\libopenxr_loader.so"

$unsigned = "$stage\unsigned.apk"; $aligned = "$stage\aligned.apk"
# launcher icon + banner (res/: mipmap-*/ic_launcher.png, drawable-xhdpi/app_banner.png; art from the real PS2 cover)
& "$BT\aapt2.exe" compile --dir "$here\res" -o "$stage\res.zip"
if ($LASTEXITCODE -ne 0) { throw "aapt2 compile failed" }
& "$BT\aapt2.exe" link -o $unsigned --manifest "$here\AndroidManifest.xml" -I $JAR -R "$stage\res.zip" --auto-add-overlay --min-sdk-version 29 --target-sdk-version 32 --version-code $VersionCode --version-name $VersionName
if ($LASTEXITCODE -ne 0) { throw "aapt2 link failed" }
# -0: stored (no compression), -M: no jar manifest; the .so files must be uncompressed for extractNativeLibs=false
& jar -u -0 -M -f $unsigned -C $stage lib
if ($LASTEXITCODE -ne 0) { throw "jar update failed" }
& "$BT\zipalign.exe" -f -P 16 4 $unsigned $aligned
if ($LASTEXITCODE -ne 0) { throw "zipalign failed" }
& "$BT\zipalign.exe" -c -P 16 4 $aligned | Out-Null
if ($LASTEXITCODE -ne 0) { throw "zipalign check failed" }
New-Item -ItemType Directory -Force (Split-Path $Out) | Out-Null
& "$BT\apksigner.bat" sign --ks $Keystore --ks-key-alias $KeyAlias --ks-pass "pass:$KeyPass" --key-pass "pass:$KeyPass" --min-sdk-version 29 --v2-signing-enabled true --v3-signing-enabled true --out $Out $aligned
if ($LASTEXITCODE -ne 0) { throw "apksigner sign failed" }
& "$BT\apksigner.bat" verify --verbose $Out
if ($LASTEXITCODE -ne 0) { throw "apksigner verify failed" }
& "$BT\aapt2.exe" dump badging $Out | Select-String "^(package|minSdkVersion|sdkVersion|targetSdkVersion|native-code|application-label|launchable-activity|uses-feature|uses-permission)"
Remove-Item -Force "$Out.idsig" -ErrorAction SilentlyContinue
$h = (Get-FileHash $Out -Algorithm SHA256).Hash
"$h  $(Split-Path $Out -Leaf)" | Set-Content -Encoding ascii "$Out.sha256"
"APK $Out  $((Get-Item $Out).Length) bytes  SHA256 $h  versionCode $VersionCode  versionName $VersionName"
