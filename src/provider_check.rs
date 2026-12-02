//! `charlotte --check-provider <name> [query] [--watch SECONDS] [--run ROW ACTION]`:
//! check an app's provider the way Charlotte uses it, and say what is wrong.
//!
//! Run it from the installed app, whose signature the provider trusts:
//!   ~/Applications/Charlotte.app/Contents/MacOS/charlotte --check-provider lisette
//! (A debug build connects to any process of yours, for a provider's own
//! `cargo run`.)

use charlotte_provider::{Client, Error, Manifest, Status, Then, Trust, VERSION};
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

struct Report {
    failed: usize,
    warned: usize,
}

impl Report {
    fn ok(&self, what: impl AsRef<str>) {
        println!("  ok    {}", what.as_ref());
    }
    fn warn(&mut self, what: impl AsRef<str>) {
        self.warned += 1;
        println!("  warn  {}", what.as_ref());
    }
    fn fail(&mut self, what: impl AsRef<str>) {
        self.failed += 1;
        println!("  FAIL  {}", what.as_ref());
    }
}

/// A row's icon and shortcuts.
fn check_look(row: &charlotte_provider::Row, r: &mut Report) {
    if let Some(icon) = &row.icon {
        if !icon_known(icon) {
            r.warn(format!("icon {icon:?} isn't a Lucide icon Charlotte has"));
        }
    }
    for a in &row.actions {
        if let Some(s) = &a.shortcut {
            let s = s.to_lowercase();
            if !(s.contains("cmd") || s.contains("ctrl") || s.contains("alt") || s.contains("opt")) {
                r.fail(format!("shortcut {s:?} needs cmd, ctrl or alt"));
            } else if RESERVED.contains(&s.as_str()) {
                r.fail(format!("shortcut {s:?} is the panel's own"));
            }
        }
    }
}

/// Panel keys a provider's shortcut must not take.
const RESERVED: [&str; 6] = ["cmd+k", "cmd+enter", "cmd+,", "cmd+y", "cmd+a", "cmd+c"];

fn icon_known(name: &str) -> bool {
    use gpui::AssetSource as _;
    gpui_kit::assets::AllAssets.load(&format!("icons/{name}.svg")).ok().flatten().is_some()
}

pub fn main(args: &[String]) -> i32 {
    let Some(name) = args.first() else {
        eprintln!("usage: charlotte --check-provider <name> [query] [--watch SECONDS] [--run ROW ACTION]");
        return 2;
    };
    let mut query = "a".to_string();
    let mut watch = 0u64;
    let mut run: Option<(String, String)> = None;
    let mut rest = args[1..].iter();
    while let Some(a) = rest.next() {
        match a.as_str() {
            "--watch" => watch = rest.next().and_then(|s| s.parse().ok()).unwrap_or(10),
            "--run" => match (rest.next(), rest.next()) {
                (Some(r), Some(a)) => run = Some((r.clone(), a.clone())),
                _ => {
                    eprintln!("--run needs ROW and ACTION");
                    return 2;
                }
            },
            q => query = q.to_string(),
        }
    }
    let mut r = Report { failed: 0, warned: 0 };
    println!("Checking provider {name:?} (protocol {VERSION})");

    // The manifest.
    let path = charlotte_provider::manifests_dir().join(format!("{name}.json"));
    let manifest = match Manifest::read(&path) {
        Ok(m) => {
            r.ok(format!("manifest {}", path.display()));
            m
        }
        Err(e) => {
            r.fail(format!("manifest {}: {e}", path.display()));
            return finish(&r);
        }
    };
    if manifest.protocol != VERSION {
        r.fail(format!("manifest says protocol {}, Charlotte speaks {VERSION}", manifest.protocol));
    }
    if manifest.name != *name {
        r.fail(format!("manifest name {:?} doesn't match its file name", manifest.name));
    }
    if !manifest.static_rows.is_empty() {
        // Their shape was checked as the manifest was read.
        let takes = manifest.static_rows.iter().filter(|row| row.takes_query()).count();
        r.ok(format!(
            "{} static rows ({takes} take the typed text): shown while the app isn't running",
            manifest.static_rows.len()
        ));
        for row in &manifest.static_rows {
            check_look(row, &mut r);
        }
    }

    // The socket and its folder: this user's only.
    match std::fs::metadata(&manifest.socket) {
        Ok(meta) => {
            let mode = meta.permissions().mode() & 0o777;
            if mode & 0o077 != 0 {
                r.warn(format!("socket is mode {mode:o}; make it 600"));
            } else {
                r.ok("socket exists, owner only");
            }
        }
        Err(_) => {
            r.fail(format!("no socket at {}: is {} running?", manifest.socket.display(), manifest.title));
            return finish(&r);
        }
    }
    if let Some(dir) = manifest.socket.parent() {
        let mode = std::fs::metadata(dir).map(|m| m.permissions().mode() & 0o777).unwrap_or(0);
        if mode & 0o077 != 0 {
            r.warn(format!("socket's folder is mode {mode:o}; make it 700"));
        }
    }

    // Connect: both signature checks and hello.
    #[cfg(debug_assertions)]
    let trust = {
        println!("  (debug build: the provider's signature isn't checked)");
        Trust::same_user_for_development()
    };
    #[cfg(not(debug_assertions))]
    let trust = Trust::same_team(&manifest.bundle_id);
    let pushes = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(Instant, Status)>::new()));
    let t = Instant::now();
    let client = {
        let pushes = pushes.clone();
        Client::connect(&manifest.socket, &trust, Duration::from_secs(2), move |s| {
            pushes.lock().unwrap().push((Instant::now(), s))
        })
    };
    let client = match client {
        Ok(c) => {
            let ms = t.elapsed().as_millis();
            r.ok(format!("connected and said hello in {ms} ms; status {:?}", c.status()));
            if ms > 200 {
                r.warn("connecting took over 200 ms (it happens once per panel)");
            }
            c
        }
        Err(Error::Untrusted(why)) => {
            r.fail(format!("signature check: {why}"));
            println!(
                "        Charlotte needs {} signed by its own team, and {} must trust",
                manifest.bundle_id, manifest.title
            );
            println!(
                "        {} with Charlotte's team. Are you running the installed Charlotte.app?",
                charlotte_provider::CHARLOTTE_ID
            );
            return finish(&r);
        }
        Err(e) => {
            r.fail(format!("connect: {e}"));
            return finish(&r);
        }
    };

    // Another program must get nothing: nc is signed by Apple, not our team.
    #[cfg(not(debug_assertions))]
    match refused_to_others(&manifest.socket) {
        Ok(true) => r.ok("refuses a program that isn't Charlotte (nc got no reply)"),
        Ok(false) => r.fail("answered nc: the provider doesn't check who connects"),
        Err(e) => r.warn(format!("couldn't try connecting as another program: {e}")),
    }

    // Searches.
    let mut first_row = None;
    for q in ["", query.as_str()] {
        let t = Instant::now();
        match client.search(q, Duration::from_millis(300)) {
            Ok(rows) => {
                let us = t.elapsed().as_micros();
                r.ok(format!("search {q:?}: {} rows in {:.1} ms", rows.len(), us as f64 / 1000.));
                if us > 50_000 {
                    r.warn("searches should take under 50 ms (Charlotte drops answers after 300)");
                }
                if rows.len() > 50 {
                    r.warn(format!("{} rows; Charlotte shows 50", rows.len()));
                }
                let mut ids = std::collections::HashSet::new();
                for row in &rows {
                    if let Some(p) = row.problem() {
                        r.fail(format!("{p} (Charlotte drops the row)"));
                    }
                    if !ids.insert(&row.id) {
                        r.fail(format!("row id {:?} appears twice", row.id));
                    }
                    check_look(row, &mut r);
                }
                if first_row.is_none() {
                    first_row = rows.into_iter().next();
                }
            }
            Err(e) => r.fail(format!("search {q:?}: {e}")),
        }
    }

    // An action the row doesn't offer must be an error, never a fallback.
    if let Some(row) = &first_row {
        match client.run(&row.id, "charlotte-check-no-such-action", Duration::from_secs(5)) {
            Err(Error::Provider(m)) => r.ok(format!("refuses an unknown action ({m})")),
            Ok(then) => r.fail(format!("ran an action the row doesn't offer ({then:?})")),
            Err(e) => r.fail(format!("unknown action: {e}")),
        }
    }
    match client.run("charlotte-check-no-such-row", "x", Duration::from_secs(5)) {
        Err(Error::Provider(_)) => r.ok("refuses an unknown row"),
        Ok(then) => r.fail(format!("ran an action on a row that doesn't exist ({then:?})")),
        Err(e) => r.fail(format!("unknown row: {e}")),
    }

    if let Some((row, action)) = run {
        let t = Instant::now();
        match client.run(&row, &action, Duration::from_secs(10)) {
            Ok(then) => {
                r.ok(format!("ran {action} on {row}: {then:?} in {} ms", t.elapsed().as_millis()));
                if then == Then::Refresh {
                    println!("        (Refresh: the provider should push a status when it is done; use --watch)");
                }
            }
            Err(e) => r.fail(format!("run {action} on {row}: {e}")),
        }
    }

    if watch > 0 {
        println!("  Watching for status pushes for {watch} s (lock or unlock {} now)…", manifest.title);
        let start = Instant::now();
        std::thread::sleep(Duration::from_secs(watch));
        let pushes = pushes.lock().unwrap();
        if pushes.is_empty() {
            r.warn("no status pushed");
        }
        for (at, s) in pushes.iter() {
            r.ok(format!("pushed {s:?} at {:.1} s", at.saturating_duration_since(start).as_secs_f64()));
        }
        if client.is_alive() {
            match client.search(&query, Duration::from_millis(300)) {
                Ok(rows) => {
                    r.ok(format!("after that, search {query:?}: {} rows (status {:?})", rows.len(), client.status()))
                }
                Err(e) => r.fail(format!("search after watching: {e}")),
            }
        } else {
            r.fail("the provider closed the connection");
        }
    }
    finish(&r)
}

#[cfg(not(debug_assertions))]
fn refused_to_others(socket: &std::path::Path) -> std::io::Result<bool> {
    use std::io::{Read, Write};
    let mut nc = std::process::Command::new("/usr/bin/nc")
        .arg("-U")
        .arg(socket)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let _ = nc.stdin.take().unwrap().write_all(b"{\"id\":1,\"type\":\"hello\",\"version\":1}\n");
    let mut out = nc.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut v = vec![];
        let _ = out.read_to_end(&mut v);
        v
    });
    std::thread::sleep(Duration::from_millis(800));
    let _ = nc.kill();
    let _ = nc.wait();
    Ok(reader.join().unwrap_or_default().is_empty())
}

fn finish(r: &Report) -> i32 {
    if r.failed == 0 {
        println!("Passed ({} warnings).", r.warned);
        0
    } else {
        println!("{} failed, {} warnings.", r.failed, r.warned);
        1
    }
}
