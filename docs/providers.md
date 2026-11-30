# Adding an app to Charlotte (providers)

An app can put its own rows in Charlotte's panel. Typing the app's keyword and a space
("pw github") searches only that app. Its rows come back with actions, and the app
carries them out itself.

The app is a **provider**. It installs a small manifest and listens on a Unix
socket. Charlotte connects when the panel needs it and disconnects when the panel
closes. The `charlotte-provider` crate (`provider/` in this repository) does the
socket, the protocol and the signature checks. An app implements one trait.

```
  Charlotte panel ──── Unix socket, one JSON object per line ────  your app
   "pw github"   ── hello, search{query}, run{row, action} ──▶
                 ◀── hello{status}, rows[…], done{then}, status push ──
```

## Rules

1. **No secrets cross the socket.** A row carries what to show: a name, a
   username, a website. The app copies the password, computes the code and opens
   its window itself. Then it tells Charlotte what to do next.
2. **Write the clipboard before you answer `run`.**
   - Charlotte skips the clipboard change only while the request is in flight.
   - With `Then::Paste` it presses ⌘V right after your answer.
   - Mark secrets `org.nspasteboard.ConcealedType`, and mark everything copied
     for Charlotte `org.nspasteboard.TransientType`. Other clipboard managers then
     skip them too.
3. **Check the action.**
   - Run only an action the row offered.
   - An unknown row or action is an error, never a fallback to a default
     action.
4. **Answer searches fast.**
   - Charlotte asks after every short pause in typing and drops answers slower
     than 300 ms; aim for under 50 ms.
   - Return the best rows first, at most about 20.
5. **Answer every search, whatever your state.**
   - Locked: return an "Unlock" row.
   - Signed out: return a "Sign in to …" row that opens your window.
6. **Long work returns at once.**
   - An unlock (Touch ID) returns `Then::Refresh` immediately and runs on its
     own.
   - When it ends, successfully or not, call `Server::notify(status)` even if
     the status didn't change. Charlotte keeps its panel up until then, for up
     to a minute, and searches again.
7. **Push every settled status change**: ready, locked or signed out (it
   locked on idle or sleep, it signed out). Charlotte drops your rows at once.
   Don't push `busy`: Charlotte takes any push after a `refresh` as "the
   unlock ended". While busy, answer searches with a row that says so.
8. **Your rows are your data.** Charlotte never logs them, never counts them
   for ranking, never saves them to history and drops them when the panel
   closes. Do the same on your side: log no names or queries.

## Trust: code signatures, both ways

On every connection each side checks the other process through the kernel's
audit token. The peer must be signed by **the same team as yourself**, with the
expected bundle identifier:

- Charlotte (`com.rosinality.charlotte`) accepts only a provider signed by
  Charlotte's team, with the manifest's `bundle_id`.
- Your app accepts only `charlotte_provider::CHARLOTTE_ID` signed by your team:
  `Trust::same_team(CHARLOTTE_ID)`.

The team comes from your own running signature. Nothing on disk can widen the
check, the manifest included. So:

- **Sign your app with the Apple Development identity.** An ad-hoc signature
  has no team, and then nothing can connect. Use `codesign --sign "Apple
  Development: …" --identifier <bundle id> --options runtime`.
- **Use the hardened runtime** (`--options runtime`), as Charlotte does.
  Otherwise injected libraries could run inside a correctly signed app.
- Re-signing changes your app's designated requirement. macOS may ask once
  again before giving it its Keychain items.
- **Don't add a runtime switch that turns the check off**, such as an
  environment variable or a setting.
  - For `cargo run` builds, `Trust::same_user_for_development()` checks only
    the user id. It exists only in debug builds, so a release build cannot
    use it.
  - Charlotte's debug build connects to any process of yours the same way.
- Let users turn the integration off in your app (remove the manifest and
  stop the server). It is an opt-in exposure: a trusted Charlotte can ask you
  to copy any item.

## The manifest

`~/Library/Application Support/charlotte/providers/<name>.json`, written by
`Manifest::install` (or by `Server::start`):

```json
{
  "protocol": 1,
  "name": "lisette",
  "title": "lisette",
  "description": "Passwords and codes",
  "bundle_id": "com.lisette.app",
  "socket": "/Users/you/Library/Application Support/lisette/charlotte.sock",
  "keyword": "pw"
}
```

`command_title` (optional) is the panel row that offers your keyword when the
user types it or your title. The default is "Search <title>"; a chat app might
say "Talk to 하루".

- **`name`**: lowercase letters, digits and `-`. It is also the file name.
- **`socket`**: an absolute path under 104 bytes. Put it in your own folder
  (`charlotte_provider::default_socket("lisette")`). `Server::start` makes the
  folder 700 and the socket 600.
- **`keyword`**: one word, the default. The user can change it in Charlotte's
  `config.toml` under `[providers.<name>]`, which also takes `enabled = false`.
- **Starting the app:** when Charlotte can't connect, it runs
  `open -g -b <bundle_id>` once per panel session. It then waits up to 6 s for
  the socket. Keep the manifest installed while the integration is on, even
  when your app isn't running. Launch Services picks among every bundle with
  that id, the copy in your build folder included. Keep one installed copy,
  or delete the build-folder bundle after installing.

## The protocol

Each message is one JSON line. A request has an `id`, and its reply carries the
same `id`. The crate types are `Request`, `Reply`, `Row`, `Action`, `Status` and
`Then`.

| Charlotte sends | You answer |
|---|---|
| `{"id":1,"type":"hello","version":1}` | `{"type":"hello","id":1,"version":1,"status":"ready"}` |
| `{"id":2,"type":"search","query":"git"}` | `{"type":"rows","id":2,"rows":[…]}` |
| `{"id":3,"type":"run","row":"…","action":"password"}` | `{"type":"done","id":3,"then":"close"}` or `{"type":"error","id":3,"message":"…"}` |
| (anytime, no id) | `{"type":"status","status":"locked"}` |

- **`status`:** `ready`, `locked`, `signed_out` or `busy` (`busy` only in
  `hello`, never pushed).
- **A row:**

  ```json
  {"id":"8f1c…","title":"GitHub","subtitle":"octocat","icon":"key-round",
   "actions":[{"id":"password","title":"Copy Password"},
              {"id":"username","title":"Copy Username","shortcut":"cmd+u"},
              {"id":"totp","title":"Copy Code","shortcut":"cmd+t"}]}
  ```

  - **Actions:** the first action is ↩, and all of them are under ⌘K.
  - **Shortcuts:** a shortcut needs cmd, ctrl or alt. ⌘K, ⌘↩, ⌘, ⌘Y, ⌘A and ⌘C
    are the panel's own.
  - **Icons:** `icon` is a [Lucide](https://lucide.dev/icons) name.
- **`then`:** what Charlotte does after the action.
  - `close`: close the panel and give focus back to the previous app.
  - `paste`: close, give focus back and press ⌘V.
  - `hide`: close without giving focus back, because you showed a window.
  - `refresh`: keep the panel open and search again.
  - `stay`: leave the panel as it is.

## Code

```toml
[dependencies]
charlotte-provider = { path = "../charlotte/provider" }
```

```rust
use charlotte_provider::{Action, Handler, Manifest, Row, Server, Status, Then, Trust, CHARLOTTE_ID};
use std::sync::Arc;

struct MyApp { /* a channel to wherever the app's state lives */ }

impl Handler for MyApp {
    fn status(&self) -> Status { /* ask the app */ Status::Ready }
    fn search(&self, query: &str) -> Vec<Row> { /* ask the app, wait for the answer */ vec![] }
    fn run(&self, row: &str, action: &str) -> Result<Then, String> { Err(format!("no {action} on {row}")) }
    fn rejected(&self, reason: &str) { eprintln!("charlotte provider: refused a connection: {reason}"); }
}

fn start() -> std::io::Result<Server> {
    let mut manifest = Manifest::new("myapp", "My App", "com.example.myapp",
                                     charlotte_provider::default_socket("myapp"), "my");
    manifest.description = "What the rows are".into();
    #[cfg(debug_assertions)]
    let trust = Trust::same_user_for_development();
    #[cfg(not(debug_assertions))]
    let trust = Trust::same_team(CHARLOTTE_ID);
    Server::start(&manifest, trust, Arc::new(MyApp { }))
}
// Keep the Server alive while the integration is on; call server.notify(status)
// whenever the state changes; drop it (and Manifest::uninstall) to turn it off.
```

- **Threads:** handler methods run on the server's connection threads, one
  thread per connection.
  - If your state lives on one thread (a UI engine), send each request there
    over a channel with a reply sender, and wait for the answer.
  - Never touch that state from the socket thread.
- **The socket:** `Server::start` fails with `AddrInUse` if another instance
  is listening. It removes a stale socket left by a crash.
- **Shutting down:** dropping the `Server` removes the socket but keeps the
  manifest.
- **Formatting:** `cargo fmt --all` also formats path dependencies, this crate
  included. charlotte has its own `rustfmt.toml`, so that is a no-op, but
  prefer `cargo fmt -p <your crates>`. If your repository isn't already
  formatted with rustfmt, don't run `cargo fmt` at all: it reformats
  everything. Run `rustfmt` on your new files only.
- **Row ids** may carry data, such as the message a "Say" row sends. They are
  at most 16 KB (`MAX_ROW_ID`); Charlotte drops a row with a longer one.

## Testing

1. **The mock provider:**
   - `cargo run -p charlotte-provider --example mock` runs a provider with
     made-up entries; `MOCK_LOCKED=1` starts it locked.
   - With Charlotte's debug build (`cargo run`), type `mock ` in the panel.
2. **The check tool** connects as Charlotte does and reports what is wrong:

   ```
   ~/Applications/Charlotte.app/Contents/MacOS/charlotte --check-provider lisette github
   ~/Applications/Charlotte.app/Contents/MacOS/charlotte --check-provider lisette --run unlock unlock --watch 20
   ```

   - **What it checks:** the manifest and the socket's permissions; that both
     signature checks pass, by connecting; that your app refuses another
     program (it tries `nc`); the search times and the rows; and that unknown
     rows and actions are refused.
   - **Options:** `--run ROW ACTION` runs one action for real, and
     `--watch SECONDS` waits for status pushes (lock your app meanwhile).
   - **Use the installed, signed Charlotte:** a binary from `target/` has no
     team, so your release build refuses it. A debug `charlotte` skips the
     provider's signature check, for testing your own `cargo run` build.
3. **Everything on the installed apps:** open the panel and type your keyword
   and a space. The log shows the connection and timings, never rows or
   queries:
   `grep providers ~/Library/Logs/charlotte/charlotte.log`.
