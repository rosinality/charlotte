//! Open at login: a LaunchAgent (`~/Library/LaunchAgents/com.rosinality.charlotte.plist`)
//! that runs `open -a <Charlotte.app>` when you log in. Toggled from search
//! ("Open Charlotte at Login").

use std::path::PathBuf;

const LABEL: &str = "com.rosinality.charlotte";

fn plist_path() -> PathBuf {
    dirs::home_dir().unwrap_or_default().join(format!("Library/LaunchAgents/{LABEL}.plist"))
}

pub fn is_enabled() -> bool {
    plist_path().exists()
}

/// The running Charlotte.app.
fn bundle_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).map(PathBuf::from)
}

pub fn set(enabled: bool) -> std::io::Result<()> {
    let path = plist_path();
    if !enabled {
        crate::log!("open at login: off");
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let app = bundle_path().ok_or_else(|| std::io::Error::other("not running as Charlotte.app"))?;
    let app = app.to_string_lossy().replace('&', "&amp;").replace('<', "&lt;");
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key><string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array><string>/usr/bin/open</string><string>-a</string><string>{app}</string></array>
    <key>RunAtLoad</key><true/>
</dict>
</plist>
"#
    );
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, plist)?;
    crate::log!("open at login: on ({app})");
    Ok(())
}
