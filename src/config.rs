use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// A single per-character hotkey binding. `vk` is a Win32 Virtual-Key
/// code (or evdev code on Linux); `modifier` is an optional second VK
/// that must be held down (typically Shift/Ctrl/Alt).
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct CharacterHotkey {
    pub vk: u16,
    #[serde(default)]
    pub modifier: Option<u16>,
}

/// How the visible-at-a-glance view of clients is rendered.
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum DisplayMode {
    /// One DWM thumbnail window per EVE client (default).
    Previews,
    /// A single always-on-top window listing each character name. Active
    /// character shown in Nicotine red with a 🚬 marker.
    List,
}

/// Settings that components watch for *live* changes — e.g. the preview
/// manager resizes windows as soon as these change, without waiting for a
/// save-to-disk + hot-reload cycle. Shared via Arc<Mutex<>> between the
/// config panel (writer) and the preview manager (reader).
// LiveSettings fields are read by the Windows preview manager only.
// On Linux they're allocated and written by `from_config` but never
// read, so suppress the unused-field lint there.
#[derive(Debug, Clone)]
#[cfg_attr(unix, allow(dead_code))]
pub struct LiveSettings {
    pub preview_width: u32,
    pub preview_height: u32,
    pub preview_opacity: u32,
    /// Mirror of `config.preview_fps`.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub preview_fps: u32,
    /// The fastest monitor's refresh rate, the most `preview_fps` can be,
    /// published by the Wayland preview manager. `None` where the setting
    /// doesn't apply (the panel hides it).
    pub preview_fps_max: Option<u32>,
    /// `NICOTINE_PREVIEW_FPS`, which wins over `preview_fps`; published
    /// with `preview_fps_max` so the panel can say so.
    pub preview_fps_override: Option<u32>,
    pub display_mode: DisplayMode,
    /// When true, both preview windows and the client-list window
    /// ignore mouse drags so they can't accidentally be knocked out of
    /// position mid-game. Click-to-activate still works on previews.
    pub positions_locked: bool,
    /// Mirror of `config.show_previews`, updated by the panel toggle so
    /// the preview manager can self-gate live (tear down its windows
    /// when false, spawn them when flipped back on) without a daemon
    /// restart.
    pub show_previews: bool,
    /// When true, the preview of the currently-active EVE client is
    /// hidden (you're already looking at that client full-size). On
    /// cycle, the newly-active client's preview hides and the one cycled
    /// away from reappears. Read live so the toggle takes effect without
    /// a restart.
    pub hide_active_preview: bool,
    /// When true, previews (and the list) are hidden while neither an
    /// EVE client nor Nicotine's own panel has focus. Read live.
    pub hide_previews_unless_eve_focused: bool,
    /// Monitor (connector name, e.g. "DP-1") previews are placed on;
    /// `None` = auto (each preview follows its EVE client's monitor).
    /// Applied live by the Wayland preview manager.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub preview_output: Option<String>,
    /// Monitors previews can be placed on, published by the Wayland
    /// preview manager for the panel's picker. Empty where per-monitor
    /// placement isn't supported (the panel hides the picker).
    pub outputs: Vec<OutputChoice>,
}

/// A monitor the preview manager can place previews on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputChoice {
    /// Connector name, stored in config (`preview_output`).
    pub name: String,
    /// Human-readable label for the picker, e.g. "DP-3 · LG ULTRAGEAR+".
    pub label: String,
}

impl LiveSettings {
    pub fn from_config(config: &Config) -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            preview_width: config.preview_width,
            preview_height: config.preview_height,
            preview_opacity: config.preview_opacity,
            preview_fps: config.preview_fps,
            preview_fps_max: None,
            preview_fps_override: None,
            display_mode: config.display_mode,
            positions_locked: config.positions_locked,
            show_previews: config.show_previews,
            hide_active_preview: config.hide_active_preview,
            hide_previews_unless_eve_focused: config.hide_previews_unless_eve_focused,
            preview_output: config.preview_output.clone(),
            outputs: Vec::new(),
        }))
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Config {
    pub display_width: u32,
    pub display_height: u32,
    pub panel_height: u32,
    pub eve_width: u32,
    pub eve_height: u32,
    #[serde(default = "default_enable_mouse")]
    pub enable_mouse_buttons: bool,
    #[serde(default = "default_forward_button")]
    pub forward_button: u16, // BTN_SIDE (mouse button 9)
    #[serde(default = "default_backward_button")]
    pub backward_button: u16, // BTN_EXTRA (mouse button 8)
    #[serde(default = "default_enable_keyboard")]
    pub enable_keyboard_buttons: bool,
    #[serde(default = "default_forward_key")]
    pub forward_key: u16, // KEY_TAB (15) - Tab for forward, Shift+Tab for backward
    #[serde(default = "default_backward_key")]
    pub backward_key: u16, // KEY_TAB (15) - Track SHIFT modifier internally
    #[serde(default = "default_mouse_device_name")]
    pub mouse_device_name: Option<String>,
    #[serde(default = "default_mouse_device_path")]
    pub mouse_device_path: Option<String>,
    #[serde(default = "default_minimize_inactive")]
    pub minimize_inactive: bool,
    #[serde(default = "default_keyboard_device_path")]
    pub keyboard_device_path: Option<String>,
    /// Modifier (Shift/Ctrl/Alt, as a platform key code) that must be
    /// held with `forward_key`. `None` = the bare key cycles forward.
    #[serde(default)]
    pub forward_modifier: Option<u16>,
    /// Modifier that must be held with `backward_key`, e.g. Shift with
    /// Tab on both keys for Tab / Shift+Tab cycling.
    #[serde(default)]
    pub backward_modifier: Option<u16>,
    /// Old single modifier, which applied to `backward_key` only when it
    /// matched `forward_key`. Read so `load` can move it to
    /// `backward_modifier`, never written back.
    #[serde(default, skip_serializing)]
    pub modifier_key: Option<u16>,
    /// Width of preview windows in pixels (Windows only). Single global value
    /// — every preview gets the same size. Aspect ratio is preserved on the
    /// thumbnail; the window is sized exactly as configured.
    #[serde(default = "default_preview_width")]
    pub preview_width: u32,
    /// Height of preview windows in pixels (Windows only).
    #[serde(default = "default_preview_height")]
    pub preview_height: u32,
    /// Preview-window opacity as a percentage, 10–100 (100 = fully opaque).
    #[serde(default = "default_preview_opacity")]
    pub preview_opacity: u32,
    /// How many times a second each preview is refreshed, at most (Wayland
    /// previews; X11 and Windows ones follow the client by themselves).
    /// Between `MIN_PREVIEW_FPS` and the fastest monitor's refresh rate.
    #[serde(default = "default_preview_fps")]
    pub preview_fps: u32,
    /// Whether DWM preview windows are spawned at all (Windows only). When
    /// false, the daemon runs headless and you cycle via hotkeys / CLI only.
    #[serde(default = "default_show_previews")]
    pub show_previews: bool,
    /// When true, hide the preview of whichever EVE client is currently
    /// active — its thumbnail is redundant while you're looking at the
    /// real window. Cycling moves the hidden preview to follow the active
    /// client.
    #[serde(default = "default_hide_active_preview")]
    pub hide_active_preview: bool,
    /// When true, hide the previews (and the list) while another app has
    /// focus, so they only float over EVE. Nicotine's own panel counts
    /// as EVE here, so preview settings can still be tuned.
    #[serde(default)]
    pub hide_previews_unless_eve_focused: bool,
    /// When true, the config panel locks preview width and height to a
    /// single aspect ratio and offers one "size" slider instead of
    /// separate width/height sliders. Purely a panel-side concern — the
    /// preview managers still just read `preview_width`/`preview_height`.
    #[serde(default = "default_constrain_aspect")]
    pub constrain_aspect: bool,
    /// Optional global hotkey (platform key code — evdev on Linux, Win32
    /// VK on Windows) that toggles preview-window visibility, i.e. flips
    /// `show_previews`. `None` = unbound. Bound via the panel's Hotkeys
    /// tab just like the cycle keys.
    #[serde(default)]
    pub toggle_previews_key: Option<u16>,
    /// Optional modifier (Shift/Ctrl/Alt, as a platform key code) that
    /// must be held with `toggle_previews_key` for the toggle to fire.
    /// `None` = no modifier (the bare key toggles).
    #[serde(default)]
    pub toggle_previews_modifier: Option<u16>,
    /// Optional global hotkey that pauses and resumes both threat
    /// watchers (Local and the grid scan) at once. The pause isn't
    /// saved: Nicotine starts watching.
    #[serde(default)]
    pub toggle_threats_key: Option<u16>,
    /// Optional modifier for `toggle_threats_key`.
    #[serde(default)]
    pub toggle_threats_modifier: Option<u16>,
    /// Keyboard hotkeys (cycling, character jumps, preview toggle) act
    /// only while an EVE client has focus, so the same keys stay free in
    /// other apps.
    #[serde(default)]
    pub hotkeys_eve_focus_only: bool,
    /// Ordered list of EVE character names. Forward/backward cycling
    /// traverses this order; `switch N` maps target N to entry N-1.
    /// Empty list = cycle through whatever order the window manager
    /// reports (no stable ordering).
    #[serde(default)]
    pub characters: Vec<String>,
    /// Which on-screen representation of running clients Nicotine shows.
    #[serde(default = "default_display_mode")]
    pub display_mode: DisplayMode,
    /// When true, drag is disabled on preview windows and the client
    /// list so they can't accidentally move during gameplay.
    #[serde(default)]
    pub positions_locked: bool,
    /// Map of character name → hotkey for jump-to-character. When the
    /// configured key (plus optional modifier) fires, Nicotine activates
    /// that EVE client directly — independent of the forward/backward
    /// cycle. Keyed by name so bindings follow reorders and renames
    /// without reassigning keys.
    #[serde(default)]
    pub character_hotkeys: HashMap<String, CharacterHotkey>,
    /// Config-panel window size in logical pixels. Persisted so a manual
    /// resize of the panel survives restarts; defaults to the original
    /// fixed window size.
    #[serde(default = "default_window_width")]
    pub window_width: u32,
    #[serde(default = "default_window_height")]
    pub window_height: u32,
    /// Font for preview title text (Linux, Wayland previews): a font file
    /// path, a fontconfig family name (e.g. "Noto Sans"), or
    /// `eve:<font>` to use a font from the local EVE install, e.g.
    /// `eve:evesansneue-regular`. Unset uses the bundled JetBrains Mono.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_font: Option<String>,
    /// Preview title font size in pixels per em.
    #[serde(default = "default_preview_font_size")]
    pub preview_font_size: f32,
    /// Preview title antialiasing: "auto" (subpixel when the monitor
    /// reports an RGB/BGR layout, else grayscale), "grayscale", "rgb" or
    /// "bgr".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_font_antialias: Option<String>,
    /// App colour theme for the config panel and the (Linux, Wayland)
    /// preview chrome: "nicotine" (default), "nord" / "nord-dark", or
    /// "nord-light". `preview_theme` is accepted as an older name.
    #[serde(
        default,
        alias = "preview_theme",
        skip_serializing_if = "Option::is_none"
    )]
    pub theme: Option<String>,
    /// Per-colour preview-chrome overrides on top of `theme`, as "#RRGGBB".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_colors: Option<PreviewColors>,
    /// Monitor previews are placed on, by connector name (e.g. "DP-1").
    /// Unset = auto: each preview stays on its EVE client's monitor and
    /// follows it if the client moves. Linux Wayland previews only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_output: Option<String>,
    /// Keep Nicotine running with a tray icon when the panel window is
    /// closed, instead of quitting. Needs a system tray (on Linux, a
    /// StatusNotifierItem host); without one, closing quits as before.
    #[serde(default)]
    pub close_to_tray: bool,
    /// With `close_to_tray`, start with only the tray icon and no panel
    /// window (e.g. for autostart).
    #[serde(default)]
    pub start_in_tray: bool,
    /// The character whose settings the Sync tab copies to the others
    /// (the "main" box in the Characters tab).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_character: Option<String>,
    /// EVE's settings folder (`<install>_tq_tranquility`, holding the
    /// `settings_<profile>` folders) for the Sync tab. Unset: found
    /// automatically (the Proton prefix on Linux, %LOCALAPPDATA% on
    /// Windows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eve_settings_dir: Option<PathBuf>,
    /// The Sync tab's choices, kept so "sync after Stop EVE clients" can
    /// run them with no one at the panel.
    #[serde(default)]
    pub sync: SyncSettings,
    /// Watch the Local member list and alert on non-friendly pilots.
    #[serde(default)]
    pub local_scan: ScanSettings,
    /// Grid scan: watch the overview and alert on new entries.
    #[serde(default)]
    pub grid_scan: ScanSettings,
}

/// A rectangle of an EVE client's window (top-left origin), in the
/// window's size on screen when it was drawn (`client`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// Width and height of the client window the region was drawn on.
    /// The region scales with each client's frame size; unset, it is in
    /// frame pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<[u32; 2]>,
    /// Grid scan only: how far below the region's top the overview's
    /// selected tab line is, in the region's units, as found when the
    /// region was applied. The scan looks for the line there only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_line: Option<u32>,
}

impl ScanRegion {
    /// The region in a `frame_w` x `frame_h` frame, clipped to it:
    /// (x, y, width, height) in frame pixels, `None` if nothing is left.
    #[cfg_attr(not(unix), allow(dead_code))] // only the Wayland grabber crops
    pub fn in_frame(&self, frame_w: u32, frame_h: u32) -> Option<(u32, u32, u32, u32)> {
        let (sx, sy) = match self.client {
            Some([cw, ch]) if cw > 0 && ch > 0 => {
                (frame_w as f64 / cw as f64, frame_h as f64 / ch as f64)
            }
            _ => (1.0, 1.0),
        };
        let x0 = (self.x as f64 * sx).round() as u32;
        let y0 = (self.y as f64 * sy).round() as u32;
        let x1 = (((self.x + self.width) as f64 * sx).round() as u32).min(frame_w);
        let y1 = (((self.y + self.height) as f64 * sy).round() as u32).min(frame_h);
        (x1 > x0 && y1 > y0).then(|| (x0, y0, x1 - x0, y1 - y0))
    }
}

/// `[local_scan]` and `[grid_scan]` tables: a watcher of one part of
/// every client's window.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanSettings {
    #[serde(default)]
    pub enabled: bool,
    /// The part of every client's frame to watch: the standing flags of
    /// the Local member list, or the overview's tabs and first
    /// columns. Clients share one layout (the Sync tab).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<ScanRegion>,
    /// Per-character regions, for clients whose layout differs.
    #[serde(default, skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub regions: std::collections::HashMap<String, ScanRegion>,
    /// How urgent its alerts are (`notify-send --urgency`): critical by
    /// default, which most notification daemons keep until dismissed.
    #[serde(default)]
    pub urgency: crate::notify::Urgency,
    /// Grid scan only: the overview's tabs, left to right, as found when
    /// the region was applied; their names and which of them alert. With
    /// none set to alert, the first (leftmost) tab does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tabs: Vec<OverviewTab>,
}

/// `[[grid_scan.tabs]]`: an overview tab, known by where its label is in
/// the region and by the label's look (see `local_scan::overview::Label`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverviewTab {
    /// Its name in alerts; empty, "Tab N" (N counting from the left).
    #[serde(default)]
    pub name: String,
    /// Where the label's text is, on a 32x8 grid, as 64 hex digits.
    pub grid: String,
    /// The label text's average colour.
    pub colour: [u8; 3],
    /// New entries on this tab alert.
    #[serde(default)]
    pub alert: bool,
    /// How the look was read (`local_scan::overview::LABEL_VERSION`): one
    /// read another way is ignored until the tab is saved again.
    #[serde(default)]
    pub version: u32,
    /// Where its label is across the region: from its left to its right
    /// edge, in the region's units from the region's left. Unset, the tab
    /// was saved before the tabs were set up with the region.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<[u32; 2]>,
}

impl ScanSettings {
    /// Where to look in `character`'s client.
    #[cfg_attr(not(unix), allow(dead_code))] // only the Wayland grabber crops
    pub fn region_for(&self, character: &str) -> Option<ScanRegion> {
        self.regions.get(character).copied().or(self.region)
    }
}

/// `[sync]` table: what the Sync tab copies from the main.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncSettings {
    /// Sync automatically once every client has closed after Nicotine's
    /// "Stop EVE clients" (tray menu or Sync tab).
    #[serde(default)]
    pub after_stop: bool,
    /// "both", "char-only" (windows, overview, UI layout) or "user-only"
    /// (keybinds, general settings).
    #[serde(default)]
    pub what: crate::eve_settings::sync::What,
    /// Copy whole files, also the ship and drone setup each target
    /// normally keeps.
    #[serde(default)]
    pub full: bool,
    /// First unescape overview filter names saved with escaped tags in
    /// the main's own files.
    #[serde(default = "default_true")]
    pub fix_tags: bool,
    /// Cycle-list characters not synced to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skip: Vec<String>,
}

impl Default for SyncSettings {
    fn default() -> Self {
        SyncSettings {
            after_stop: false,
            what: Default::default(),
            full: false,
            fix_tags: true,
            skip: Vec::new(),
        }
    }
}

impl SyncSettings {
    pub fn skips(&self, name: &str) -> bool {
        self.skip.iter().any(|s| s.eq_ignore_ascii_case(name))
    }

    pub fn options(&self) -> crate::eve_settings::sync::Options {
        crate::eve_settings::sync::Options {
            what: self.what,
            full: self.full,
            fix_tags: self.fix_tags,
        }
    }
}

fn default_true() -> bool {
    true
}

/// `[preview_colors]` table: optional "#RRGGBB" overrides for the preview
/// chrome theme. Unset keys keep the theme's colour.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewColors {
    /// Title strip and border of the focused client's preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
    /// Title text on the active strip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_text: Option<String>,
    /// Title strip and border of other previews.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inactive: Option<String>,
    /// Title text on inactive strips.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Thumbnail area before the first frame arrives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
}

#[cfg(unix)]
fn default_enable_mouse() -> bool {
    true
}

// Off by default on Windows — most users remap side buttons at the
// driver level (Logi Options+, etc.) and use Nicotine's keyboard
// hotkeys instead. When the native hook is on, it intercepts XBUTTON1/2
// from games and browsers (back/forward) which surprises users who
// didn't ask for cycling there.
#[cfg(windows)]
fn default_enable_mouse() -> bool {
    false
}

#[cfg(unix)]
fn default_forward_button() -> u16 {
    276 // BTN_SIDE (forward button, mouse button 9) — evdev code
}

#[cfg(windows)]
fn default_forward_button() -> u16 {
    2 // XBUTTON2 (forward side button)
}

#[cfg(unix)]
fn default_backward_button() -> u16 {
    275 // BTN_EXTRA (backward button, mouse button 8) — evdev code
}

#[cfg(windows)]
fn default_backward_button() -> u16 {
    1 // XBUTTON1 (backward side button)
}

#[cfg(unix)]
fn default_enable_keyboard() -> bool {
    false // Disabled by default to avoid conflicts with games that use Tab
}

#[cfg(windows)]
fn default_enable_keyboard() -> bool {
    true // F10/F11 are uncommon enough to enable by default for cycling
}

#[cfg(unix)]
fn default_forward_key() -> u16 {
    15 // KEY_TAB — evdev code
}

#[cfg(windows)]
fn default_forward_key() -> u16 {
    0x7A // VK_F11
}

#[cfg(unix)]
fn default_backward_key() -> u16 {
    15 // KEY_TAB (Modifier applied if set) — evdev code
}

#[cfg(windows)]
fn default_backward_key() -> u16 {
    0x79 // VK_F10
}

fn default_mouse_device_name() -> Option<String> {
    None
}

fn default_mouse_device_path() -> Option<String> {
    None
}

fn default_minimize_inactive() -> bool {
    false
}

fn default_keyboard_device_path() -> Option<String> {
    None
}

fn default_preview_width() -> u32 {
    320
}

fn default_preview_height() -> u32 {
    180
}

fn default_preview_opacity() -> u32 {
    100
}

/// The fewest refreshes a second `preview_fps` can ask for.
pub const MIN_PREVIEW_FPS: u32 = 5;

/// Smooth enough to see what a client is doing, and cheap.
fn default_preview_fps() -> u32 {
    20
}

fn default_show_previews() -> bool {
    true
}

fn default_hide_active_preview() -> bool {
    false
}

fn default_constrain_aspect() -> bool {
    false
}

fn default_display_mode() -> DisplayMode {
    DisplayMode::Previews
}

fn default_window_width() -> u32 {
    720
}

fn default_window_height() -> u32 {
    680
}

fn default_preview_font_size() -> f32 {
    14.0
}

impl Config {
    /// Resolve the directory holding `config.toml`. Production callers
    /// get the platform-standard config dir (XDG on Linux, Roaming
    /// APPDATA on Windows) under a `nicotine` subdir.
    ///
    /// Integration tests set `NICOTINE_CONFIG_DIR` to a private temp
    /// directory so the test daemon reads/writes a config isolated
    /// from the user's real one. Necessary because on Windows
    /// `dirs::config_dir()` uses `SHGetKnownFolderPath`, which
    /// returns the canonical user folder regardless of the `APPDATA`
    /// env var — so env-overriding APPDATA alone doesn't isolate.
    /// The override IS the full directory (no implicit `nicotine`
    /// subdir suffix), matching the value the test fixture provides.
    pub(crate) fn config_dir() -> PathBuf {
        if let Ok(dir) = std::env::var("NICOTINE_CONFIG_DIR") {
            return PathBuf::from(dir);
        }
        let mut path = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
        path.push("nicotine");
        path
    }

    fn config_path() -> PathBuf {
        let mut path = Self::config_dir();
        path.push("config.toml");
        path
    }

    /// Persist the current Config back to disk. Used by the config panel
    /// to commit user edits. Only called from the Windows config panel,
    /// hence the dead-code allow on Linux.
    #[cfg_attr(unix, allow(dead_code))]
    pub fn save(&self) -> Result<()> {
        let config_path = Self::config_path();
        if let Some(parent) = config_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let contents = toml::to_string_pretty(self).context("Failed to serialize config")?;
        fs::write(&config_path, contents).context("Failed to write config.toml")?;
        Ok(())
    }

    #[cfg(unix)]
    fn detect_display_size() -> (u32, u32) {
        if let Ok(output) = std::process::Command::new("xrandr")
            .args(["--current"])
            .output()
        {
            if let Ok(stdout) = String::from_utf8(output.stdout) {
                for line in stdout.lines() {
                    if line.contains("*") && line.contains("x") {
                        // Parse line like: "7680x2160     60.00*+"
                        if let Some(resolution) = line.split_whitespace().next() {
                            if let Some((w, h)) = resolution.split_once('x') {
                                if let (Ok(width), Ok(height)) = (w.parse(), h.parse()) {
                                    return (width, height);
                                }
                            }
                        }
                    }
                }
            }
        }
        (1920, 1080)
    }

    #[cfg(windows)]
    fn detect_display_size() -> (u32, u32) {
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
        let w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        if w > 0 && h > 0 {
            (w as u32, h as u32)
        } else {
            (1920, 1080)
        }
    }

    fn build_default(display_width: u32, display_height: u32) -> Self {
        Self {
            display_width,
            display_height,
            panel_height: 0,
            eve_width: (display_width as f32 * 0.54) as u32, // ~54% of width
            eve_height: display_height,
            enable_mouse_buttons: default_enable_mouse(),
            forward_button: default_forward_button(),
            backward_button: default_backward_button(),
            enable_keyboard_buttons: default_enable_keyboard(),
            forward_key: default_forward_key(),
            backward_key: default_backward_key(),
            mouse_device_name: default_mouse_device_name(),
            mouse_device_path: default_mouse_device_path(),
            minimize_inactive: default_minimize_inactive(),
            keyboard_device_path: default_keyboard_device_path(),
            forward_modifier: None,
            backward_modifier: None,
            modifier_key: None,
            preview_width: default_preview_width(),
            preview_height: default_preview_height(),
            preview_opacity: default_preview_opacity(),
            preview_fps: default_preview_fps(),
            show_previews: default_show_previews(),
            hide_active_preview: default_hide_active_preview(),
            hide_previews_unless_eve_focused: false,
            constrain_aspect: default_constrain_aspect(),
            toggle_previews_key: None,
            toggle_previews_modifier: None,
            toggle_threats_key: None,
            toggle_threats_modifier: None,
            hotkeys_eve_focus_only: false,
            characters: Vec::new(),
            display_mode: default_display_mode(),
            positions_locked: false,
            character_hotkeys: HashMap::new(),
            window_width: default_window_width(),
            window_height: default_window_height(),
            preview_font: None,
            preview_font_size: default_preview_font_size(),
            preview_font_antialias: None,
            theme: None,
            preview_colors: None,
            preview_output: None,
            close_to_tray: false,
            start_in_tray: false,
            main_character: None,
            eve_settings_dir: None,
            sync: SyncSettings::default(),
            local_scan: ScanSettings::default(),
            grid_scan: ScanSettings::default(),
        }
    }

    pub fn load() -> Result<Self> {
        let config_path = Self::config_path();

        if let Ok(contents) = fs::read_to_string(&config_path) {
            let mut config: Self =
                toml::from_str(&contents).context("Failed to parse config.toml")?;
            config.migrate_modifier_key();
            return Ok(config);
        }

        println!("Generating config based on your display...");
        let (display_width, display_height) = Self::detect_display_size();
        println!("Detected display: {}x{}", display_width, display_height);

        let config = Self::build_default(display_width, display_height);

        if let Some(parent) = config_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let contents = toml::to_string_pretty(&config)?;
        fs::write(&config_path, contents)?;
        println!("Created config: {}", config_path.display());
        println!("Edit it to customize window sizes and positions");

        Ok(config)
    }

    /// Move the old `modifier_key` to `backward_modifier`. It only ever
    /// did anything when both cycle keys were the same (Tab + Shift+Tab);
    /// with different keys the backward key fired with or without it, so
    /// it is dropped.
    fn migrate_modifier_key(&mut self) {
        if let Some(m) = self.modifier_key.take() {
            if self.backward_modifier.is_none() && self.forward_key == self.backward_key {
                self.backward_modifier = Some(m);
            }
        }
    }

    pub fn save_default() -> Result<()> {
        let config_path = Self::config_path();
        let (display_width, display_height) = Self::detect_display_size();

        let config = Self::build_default(display_width, display_height);

        if let Some(parent) = config_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let contents = toml::to_string_pretty(&config)?;
        fs::write(&config_path, contents)?;
        println!("Created config: {}", config_path.display());
        Ok(())
    }

    pub fn eve_height_adjusted(&self) -> u32 {
        self.display_height - self.panel_height
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_region_scales_and_clips_to_the_frame() {
        let r = ScanRegion {
            x: 10,
            y: 100,
            width: 20,
            height: 300,
            client: Some([1280, 720]),
            tab_line: None,
        };
        // Same size: as is. Twice the pixels (UI scale 2): doubled.
        assert_eq!(r.in_frame(1280, 720), Some((10, 100, 20, 300)));
        assert_eq!(r.in_frame(2560, 1440), Some((20, 200, 40, 600)));
        // A smaller frame clips the bottom.
        let raw = ScanRegion { client: None, ..r };
        assert_eq!(raw.in_frame(1280, 250), Some((10, 100, 20, 150)));
        assert_eq!(raw.in_frame(5, 720), None);
    }

    #[test]
    fn test_eve_height_adjusted_with_panel() {
        let config = Config {
            display_width: 1920,
            display_height: 1080,
            panel_height: 40,
            window_width: 720,
            window_height: 680,
            preview_font: None,
            preview_font_size: 14.0,
            preview_font_antialias: None,
            theme: None,
            preview_colors: None,
            preview_output: None,
            close_to_tray: false,
            start_in_tray: false,
            main_character: None,
            eve_settings_dir: None,
            sync: SyncSettings::default(),
            local_scan: ScanSettings::default(),
            grid_scan: ScanSettings::default(),
            eve_width: 1000,
            eve_height: 1080,
            enable_mouse_buttons: true,
            forward_button: 276,
            backward_button: 275,
            enable_keyboard_buttons: false,
            forward_key: 15,
            backward_key: 15,
            mouse_device_name: None,
            mouse_device_path: None,
            minimize_inactive: false,
            keyboard_device_path: None,
            forward_modifier: None,
            backward_modifier: None,
            modifier_key: None,
            preview_width: 320,
            preview_height: 180,
            preview_opacity: 100,
            preview_fps: 20,
            show_previews: true,
            hide_active_preview: false,
            hide_previews_unless_eve_focused: false,
            constrain_aspect: false,
            toggle_previews_key: None,
            toggle_previews_modifier: None,
            toggle_threats_key: None,
            toggle_threats_modifier: None,
            hotkeys_eve_focus_only: false,
            characters: Vec::new(),
            display_mode: DisplayMode::Previews,
            positions_locked: false,
            character_hotkeys: HashMap::new(),
        };

        // Height should be: 1080 - 40 = 1040
        assert_eq!(config.eve_height_adjusted(), 1040);
    }

    #[test]
    fn test_eve_height_adjusted_without_panel() {
        let config = Config {
            display_width: 1920,
            display_height: 1080,
            panel_height: 0,
            window_width: 720,
            window_height: 680,
            preview_font: None,
            preview_font_size: 14.0,
            preview_font_antialias: None,
            theme: None,
            preview_colors: None,
            preview_output: None,
            close_to_tray: false,
            start_in_tray: false,
            main_character: None,
            eve_settings_dir: None,
            sync: SyncSettings::default(),
            local_scan: ScanSettings::default(),
            grid_scan: ScanSettings::default(),
            eve_width: 1000,
            eve_height: 1080,
            enable_mouse_buttons: true,
            forward_button: 276,
            backward_button: 275,
            enable_keyboard_buttons: false,
            forward_key: 15,
            backward_key: 15,
            mouse_device_name: None,
            mouse_device_path: None,
            minimize_inactive: false,
            keyboard_device_path: None,
            forward_modifier: None,
            backward_modifier: None,
            modifier_key: None,
            preview_width: 320,
            preview_height: 180,
            preview_opacity: 100,
            preview_fps: 20,
            show_previews: true,
            hide_active_preview: false,
            hide_previews_unless_eve_focused: false,
            constrain_aspect: false,
            toggle_previews_key: None,
            toggle_previews_modifier: None,
            toggle_threats_key: None,
            toggle_threats_modifier: None,
            hotkeys_eve_focus_only: false,
            characters: Vec::new(),
            display_mode: DisplayMode::Previews,
            positions_locked: false,
            character_hotkeys: HashMap::new(),
        };

        assert_eq!(config.eve_height_adjusted(), 1080);
    }

    #[test]
    fn test_config_serialization() {
        let config = Config {
            display_width: 7680,
            display_height: 2160,
            panel_height: 0,
            window_width: 900,
            window_height: 800,
            preview_font: None,
            preview_font_size: 14.0,
            preview_font_antialias: None,
            theme: None,
            preview_colors: None,
            preview_output: None,
            close_to_tray: false,
            start_in_tray: false,
            main_character: None,
            eve_settings_dir: None,
            sync: SyncSettings::default(),
            local_scan: ScanSettings::default(),
            grid_scan: ScanSettings::default(),
            eve_width: 4147,
            eve_height: 2160,
            enable_mouse_buttons: true,
            forward_button: 276,
            backward_button: 275,
            enable_keyboard_buttons: false,
            forward_key: 15,
            backward_key: 15,
            mouse_device_name: None,
            mouse_device_path: None,
            minimize_inactive: false,
            keyboard_device_path: None,
            forward_modifier: None,
            backward_modifier: None,
            modifier_key: None,
            preview_width: 320,
            preview_height: 180,
            preview_opacity: 55,
            preview_fps: 72,
            show_previews: true,
            hide_active_preview: true,
            hide_previews_unless_eve_focused: true,
            constrain_aspect: true,
            toggle_previews_key: Some(67),
            toggle_previews_modifier: Some(42),
            toggle_threats_key: Some(20),
            toggle_threats_modifier: Some(125),
            hotkeys_eve_focus_only: false,
            characters: Vec::new(),
            display_mode: DisplayMode::Previews,
            positions_locked: false,
            character_hotkeys: HashMap::new(),
        };

        let toml_str = toml::to_string(&config).unwrap();
        let deserialized: Config = toml::from_str(&toml_str).unwrap();

        assert_eq!(deserialized.display_width, 7680);
        assert_eq!(deserialized.display_height, 2160);
        assert_eq!(deserialized.eve_width, 4147);
        // Non-default on purpose: proves the value is actually persisted,
        // not silently masked by the serde default on load.
        assert_eq!(deserialized.preview_opacity, 55);
        assert_eq!(deserialized.preview_fps, 72);
        assert!(
            deserialized.hide_active_preview,
            "hide_active_preview must survive a save/load round-trip"
        );
        assert!(
            deserialized.hide_previews_unless_eve_focused,
            "hide_previews_unless_eve_focused must survive a save/load round-trip"
        );
        assert!(
            deserialized.constrain_aspect,
            "constrain_aspect must survive a save/load round-trip"
        );
        assert_eq!(
            deserialized.toggle_previews_key,
            Some(67),
            "toggle_previews_key binding must survive a save/load round-trip"
        );
        assert_eq!(
            (
                deserialized.toggle_threats_key,
                deserialized.toggle_threats_modifier
            ),
            (Some(20), Some(125)),
            "the threat toggle binding must survive a save/load round-trip"
        );
        assert_eq!(
            deserialized.toggle_previews_modifier,
            Some(42),
            "toggle_previews_modifier must survive a save/load round-trip"
        );
        assert_eq!(
            deserialized.window_width, 900,
            "window_width must survive a save/load round-trip"
        );
        assert_eq!(
            deserialized.window_height, 800,
            "window_height must survive a save/load round-trip"
        );
    }

    #[test]
    fn theme_and_preview_colors_round_trip() {
        let mut config = Config::build_default(2560, 1440);
        config.theme = Some("nord-light".into());
        config.preview_colors = Some(PreviewColors {
            active: Some("#BF616A".into()),
            ..Default::default()
        });
        let text = toml::to_string_pretty(&config).unwrap();
        assert!(text.contains("[preview_colors]"), "{text}");
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.theme.as_deref(), Some("nord-light"));
        assert_eq!(back.preview_colors, config.preview_colors);

        // Unset theme settings stay out of the file entirely.
        let plain = toml::to_string_pretty(&Config::build_default(2560, 1440)).unwrap();
        assert!(!plain.contains("theme") && !plain.contains("preview_colors"));
    }

    #[test]
    fn preview_theme_is_accepted_as_old_name_for_theme() {
        let mut text = toml::to_string_pretty(&Config::build_default(2560, 1440)).unwrap();
        text.insert_str(0, "preview_theme = \"nord\"\n");
        let config: Config = toml::from_str(&text).unwrap();
        assert_eq!(config.theme.as_deref(), Some("nord"));
        // Saved back under the new name.
        let saved = toml::to_string_pretty(&config).unwrap();
        assert!(saved.contains("theme = \"nord\"") && !saved.contains("preview_theme"));
    }

    #[test]
    fn sync_settings_round_trip() {
        let mut config = Config::build_default(2560, 1440);
        config.main_character = Some("Main".into());
        config.sync = SyncSettings {
            after_stop: true,
            what: crate::eve_settings::sync::What::CharOnly,
            full: true,
            fix_tags: false,
            skip: vec!["Alt Two".into()],
        };
        let text = toml::to_string_pretty(&config).unwrap();
        assert!(
            text.contains("[sync]") && text.contains("what = \"char-only\""),
            "{text}"
        );
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.sync, config.sync);
        assert!(back.sync.skips("alt two"));
        assert_eq!(back.main_character.as_deref(), Some("Main"));

        // An older config without [sync] gets the defaults: fix tags on,
        // nothing automatic.
        let mut table: toml::Table = toml::from_str(&text).unwrap();
        table.remove("sync");
        let old: Config = toml::from_str(&toml::to_string(&table).unwrap()).unwrap();
        assert_eq!(old.sync, SyncSettings::default());
        assert!(old.sync.fix_tags && !old.sync.after_stop);
    }

    #[test]
    fn old_modifier_key_moves_to_backward_modifier_only_for_a_shared_key() {
        let mut text = toml::to_string_pretty(&Config::build_default(2560, 1440)).unwrap();
        assert!(!text.contains("modifier_key"), "never written back");
        text.insert_str(0, "modifier_key = 42\n");

        // Tab / Shift+Tab: the modifier was what made backward reachable.
        let mut shared: Config = toml::from_str(&text).unwrap();
        shared.forward_key = 15;
        shared.backward_key = 15;
        shared.migrate_modifier_key();
        assert_eq!(shared.backward_modifier, Some(42));
        assert_eq!(shared.forward_modifier, None);
        assert_eq!(shared.modifier_key, None);

        // Different keys: backward fired with or without it, so drop it.
        let mut distinct: Config = toml::from_str(&text).unwrap();
        distinct.forward_key = 27;
        distinct.backward_key = 26;
        distinct.migrate_modifier_key();
        assert_eq!(distinct.backward_modifier, None);
        assert_eq!(distinct.modifier_key, None);
    }

    #[test]
    fn alert_urgency_reads_and_defaults_to_critical() {
        use crate::notify::Urgency;
        let s: ScanSettings = toml::from_str("enabled = true").unwrap();
        assert_eq!(s.urgency, Urgency::Critical);
        for (text, u) in [("low", Urgency::Low), ("normal", Urgency::Normal)] {
            let s: ScanSettings = toml::from_str(&format!("urgency = \"{text}\"")).unwrap();
            assert_eq!(s.urgency, u);
            assert!(toml::to_string(&s)
                .unwrap()
                .contains(&format!("urgency = \"{text}\"")));
        }
    }

    #[test]
    fn the_tab_setup_reads_back() {
        let s: ScanSettings = toml::from_str(
            r#"
            [region]
            x = 1
            y = 2
            width = 300
            height = 400
            tab_line = 24

            [[tabs]]
            name = ""
            grid = "00"
            colour = [1, 2, 3]
            span = [5, 40]

            [[tabs]]
            name = "Combat"
            grid = "00"
            colour = [1, 2, 3]
            "#,
        )
        .unwrap();
        assert_eq!(s.region.unwrap().tab_line, Some(24));
        assert_eq!(s.tabs[0].span, Some([5, 40]));
        assert_eq!(s.tabs[1].span, None);
        let back: ScanSettings = toml::from_str(&toml::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }
}
