//! Desktop notifications.
//!
//! Linux sends them with `notify-send` (libnotify), which talks to
//! whatever notification daemon the session runs (mako, dunst, swaync,
//! KDE, GNOME...). They carry the icon the package installs (hicolor
//! `nicotine`) and the desktop entry, so daemons show them as
//! Nicotine's. Sending is best effort and never blocks the caller.
//!
//! Windows has no notifications yet: `send` does nothing there.

/// Show a notification titled `summary` with `body` under it.
#[cfg(unix)]
pub fn send(summary: &str, body: &str) {
    let mut cmd = std::process::Command::new("notify-send");
    cmd.args([
        "--app-name=Nicotine",
        "--icon=nicotine",
        "--hint=string:desktop-entry:nicotine",
        summary,
        body,
    ]);
    std::thread::spawn(move || {
        if let Err(e) = cmd.status() {
            eprintln!("Could not run notify-send: {e}");
        }
    });
}

#[cfg(not(unix))]
pub fn send(summary: &str, body: &str) {
    let _ = (summary, body);
}
