# Local outfit profiling

This test build measures the local outfit reader on the game script thread. The normal multiplayer menu and workers stay active. No lobby or second player is needed for the first comparison.

## Build on Windows x64

Use the normal Windows toolchain or set `KM_USE_MSVC=1` in an x64 Visual Studio developer shell to use the installed MSVC compiler for the C++ reader.

```powershell
cargo test --locked --features appearance-profile
cargo build --locked --release --lib --target x86_64-pc-windows-msvc --features appearance-profile
```

Close the game, save the existing `Multi.asi` outside the mods directory and put the built `kerosene_multi.dll` there as `mods\Multi.asi`. Keep one copy in the loader directory. Keep settings unchanged between comparisons.

## First playtest

1. Leave **On** and **Status line** off. Walk and pan for 45 seconds with menus closed. Note any repeating hitch.
2. In **Addons → Kerosene Multi** choose **Profile outfit once** twice, about five seconds apart. Note any pause on each press. The first read can include initial support checks.
3. Change a visible garment, wait for it to load and repeat the two samples. Close the menu and repeat the first walk.
4. Compare only the `MULTI LOOK` lines in `ViceHook.log`. Keep the raw log private. Record whether stutter repeats between samples.

While disconnected each complete 10-second window should show `connected=0 automatic=0`. Manual samples run once per accepted request and do not feed the replicated outfit cache. The comparison tracks the model and synchronized clothing items since the last successful manual sample. A change outside that set may still give `same`. An unavailable outfit is inconclusive.

Timings are microseconds. `total_us` covers the local capture, with `model_us` for the model lookup, `resolve_us` for support and character resolution, `walk_us` for reading components and `pack_us` for preparing the outfit. The Windows permission checks in `query_us` are already included in `walk_us`. `queries` counts those calls and `reused` counts pages covered by earlier checks during this one walk. These measurements do not measure whole-frame time.

## Later multiplayer check

With a consenting player in a private lobby, verify the initial outfit, an outfit change, a character change and a leave/rejoin. Check that the other player sees fresh clothing and the disconnected windows return to zero automatic reads. Connected windows log the slowest automatic read. Manual sampling is unavailable during a session.

To return to the previous build, close the game and restore the saved `Multi.asi`. The profiling menu and timing output are absent from a normal build.
