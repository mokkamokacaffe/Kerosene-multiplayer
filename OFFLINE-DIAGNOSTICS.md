# Offline stutter diagnostics

This branch investigates continuous stuttering after character control begins. The diagnostic build replaces the lobby menu with seven mutually exclusive actions. It starts in **Control** every time. The normal build has no diagnostic menu.

## Build and restore

From an x64 Visual Studio Developer PowerShell with Rust installed, run

```powershell
$env:KM_USE_MSVC = '1'
cargo test --locked --features offline-diagnostics
cargo build --release --locked --lib --target x86_64-pc-windows-msvc --features offline-diagnostics
```

The build produces `target\x86_64-pc-windows-msvc\release\kerosene_multi.dll`. With the game closed, back up the original `Multi.asi` outside the mods folder and install the DLL as `Multi.asi` beside ViceHook. Keep one copy in the loader directory. Enable addons and Kerosene Multi in Kerosene's addon settings. To restore lobby functionality, close the game and put the backed-up plugin back. Keep the usual settings file.

The optional `KM_USE_MSVC=1` selects the Windows SDK and cl.exe from that developer shell. Leaving the variable unset retains the existing clang-cl build path. Omit `--features offline-diagnostics` to build the regular plugin.

## Reproduce

First compare a session without Multi against a session with the regular plugin loaded, multiplayer and its status line off. Then run this build in the same location. Open **Addons → Kerosene Multi**. Select one row and close the menu promptly. For each trial, spend 40 seconds in the foreground, evenly split between standing still, panning the camera, walking and sprinting. Keep your frame cap, graphics and other mods the same.

| Action | What runs |
|---|---|
| Control | Offline script, settings reload and status publication. |
| Pause script | The script yields to ViceHook without running gameplay work. File updates continue. |
| Skip player & world | Keeps the character handle for other measurements. Skips position, heading, health, death state, clock, weather and wanted level. |
| Skip appearance | Skips model and outfit capture. |
| Skip weapons & vehicles | Skips weapon polling and both local vehicle checks. |
| Pause file I/O | Stops Multi's periodic settings reload and status publication. ViceHook still logs summaries. |
| Pause both | Pauses script work and periodic file updates together. The plugin remains loaded and the script still yields. |

Start with Control, Pause script, Control. If pausing helps, compare each of the three read groups separately with Control. Otherwise compare Pause file I/O, Pause both and Control. Reselecting a row restarts the measurement. Repeat any improvement before drawing conclusions.

Control does not launch the networking, lobby-listing, voice or Discord workers. The regular addon UI, hotkeys and widgets are also absent. If Control is already smooth, record that difference and investigate these omitted paths before attributing a cause.

## Reading ViceHook.log

Filter for `MULTI DIAG`. Each selection starts a new numbered run. Two seconds are reserved for closing the menu. Ten-second summaries follow. Compare the later windows after movement stabilizes, ignoring loading, focus changes and menu interactions.

- `gaps`, `mean_us`, `max_us` and `over50ms` describe elapsed time between script callbacks. They include host scheduling. Use a frame-time trace to measure rendering.
- `work_us` gives the count, mean and maximum elapsed microseconds inside active script passes. Paused passes count as zero work samples.
- `player`, `appearance`, `equipment` and `files` each show timed invocation count, total and maximum microseconds. Player and equipment each cover two call sites. Appearance includes cached checks. Files measures attempts to reload settings and publish status on a separate thread. A cycle already in flight can finish after a switch.
- These measurements locate correlations. A long callback gap by itself cannot identify the responsible code. Compare repeated runs and report observed stutter separately.

Share only the diagnostic rows and a short account of the scene, versions and hardware. The rest of the game log can contain private data.
