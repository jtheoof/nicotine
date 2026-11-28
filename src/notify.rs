//! Desktop notifications.
//!
//! Linux sends them with `notify-send` (libnotify), which talks to
//! whatever notification daemon the session runs (mako, dunst, swaync,
//! KDE, GNOME...). They carry the icon the package installs (hicolor
//! `nicotine`) and the desktop entry, so daemons show them as
//! Nicotine's. Sending is best effort and never blocks the caller.
//!
//! Windows has no notifications yet: `send` does nothing there.

/// How urgent a notification is. Daemons usually keep critical ones on
/// screen until they are dismissed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Urgency {
    Normal,
    Critical,
}

/// Show a notification titled `summary` with `body` under it.
#[cfg(unix)]
pub fn send(summary: &str, body: &str, urgency: Urgency) {
    let urgency = match urgency {
        Urgency::Normal => "--urgency=normal",
        Urgency::Critical => "--urgency=critical",
    };
    let mut cmd = std::process::Command::new("notify-send");
    cmd.args([
        "--app-name=Nicotine",
        "--icon=nicotine",
        "--hint=string:desktop-entry:nicotine",
        urgency,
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
pub fn send(summary: &str, body: &str, urgency: Urgency) {
    let _ = (summary, body, urgency);
}
