# charlotte

One quick-access window for macOS, in Rust on GPUI (via gpui-kit, as liane).
The goal is to subsume Spotlight-style app launching and give outil, louise,
lisette and liane one place to be reached from.

```
scripts/bundle.sh --install   # build dist/Charlotte.app, copy it to ~/Applications, launch it
cargo run --release           # bare binary: no selection reading (macOS gives it the terminal's Accessibility)
```

Quit outil first: charlotte takes over its hotkeys.

| Hotkey | |
|---|---|
| **⌘⇧Space** | search apps and commands |
| **⌥Space** | Translate the selection |
| **⌥⇧Space** | check the selection's grammar |
| **⌃⌥A** | selection actions: what can be done with the selected text (its modes, Open Link, Search the Web) |

Pressing the same hotkey again closes the panel. A mode's hotkey while the panel is open switches to that mode.

**Search:** type to filter apps, commands and saved results. With an empty field, it lists what you use most;
matches you open often and recently rank higher. You can type English, the Korean display name, or Spotlight's alternate names ("browser", 사파리). ↑ ↓ (or ⌃P ⌃N) choose, ↩ runs, and Esc or a click elsewhere closes. Choosing "Translate" or "Grammar" opens that mode with an empty field to type or paste into. To quit, search for "Quit Charlotte".

**Modes** (outil's Translate and Grammar):

| Key | |
|---|---|
| ⌘↩ | run (again, even when a saved result was shown) |
| ⌘1 … ⌘5 | switch mode on the same text |
| ⌘⇧C | copy the result and close |
| ⌘⇧↩ | replace the selection in the app it came from |
| Esc | close (from a hotkey) or back to search |

Grammar results show as a word diff. Finished results are saved to
`~/Library/Application Support/charlotte/history.json`; outil's history is imported on first run. Selecting
text that already has a saved result in that mode shows the saved result.

**Settings** (search "Settings", or ⌘, in the panel) and **History** (search "History", or ⌘Y) open in their own windows. ⌘W or Esc closes them.

- **Settings** pages: General (hotkeys, open at login, save results), Appearance, Languages, Modes (add, remove, edit
  title, hotkey, model, effort, task, diff, icon, instructions) and API Keys (saved to the Keychain, never shown again).
  Changes apply as you make them, without a restart:
  - **At once:** appearance, hotkeys (applied on ↩ or when you leave the field), modes in search, saving results.
  - **Next request:** languages, models and instructions.
  - **Next time the panel opens:** opacity and blur.

  Edits to `config.toml` by hand are picked up within a couple of seconds. Charlotte saves the whole file, so
  comments in it are not kept. If the file doesn't parse, nothing is saved over it until it does.
- **History**: filter by text and by mode, and see a result in full. You can Copy Result, Copy Text, Delete (⌘⌫) or Clear All
  (click twice). It updates as new results arrive.

**Commands** in search: the modes, Settings, History, Use Dark / Light Appearance, Follow System Appearance (saved to config.toml), Open
Charlotte at Login (a LaunchAgent; only when running as Charlotte.app), and Quit Charlotte.

## Setup

- **Accessibility:** on first launch, allow Charlotte under System Settings › Privacy & Security ›
  Accessibility. It's needed to read the selection and paste results back. `scripts/bundle.sh` signs the app with
  your Apple Development certificate (or `CHARLOTTE_SIGN_IDENTITY`), so the permission lasts across rebuilds.
- **API keys:** enter them in Settings › API Keys. They are saved to the Keychain. `ANTHROPIC_API_KEY` and
  `GEMINI_API_KEY` take precedence when set. Charlotte copies outil's keys once if it has none; removing a key in
  Settings stops that.
- **Config:** `~/Library/Application Support/charlotte/config.toml` is written on first run, starting from outil's
  models and languages. It holds the hotkeys, languages, history on/off, and the modes. Each mode has an id, a title, a
  hotkey, a model (`claude-…` or `gemini-…`), an effort level, a task verb, a `diff` flag and instructions with
  `{language}`/`{fallback}`, plus an optional Lucide `icon` name. A new mode added there shows up in search and gets ⌘N.
  Other settings: `actions_hotkey`, `appearance` (`"system"`, `"light"` or `"dark"`), `opacity` (0.5–1.0) and `blur`.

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
- **Modes** (`src/command.rs`, `src/config.rs`, `src/llm.rs`, `src/diff.rs`): outil's prompts and word diff,
  streamed over raw HTTP (Claude Messages API with `effort` and the refusal fallback; Gemini SSE) on a worker thread.
- **Selection** (`src/selection.rs`): read at hotkey time, before charlotte activates. It tries Accessibility first,
  then ⌘C with the clipboard restored. Replace pastes with ⌘V into the previous app and restores the clipboard.
- **Ranking** (`src/usage.rs`): each use counts half after two weeks, and the bonus levels off at 150 (a prefix match
  is worth 200). Kept in `usage.json`.
- **Icons** (`src/icons.rs`): Finder's icons are drawn to 128 px PNGs on a worker thread at launch and cached in
  `~/Library/Caches/charlotte/icons`.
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

This opens and closes the panel six times and logs the time to first render. For a mode, without the network:
set `HOME` to a scratch folder whose config uses `model = "test-echo"`, then run
`CHARLOTTE_QUIET=1 CHARLOTTE_TEXT="I has a pen." ./target/release/charlotte --show=grammar`.
