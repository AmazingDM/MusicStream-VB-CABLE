# MusicStream user guide

[Home](../README.md) · [简体中文](usage.zh-CN.md)

## Share your first track

1. On Windows x64, install [VB-CABLE](https://vb-audio.com/Cable/). Restart if prompted. In Windows sound settings, look for **CABLE Input** under playback and **CABLE Output** under recording. Leave your normal speakers or headphones as the default playback device.
2. Download **MusicStream-1.0.0-win64.zip** from the [1.0.0 release](https://github.com/AmazingDM/MusicStream-VB-CABLE/releases/tag/v1.0.0). Extract it to a folder you can write to and run `MusicStream.exe`.
3. Start playing a track. Under **Source app**, select the player. Use the process ID to distinguish windows with the same app name. MusicStream captures the selected process and its children, so other tabs in the same browser may be audible.
4. Set **Output** to **CABLE Input**. Under **Mic**, select a physical microphone to include your voice or turn it off for music only. Leave **Monitor** off if you already hear the player.
5. In the chat app, choose **CABLE Output** as the microphone. Click **Start** in MusicStream. Run the chat app’s microphone test and listen for the track, then speak. Click **Stop** in MusicStream when you finish.

The two names describe opposite ends of one cable. MusicStream sends the mix into the playback end. Your chat app records it at the other end.

## Balance music and speech

Click a channel icon to mute it. Drag or scroll a slider to change its level, or double-click to reset to 100%. Click the percentage to enter 0–150, then press Enter to apply or Esc to cancel. Use headphones for monitoring. The monitor and main output must be different devices.

Expand **Mic activity** or open **Settings → Advanced**. With streaming stopped and a mic selected, click **Test mic**. It shows levels without playing or saving audio. Watch the meter in a quiet room, then speak at your normal volume. Set the threshold above the background level and below your voice. Start at −36 dBFS. If room noise triggers ducking, raise the threshold toward 0. If soft speech goes undetected, lower it toward −60.

When the mic crosses the threshold, music falls to 25% of its current level by default. You can select 50%, 10% or no reduction. Music recovers after a short pause. Muting the mic stops ducking. Changes affect the outgoing mix and monitor while leaving the player’s own volume alone.

## Settings and shortcuts

<img src="../.github/assets/settings-en.png" width="544" alt="Settings with source, output, mic, monitor, theme and language">

- **Settings** — Choose devices, theme, language and tray behavior. Settings are saved in `%LOCALAPPDATA%\MusicStream\settings.json`. Streaming stays off at launch.
- **Advanced** — Adjust ducking and peak protection. To change TeamSpeak music mode, quit TeamSpeak completely, toggle the mode, then reopen TeamSpeak. MusicStream backs up affected audio settings beside `settings.db` in `musicstream-tsmode.json`. Disable the mode with TeamSpeak closed to restore them.
- **About** — Check the installed version, open the project page or manage updates.

Use Tab and Shift+Tab to move focus. The tab bar is a single stop. Use Left and Right there to change tabs, or use the arrow keys on a slider to adjust it. Press Space or Enter to activate a control and Esc to return to the mixer.

## Sample rate

Start with 48 kHz. To select 96 kHz, stop streaming and mic testing, then click the rate in the footer. While active, click the rate to inspect conversions between capture, mixing and Windows shared formats.

Choose **No** to change only the mix, **Cancel** to keep existing settings or **Yes** to sync the listed Windows devices. Sync can briefly interrupt other audio. With standard VB-CABLE, saving Internal SR may require administrator approval. Check the live rate in the VB-CABLE control panel and restart Windows if needed. Switching back to 48 kHz changes only MusicStream. Restore any device settings separately.

## Updates

By default MusicStream checks GitHub at startup and every 24 hours. Mixing happens locally. Automatic downloads are off by default. In **Settings → About**, select **Check now** or change the automatic options. Downloading can continue while you stream. MusicStream checks the EXE’s size and SHA-256 and keeps it in memory until exit. Stop streaming and mic testing, then choose **Install and restart**. Your settings carry over.

## Troubleshooting

- **Player missing** — Start playback and wait for the list to refresh. If a player restarts, MusicStream waits for the same executable path. After a device disconnects, select an available device and start again.
- **You hear music but others hear silence** — Check the music meter and mute state. If the meter moves, check both cable endpoints, push-to-talk and voice detection. Try disabling noise suppression in your chat app if it filters out music.
- **Echo or doubled music** — Turn off monitoring and Windows “Listen to this device”. Never feed CABLE Output back into MusicStream’s mic.
- **Update fails** — Open the error details, check folder permissions and retry. You can also close the app and replace the EXE from the latest release ZIP.

## Build and diagnose

Use PowerShell 7, stable Rust for x64 MSVC, Visual Studio C++ tools and the Windows SDK. Run these commands from the repository root.

```powershell
. .\scripts\msvc.ps1
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
.\scripts\package.ps1
```

The ZIP in `dist` contains only `MusicStream.exe`. The diagnostic CLI is built separately.

```powershell
cargo run --locked -p ms-engine -- help --lang en-US
cargo run --locked -p ms-engine -- list-devices --json
cargo run --locked -p ms-engine -- list-apps --json
```

[Design notes in Chinese](decisions.md) · [Report an issue](https://github.com/AmazingDM/MusicStream-VB-CABLE/issues)
