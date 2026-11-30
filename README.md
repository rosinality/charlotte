# charlotte

One quick-access window for macOS, in Rust on GPUI (via gpui-kit, as liane).
The goal is to subsume Spotlight-style app launching and give outil, louise,
lisette and liane one place to be reached from.

```
cargo run --release              # runs in the background (no Dock icon, no menu bar)
cargo run --release -- --show    # ...and opens the panel right away
```

Press **⌘⇧Space** anywhere (`CHARLOTTE_HOTKEY="ctrl+alt+k" cargo run …` to change it)
to open the panel. Press it again to close it.

| Key | |
|---|---|
| type | filter apps and commands (English, Korean display name, or Spotlight's alternate names: "browser", 사파리) |
| ↑ ↓, ⌃P ⌃N | choose |
| ↩ / click | run |
| Esc, click elsewhere | close |

To quit, search for "Quit Charlotte".

## How it works

- **Panel:** a GPUI `WindowKind::PopUp` (an `NSPanel` at popup level on every Space).
  Opening it activates charlotte, as Spotlight does, because macOS gives the input method
  (Caps Lock 한/영 switching, Hangul composition) only to the active app. Esc or the hotkey
  gives focus back to the app you were in.
- **Sources** (`src/source.rs`): each answers a query with scored items; apps
  (`src/apps.rs`) and charlotte's own commands are the first two. Later sources plug in
  the same way: outil, lisette, louise, liane.
- **Apps:** every `.app` under `/Applications`, `/System/Applications`, the Safari cryptex,
  CoreServices/Applications and `~/Applications` (three folders deep, never inside a bundle).
  Names come from Spotlight metadata (`kMDItemDisplayName`, `kMDItemAlternateNames`).
- **Matching** (`src/matcher.rs`): nucleo fuzzy score plus a bonus when the query starts the
  name or one of its words; everything NFC.

## Log

`~/Library/Logs/charlotte/charlotte.log` records hotkey presses, the frontmost app before and
300 ms after opening, the time to first render, input changes and focus changes.

## Testing

`cargo test`. The settings below exercise the panel without taking your keyboard:

```
CHARLOTTE_QUIET=1 CHARLOTTE_HOTKEY=ctrl+alt+shift+f12 ./target/release/charlotte --bench-open
```

This opens and closes the panel six times and logs the time to first render.
