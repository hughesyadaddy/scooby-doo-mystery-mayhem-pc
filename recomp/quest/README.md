# Quest 3 standalone (Meta Horizon OS)

Scooby-Doo! Mystery Mayhem VR as a native Quest 3 app (arm64-v8a APK), no PC or Steam Link needed.

- `Cargo.toml`: this package builds `../src/bin/game.rs` (the same game as game.exe) as the NativeActivity library
  `libscooby_mayhem.so`. The PC package (`../Cargo.toml`) is unchanged; the Android-only code is
  `../src/bin/game_android/mod.rs` (`#[cfg(target_os = "android")]`) plus the `android_main` entry in game.rs.
- OpenXR: `bevy_mod_openxr` 0.6 (Vulkan) loads the Khronos `libopenxr_loader.so` packed in the APK (questvr dist
  0.2.12, arm64-v8a), which talks to the headset's own runtime.
- App folder: `/sdcard/Android/data/com.duffhughes.mysterymayhemvr/files`: the disc image
  (`Scooby Doo Mystery Mayhem.ISO`, or the largest .iso/.bin/.img there), `ScoobyMM/` (settings.toml, saves, logs/game.log)
  and an optional `quest.env` (`KEY=VALUE` lines).
- Quest defaults: VR always on, eye scale 0.72 (2088x2234 per eye), 2x MSAA. Override in quest.env, e.g.
  `SCOOBY_VR_EYE_SCALE=0.85`, `SCOOBY_VR_MSAA=4`, `SCOOBY_VR_NO_PIPELINE=1`.

## Build (Tiny11)

    .\build-apk.ps1            # cargo build --release (aarch64-linux-android, NDK 29) + aapt2 + zipalign -P 16 + apksigner
    .\build-apk.ps1 -SkipBuild # repackage only

Output: `H:\vr-builds\mayhem-rust\dist\MysteryMayhemVR-Quest3.apk` (+ `.sha256`), signed with the Android debug key.
Needs: `rustup target add aarch64-linux-android`, Android SDK (build-tools 36.1, platform android-36, NDK 29), JDK (jar).

## Install

    .\Install-Quest3.ps1        # adb install -r + push the disc image from the NAS
    .\Install-Quest3.ps1 -Logs  # pull game.log

Then in the headset: Library > Unknown Sources > Scooby-Doo! Mystery Mayhem VR.
