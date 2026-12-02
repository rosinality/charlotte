<p align="center"><img src="docs/icon.png" width="160" alt="Charlotte's icon: a magpie in flight with a plum blossom, in Korean ink painting"></p>

<h1 align="center">Charlotte</h1>

<p align="center">
One quick-access panel for macOS: apps, files, System Settings, calculations, the dictionary,
clipboard history, translation and proofreading, and rows from your other apps.
</p>

<p align="center"><img src="docs/screenshots/search.png" width="680" alt="The panel searching for “term”: Terminal, Toggle Dark Mode, System Information, a dictionary entry and a web search"></p>

Charlotte takes Spotlight's place (⌘Space works once Spotlight's own shortcut is moved) and gives
outil, louise, lisette and liane one place to be reached from. It is written in Rust on
[GPUI](https://www.gpui.rs) (via gpui-kit). The magpie on its icon is the messenger bird of Korean
painting: it carries what you ask to your other apps and brings their answers back.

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
| **⌃⌥V** | clipboard history: ↩ pastes into the app you were in, ⌘↩ copies, ⌘K for Delete / Open Link / Clear All |

Pressing the same hotkey again closes the panel. A mode's hotkey while the panel is open switches to that mode.

**Search** also answers:
- **Calculations:** `24*17`, `2^10`, `sqrt 2`. ↩ copies the answer.
- **Unit conversions:** `3 km in miles`, `100 f to c`, `2 gb in mb`.
- **Currency:** `100 usd in krw`, using ECB rates from frankfurter.dev; fetched only for a currency query and cached for 12 h.
- **Files and folders:** your home folder, through Spotlight's index; no file is opened to show them.
- **Dictionary definitions** (↩ opens Dictionary.app).
- **Keyword web searches:** `g …`, `yt …`, `wiki …`, `nv …`, `map …`, editable as `quicklinks` in config.toml.
- **A fallback:** "Search Google for …" last.

Files and the dictionary arrive a moment after you stop typing, below the apps; the chosen row doesn't jump. ⌘K opens
actions for the chosen row:
- apps: Show in Finder, Copy Path, and Hide / Quit / Force Quit when running;
- files: Quick Look, Show in Finder, Copy Path;
- links: Copy Link.

⌘↩ shows a file or app in Finder. `quit <app>` lists running apps to quit. System commands: Lock Screen, Sleep,
Restart, Shut Down, Log Out (macOS confirms these), Empty Trash (↩ twice), Toggle Dark Mode, Start Screen Saver. In
a mode, ⌘M switches the model; the choice is saved for that mode.

Type to filter apps, commands and saved results. With an empty field, it lists what you use most;
matches you open often and recently rank higher. You can type English, the Korean display name, or Spotlight's alternate names ("browser", 사파리). ↑ ↓ (or ⌃P ⌃N) choose, ↩ runs, and Esc or a click elsewhere closes. Choosing "Translate" or "Grammar" opens that mode with an empty field to type or paste into. To quit, search for "Quit Charlotte".

**Modes** (outil's Translate and Grammar):

<p align="center">
<img src="docs/screenshots/grammar.png" width="49%" alt="Grammar mode: a sentence with its corrections shown as a word diff">
<img src="docs/screenshots/translate.png" width="49%" alt="Translate mode: an English sentence translated into Korean">
</p>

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

## Other apps (providers)

Other apps can add their rows to the panel: type an app's keyword and a space
("pw github" for lisette). Each app carries out its own actions (copying a
password never passes through Charlotte), and both sides check the other's
code signature on every connection. The protocol lives in its own crate,
[charlotte-provider](https://github.com/rosinality/charlotte-provider), with
a mock provider and the guide for adding an app
([docs/providers.md](https://github.com/rosinality/charlotte-provider/blob/main/docs/providers.md)).
`charlotte --check-provider <name>` checks a provider. Turn a provider off
or change its keyword in `config.toml`:

```toml
[providers.lisette]
enabled = true
keyword = "pw"
```

Charlotte.app is signed with the hardened runtime, so a provider that trusts
its signature is talking to Charlotte's own code.

<p align="center">
<img src="docs/screenshots/provider.png" width="49%" alt="Rows from a password manager (the mock provider) with their keyboard shortcuts">
<img src="docs/screenshots/actions.png" width="49%" alt="The ⌘K menu on a provider's row: Copy Password, Copy Username, Copy Code, Open">
</p>
<p align="center">
<img src="docs/screenshots/louise.png" width="49%" alt="Typing “haru” and a message offers “Say to 하루”, a row from louise's manifest">
</p>

The pictures show the protocol's mock provider (made-up entries) and louise's
static rows: an app can list rows in its manifest, so typing its keyword
doesn't start it; ↩ does.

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
- **Clipboard history** (`src/clipboard.rs`): a small index in memory; text and images on disk; 256 px thumbnails in
  the list. An image is read and converted by a short-lived helper process (`charlotte --clip-image`), so even a 50 MB
  copy leaves the app at its usual ~16 MB. Never kept: copies marked concealed or transient (password managers,
  lisette), charlotte's own clipboard borrowing, and apps in `clipboard_ignore_apps`.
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

The README's pictures come from a debug build in a scratch `HOME`, which
captures its own window (no Screen Recording needed, and nothing behind the
panel ends up in the picture): `CHARLOTTE_SHOT=out.png` with
`CHARLOTTE_QUERY`, `CHARLOTTE_MENU=1`, or `CHARLOTTE_TEXT` and
`CHARLOTTE_ECHO_OUTPUT` for a mode.

## License

Licensed under either of the [Apache License, Version 2.0](LICENSE-APACHE)
or the [MIT license](LICENSE-MIT), at your option. `vendor/gpui-pre` is
Zed's GPUI, under its own Apache-2.0 licence.
