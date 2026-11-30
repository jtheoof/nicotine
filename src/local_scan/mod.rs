//! Threats: watch two parts of every EVE client's window and warn.
//!
//! - Local: the Local member list. Warns when someone who isn't friendly
//!   is in a character's system.
//! - Grid: the overview. Warns when it lists a new entry (ship or rat),
//!   while a tab ticked to alert (by default the first, e.g. Combat) is
//!   the selected one. Its tabs are set up when its region is applied.
//!
//! - `systems` knows which system each character is in, from the Local
//!   chat logs.
//! - `capture_wayland` grabs one client's frame per system every
//!   `CAPTURE` or so (the clients of a system take turns) and crops
//!   the region (`[local_scan] region`, or a per-character one from
//!   `[local_scan.regions]`), scaled to the client's frame size. With the
//!   grid scan on, every client is also captured about once a
//!   second, and the frame cropped to `[grid_scan]`'s region too: each
//!   client may be on its own grid.
//! - `detect` counts the hostile standing flags in the crop.
//! - `overview` reads the overview's crop: where is the selected tab's
//!   line, and how many entries does it list.
//! - `alerts` turns the threat counts into one notification per system,
//!   and a new one when more threats show up; `grid_alerts` does the
//!   same for each client's overview entries.
//! - `picker` is the box the user drags over a client's Local member
//!   list, or its overview, to set a region (the panel's Threats tab
//!   opens it). While it is open that watcher looks at the box instead,
//!   and the box shows what it finds.
//!
//! Notify-only: nothing is ever sent to the clients.
//!
//! A snapshot (Threats tab, or `nicotine local-scan-snapshot`) saves every
//! client's next frame, and the regions with what they found boxed,
//! under `$XDG_STATE_HOME/nicotine/scan` (see `scan_dir`).

pub mod alerts;
#[cfg(unix)]
mod capture_wayland;
pub mod detect;
pub mod grid_alerts;
pub mod overview;
#[cfg(unix)]
pub mod picker;
pub mod systems;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use image::RgbImage;

use crate::clock::LocalTime;
use crate::config::{Config, OverviewTab, ScanRegion, ScanSettings};
use crate::eve_settings::layout::Layout;
use crate::notify::{self, Urgency};
use alerts::{Alerts, Client, Samples, HOLD};
use systems::SystemTracker;

/// How often each system's Local is captured (one of its clients at a
/// time, in turn), plus up to `JITTER_MS`. Often enough that a blinking flag
/// is seen in its bright phase within `alerts::HOLD`; the jitter keeps the
/// captures from locking onto the blink's rhythm.
pub const CAPTURE: Duration = Duration::from_millis(333);
const JITTER_MS: u64 = 100;
/// How often every client's overview is captured, at least. Entries don't
/// blink away like flags: once a second is quick enough, and a client
/// seeing one takes a capture or two to alert.
pub const GRID_CAPTURE: Duration = Duration::from_secs(1);
/// How often the config, the systems and the alerts are checked.
const CHECK: Duration = Duration::from_secs(1);
/// A client with no frame for this long is blind: it doesn't count.
pub const STALE: Duration = Duration::from_secs(5);
/// A client with no frame for this long is gone (closed).
const GONE: Duration = Duration::from_secs(60);
/// A selected tab's line is under a set-up tab when its middle is within
/// this many client window units of the tab's label.
const TAB_SLACK: f32 = 8.0;
/// How long the scans saved in `scan_dir` are kept.
const KEEP_SCANS: Duration = Duration::from_secs(7 * 24 * 3600);
/// How long a client's selected tab label is trusted while its line
/// stays put (it is read to tell whether the tabs changed).
const RELABEL: Duration = Duration::from_secs(5);
/// How long after a pause the alerts wait for every client's frames.
const RESUME_GRACE: Duration = Duration::from_secs(2);
/// How often config.toml is re-read.
const RELOAD: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(30);

/// `CAPTURE` plus a random part of `JITTER_MS`.
pub fn capture_gap() -> Duration {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    CAPTURE + Duration::from_millis(u64::from(nanos / 1000) % (JITTER_MS + 1))
}

/// One of the two watchers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Watch {
    /// The Local member list's standing flags.
    Local,
    /// The overview's entries: what is on the grid.
    Grid,
}

/// What the scanner last saw in one client's Local.
#[derive(Debug, Clone)]
pub struct ClientStatus {
    pub system: Option<String>,
    /// Hostile flags in the latest frame; `None` when the region is
    /// unset or outside the frame.
    pub threats: Option<u32>,
    /// Those flags, as (x, y, width, height) in client window units,
    /// relative to the region's top-left corner.
    #[cfg_attr(not(unix), allow(dead_code))] // drawn by the Wayland picker
    pub flags: Vec<[f32; 4]>,
    pub last_shot: Instant,
    /// How old `last_shot` may be before the client counts as showing no
    /// frames: longer when it takes turns with others in its system.
    pub fresh_for: Duration,
}

/// What a client's overview shows, as the grid scan understands it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GridView {
    /// The region is unset or outside the frame.
    Outside,
    /// The tabs aren't set up: the region was applied without a
    /// selected tab in the box, or by an older Nicotine.
    NotSetUp,
    /// No selected tab's line in the box.
    NoTab,
    /// The selected tab's line isn't under any of the tabs set up.
    UnknownTab,
    /// The tab over the line doesn't look as it did when the tabs were
    /// set up: they changed in the game.
    Changed {
        /// Its place among the tabs, from 0 on the left.
        index: usize,
        name: String,
    },
    /// A tab is selected.
    Tab {
        /// Its place among the tabs, from 0 on the left.
        index: usize,
        /// Its name, or "Tab N" (N = index + 1).
        name: String,
        /// Whether its new entries alert.
        alert: bool,
        entries: u32,
    },
}

impl GridView {
    /// How the panel and the picker put it: "Combat: 3 entries",
    /// "Friendly: no alert".
    pub fn describe(&self) -> String {
        match self {
            GridView::Outside => "box outside the frame".into(),
            GridView::NotSetUp => "tabs not set up: Change region… with the tabs in the box".into(),
            GridView::NoTab => "no selected tab in the box".into(),
            GridView::UnknownTab => {
                "a tab that wasn't set up: Change region… to set the tabs up again".into()
            }
            GridView::Changed { name, .. } => {
                format!("{name} looks different: tabs changed? Change region… to set them up again")
            }
            GridView::Tab {
                name,
                alert: true,
                entries,
                ..
            } => format!("{name}: {}", entries_label(*entries)),
            GridView::Tab { name, .. } => format!("{name}: no alert"),
        }
    }
}

/// A tab of the overview, as read in the picker's box: what setting the
/// tabs up saves.
#[derive(Debug, Clone)]
pub struct SeenTab {
    pub label: overview::Label,
    /// Its label's left and right edges, in client window units from the
    /// region's left.
    pub span: [u32; 2],
    /// The label as the client drew it.
    pub picture: RgbImage,
}

/// What the picker's box showed in one client: the box, its selected
/// tab's line (client window units below the box's top), and the tabs.
type Strip = (ScanRegion, u32, Vec<SeenTab>);

/// What the scanner last saw in one client's overview.
#[derive(Debug, Clone)]
pub struct GridStatus {
    pub system: Option<String>,
    pub view: GridView,
    /// The tabs in the picker's box, while it is open.
    #[cfg_attr(not(unix), allow(dead_code))] // shown by the Wayland picker
    pub picked: usize,
    /// The selected tab's line and the entries it found, as (x, y, width,
    /// height) in client window units, relative to the region's top-left
    /// corner.
    #[cfg_attr(not(unix), allow(dead_code))] // drawn by the Wayland picker
    pub marks: Vec<[f32; 4]>,
    pub last_shot: Instant,
}

impl GridStatus {
    /// Whether it saw the overview lately.
    pub fn fresh(&self) -> bool {
        self.last_shot.elapsed() < GRID_CAPTURE + STALE
    }
}

/// State the scanner shares with the capture thread, the region picker
/// and the panel.
pub struct Shared {
    settings: Mutex<ScanSettings>,
    grid: Mutex<ScanSettings>,
    /// The picker's box while it is open, and for which watcher: looked at
    /// instead of that watcher's regions, and it sends no alerts.
    trial: Mutex<Option<(Watch, ScanRegion)>>,
    status: Mutex<HashMap<String, ClientStatus>>,
    grid_status: Mutex<HashMap<String, GridStatus>>,
    /// While the picker is open: the strip each client showed in the box.
    picked_tabs: Mutex<HashMap<String, Strip>>,
    /// The tabs the picker's box had when it was applied, for the panel
    /// to save (`take_set_up_tabs`).
    set_up: Mutex<Option<Vec<SeenTab>>>,
    /// Set by a snapshot request; the grabber sends every client's
    /// whole frame with its next shot.
    snapshot: AtomicBool,
    /// The capture thread is running.
    capturing: AtomicBool,
    /// Both watchers are paused (the threat toggle hotkey): nothing is
    /// captured and the alerts' state is kept as it was.
    paused: AtomicBool,
    /// Characters the grabber skips this round: every client in a system
    /// sees the same Local, so one of them at a time is enough.
    resting: Mutex<HashSet<String>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    /// The Local watcher's settings.
    pub fn settings(&self) -> ScanSettings {
        lock(&self.settings).clone()
    }

    pub fn grid_settings(&self) -> ScanSettings {
        lock(&self.grid).clone()
    }

    fn settings_of(&self, watch: Watch) -> ScanSettings {
        match watch {
            Watch::Local => self.settings(),
            Watch::Grid => self.grid_settings(),
        }
    }

    /// The picker's box, if it is open for `watch`.
    pub fn trial(&self, watch: Watch) -> Option<ScanRegion> {
        lock(&self.trial).and_then(|(w, r)| (w == watch).then_some(r))
    }

    /// Set the picker's box for `watch`, or clear it (`None`).
    #[cfg_attr(not(unix), allow(dead_code))] // set by the Wayland picker
    pub fn set_trial(&self, watch: Watch, region: Option<ScanRegion>) {
        *lock(&self.trial) = region.map(|r| (watch, r));
    }

    /// Every client's latest Local status, by character.
    pub fn status(&self) -> HashMap<String, ClientStatus> {
        lock(&self.status).clone()
    }

    /// Every client's latest overview status, by character.
    pub fn grid_status(&self) -> HashMap<String, GridStatus> {
        lock(&self.grid_status).clone()
    }

    /// The picker was applied with `region` over `character`'s client:
    /// the tabs are set up from what the box showed there. Returns the
    /// region with the selected tab line's row (`None` when the box had
    /// no selected tab), and how many tabs it had.
    #[cfg_attr(not(unix), allow(dead_code))] // called by the Wayland picker
    pub fn set_up_tabs(&self, character: &str, mut region: ScanRegion) -> (ScanRegion, usize) {
        let mut picked = lock(&self.picked_tabs);
        let strip = picked.remove(character);
        picked.clear();
        region.tab_line = None;
        let mut n = 0;
        match strip {
            Some((r, line, tabs)) if r == region && !tabs.is_empty() => {
                region.tab_line = Some(line);
                n = tabs.len();
                *lock(&self.set_up) = Some(tabs);
            }
            _ => *lock(&self.set_up) = None,
        }
        (region, n)
    }

    /// The tabs set up by the last Apply, once.
    pub fn take_set_up_tabs(&self) -> Option<Vec<SeenTab>> {
        lock(&self.set_up).take()
    }

    pub fn capturing(&self) -> bool {
        self.capturing.load(Ordering::Relaxed)
    }

    /// The region of `watch` to crop in `character`'s client right now,
    /// and whether it is the picker's box.
    #[cfg_attr(not(unix), allow(dead_code))] // only the Wayland grabber crops
    fn region_for(&self, watch: Watch, character: &str) -> Option<(ScanRegion, bool)> {
        if let Some(trial) = self.trial(watch) {
            return Some((trial, true));
        }
        self.settings_of(watch)
            .region_for(character)
            .map(|r| (r, false))
    }

    /// Whether `character`'s client sits this round out.
    #[cfg_attr(not(unix), allow(dead_code))]
    fn resting(&self, character: &str) -> bool {
        lock(&self.resting).contains(character)
    }

    /// Whether `watch` wants frames.
    fn watching(&self, watch: Watch) -> bool {
        self.settings_of(watch).enabled || self.trial(watch).is_some()
    }

    /// Whether frames are wanted at all.
    fn wanted(&self) -> bool {
        !self.paused() && (self.watching(Watch::Local) || self.watching(Watch::Grid))
    }

    /// Whether the threat toggle hotkey paused both watchers.
    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    /// How long a client may go without a capture while the overview is
    /// watched: quicker while the picker shows what it finds.
    #[cfg_attr(not(unix), allow(dead_code))]
    fn grid_gap(&self) -> Option<Duration> {
        if self.trial(Watch::Grid).is_some() {
            Some(CAPTURE)
        } else {
            self.grid_settings().enabled.then_some(GRID_CAPTURE)
        }
    }
}

/// A watcher's region of a frame.
pub struct Crop {
    /// `None` when no region is set or it misses the frame.
    pub image: Option<RgbImage>,
    /// Frame pixels per client window unit, in x and y.
    pub scale: (f32, f32),
    /// The crop is the picker's box, not a configured region.
    pub trial: bool,
    /// The region it was cropped to.
    pub region: Option<ScanRegion>,
}

/// One client frame.
pub struct Shot {
    pub character: String,
    /// The frame's size in pixels.
    pub size: (u32, u32),
    /// The Local region, when Local is watched.
    pub local: Option<Crop>,
    /// The overview region, when the overview is watched.
    pub grid: Option<Crop>,
    /// The whole frame, when a snapshot was asked for.
    pub full: Option<RgbImage>,
}

static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();

/// The running scanner's shared state (none before `spawn`, or when the
/// daemon runs in another process).
pub fn shared() -> Option<Arc<Shared>> {
    SHARED.get().cloned()
}

/// Ask for a snapshot of every client. False when nothing is captured.
pub fn request_snapshot() -> bool {
    match SHARED.get() {
        Some(shared) if shared.capturing() && shared.wanted() => {
            shared.snapshot.store(true, Ordering::Relaxed);
            true
        }
        _ => false,
    }
}

/// Pause both watchers, or resume them (the threat toggle hotkey), and
/// say so in a notification. Nothing to pause when neither is on.
pub fn toggle_paused() {
    let Some(shared) = SHARED.get() else {
        return;
    };
    let (local, grid) = (shared.settings().enabled, shared.grid_settings().enabled);
    if !shared.paused() && !local && !grid {
        notify::send(
            "No threat watch to pause",
            "Turn on Local or the grid scan in the Threats tab first.",
            Urgency::Normal,
        );
        return;
    }
    let paused = !shared.paused();
    shared.set_paused(paused);
    let what = match (local, grid) {
        (true, false) => "Local",
        (false, true) => "Grid scan",
        _ => "Local and grid scan",
    };
    if paused {
        println!("Threat watch paused via hotkey");
        notify::send(
            "Threat watch paused",
            &format!("{what} alerts are off until you press the hotkey again."),
            Urgency::Normal,
        );
    } else {
        println!("Threat watch resumed via hotkey");
        notify::send(
            "Threat watch resumed",
            &format!("{what} alerts are back on."),
            Urgency::Normal,
        );
    }
}

/// Where what the watchers saw is saved: each alert's region, and
/// snapshots, as `scan-local-<character>-<time>-<kind>.png` or
/// `scan-grid-…` (`scan-frame-<character>-<time>.png` for a whole frame),
/// for `KEEP_SCANS`.
pub fn scan_dir() -> PathBuf {
    state_dir().join("scan")
}

/// `$XDG_STATE_HOME/nicotine`.
fn state_dir() -> PathBuf {
    #[cfg(unix)]
    return crate::paths::log_dir();
    #[cfg(not(unix))]
    return std::env::temp_dir().join("nicotine");
}

/// Where the set-up tabs' label pictures are kept for the panel, as
/// `<look>.png` (`Label::grid_hex`).
fn tab_pictures_dir() -> PathBuf {
    state_dir().join("overview-tabs")
}

/// Keep the label pictures of the tabs just set up, and only those.
pub fn save_tab_pictures(tabs: &[SeenTab]) {
    let dir = tab_pictures_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("Grid scan: can't create {}: {e}", dir.display());
        return;
    }
    let keep: HashSet<String> = tabs
        .iter()
        .map(|t| format!("{}.png", t.label.grid_hex()))
        .collect();
    for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".png") && !keep.contains(&name) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    for t in tabs {
        let path = dir.join(format!("{}.png", t.label.grid_hex()));
        if let Err(e) = t.picture.save(&path) {
            eprintln!("Grid scan: can't save {}: {e}", path.display());
        }
    }
}

/// The label picture of the set-up tab whose look is `grid`.
pub fn tab_picture(grid: &str) -> Option<RgbImage> {
    let path = tab_pictures_dir().join(format!("{grid}.png"));
    image::open(path).ok().map(|i| i.to_rgb8())
}

/// Start the scanner in the background.
pub fn spawn(config: &Config) {
    let eve_settings_dir = config.eve_settings_dir.clone();
    let shared = Arc::new(Shared {
        settings: Mutex::new(config.local_scan.clone()),
        grid: Mutex::new(config.grid_scan.clone()),
        trial: Mutex::new(None),
        status: Mutex::new(HashMap::new()),
        grid_status: Mutex::new(HashMap::new()),
        picked_tabs: Mutex::new(HashMap::new()),
        set_up: Mutex::new(None),
        snapshot: AtomicBool::new(false),
        capturing: AtomicBool::new(false),
        paused: AtomicBool::new(false),
        resting: Mutex::new(HashSet::new()),
    });
    let _ = SHARED.set(Arc::clone(&shared));
    std::thread::Builder::new()
        .name("local-scan".into())
        .spawn(move || Scanner::new(shared).run(eve_settings_dir))
        .expect("spawn local-scan thread");
}

#[derive(Default)]
struct ClientState {
    samples: Samples,
    /// Any frame, for either watcher.
    last_shot: Option<Instant>,
    /// Logged that the region misses the frame, once per frame size.
    warned_size: Option<(u32, u32)>,
    /// The region with the most hostile flags over the last `HOLD` (when,
    /// the crop, its flags): saved when an alert fires, to show what it
    /// was about.
    last_hit: Option<(Instant, RgbImage, Vec<detect::Flag>)>,
    /// See `ClientStatus::fresh_for`.
    fresh_for: Duration,
    grid: GridState,
}

/// A client's overview, as the grid scan sees it.
#[derive(Default)]
struct GridState {
    /// Entry counts while a tab that alerts is selected...
    samples: Samples,
    /// ...that tab, by its name.
    tab: Option<String>,
    /// The selected tab's line and its label, and when the label was read:
    /// read again when the line moves (another tab), or after `RELABEL`.
    label: Option<(overview::Line, Instant, Option<overview::Label>)>,
    last_shot: Option<Instant>,
    /// As `ClientState::warned_size`.
    warned_size: Option<(u32, u32)>,
    /// The region with the most entries over the last `HOLD` (when, the
    /// crop, the boxes): saved when an alert fires.
    last_hit: Option<(Instant, RgbImage, Vec<detect::Flag>)>,
}

impl ClientState {
    fn fresh(&self) -> bool {
        self.last_shot
            .is_some_and(|t| t.elapsed() < self.fresh_for.max(STALE))
    }
}

struct Scanner {
    shared: Arc<Shared>,
    clients: HashMap<String, ClientState>,
    alerts: Alerts,
    grid_alerts: grid_alerts::Alerts,
    /// System -> rounds so far, to rotate which of its clients is captured.
    turns: HashMap<String, usize>,
}

impl Scanner {
    fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            clients: HashMap::new(),
            alerts: Alerts::default(),
            grid_alerts: grid_alerts::Alerts::default(),
            turns: HashMap::new(),
        }
    }

    fn run(mut self, eve_settings_dir: Option<PathBuf>) {
        let mut tracker = loop {
            match Layout::discover(eve_settings_dir.as_deref()) {
                Ok(layout) => {
                    let dir = SystemTracker::chatlogs_dir(&layout.logs);
                    println!("Local scan: following Local chat logs in {}", dir.display());
                    break SystemTracker::new(dir);
                }
                Err(e) => {
                    eprintln!("Local scan: {e}; retrying in {}s", RETRY.as_secs());
                    std::thread::sleep(RETRY);
                }
            }
        };

        let (tx, shots) = std::sync::mpsc::channel::<Shot>();
        let mut capture_tried = false;
        let mut last_reload = Instant::now();
        let mut last_check = Instant::now();
        let mut last_turn = Instant::now();
        let mut turn_gap = CAPTURE;
        let mut was_paused = false;
        let mut resumed: Option<Instant> = None;
        loop {
            if last_reload.elapsed() >= RELOAD {
                last_reload = Instant::now();
                if let Ok(config) = Config::load() {
                    *lock(&self.shared.settings) = config.local_scan;
                    *lock(&self.shared.grid) = config.grid_scan;
                }
            }
            if !capture_tried && self.shared.wanted() {
                capture_tried = true;
                self.start_capture(tx.clone());
            }

            if let Ok(shot) = shots.recv_timeout(Duration::from_millis(50)) {
                self.on_shot(shot, &tracker);
            }

            if last_turn.elapsed() >= turn_gap {
                last_turn = Instant::now();
                turn_gap = capture_gap();
                self.take_turns(&tracker);
            }

            let paused = self.shared.paused();
            if was_paused && !paused {
                resumed = Some(Instant::now());
            }
            was_paused = paused;
            if last_check.elapsed() >= CHECK {
                last_check = Instant::now();
                for change in tracker.poll() {
                    println!("Local scan: {} is in {}", change.character, change.system);
                    if let Some(s) = lock(&self.shared.status).get_mut(&change.character) {
                        s.system = Some(change.system.clone());
                    }
                    if let Some(s) = lock(&self.shared.grid_status).get_mut(&change.character) {
                        s.system = Some(change.system.clone());
                    }
                }
                // While paused, and until the clients' frames are back, the
                // clients and the alerts stay as they were: what was there
                // before the pause doesn't alert again.
                if !paused && resumed.is_none_or(|t| t.elapsed() >= RESUME_GRACE) {
                    self.check(&tracker);
                    self.check_grid(&tracker);
                }
            }
        }
    }

    #[cfg(unix)]
    fn start_capture(&mut self, tx: std::sync::mpsc::Sender<Shot>) {
        use crate::window_manager::{detect_display_server, DisplayServer};
        if detect_display_server() != DisplayServer::Wayland {
            eprintln!("Local scan: only Wayland sessions are supported for now");
            return;
        }
        match capture_wayland::spawn(Arc::clone(&self.shared), tx) {
            Ok(()) => {
                self.shared.capturing.store(true, Ordering::Relaxed);
                println!("Local scan: capturing EVE clients");
            }
            Err(e) => eprintln!("Local scan: can't capture EVE clients: {e:#}"),
        }
    }

    #[cfg(not(unix))]
    fn start_capture(&mut self, _tx: std::sync::mpsc::Sender<Shot>) {
        eprintln!("Local scan: not supported on this platform yet");
    }

    fn on_shot(&mut self, shot: Shot, tracker: &SystemTracker) {
        let state = self.clients.entry(shot.character.clone()).or_default();
        let now = Instant::now();
        state.last_shot = Some(now);
        let system = tracker.system_of(&shot.character).map(str::to_string);
        let flags = shot
            .local
            .as_ref()
            .map(|crop| self.on_local(&shot.character, shot.size, crop, system.clone(), now));
        let marks = shot
            .grid
            .as_ref()
            .map(|crop| self.on_grid(&shot.character, shot.size, crop, system, now));
        if let Some(full) = &shot.full {
            let stamp = LocalTime::now().file_stamp();
            save_snapshot(
                &shot.character,
                &stamp,
                full,
                shot.local.as_ref(),
                flags.flatten(),
            );
            if let (
                Some(Crop {
                    image: Some(crop), ..
                }),
                Some(Some(marks)),
            ) = (&shot.grid, &marks)
            {
                let name = format!("scan-grid-{}-{stamp}-snapshot", shot.character);
                save_region(&name, crop, marks, false);
            }
        }
    }

    /// Count the hostile flags in a client's Local crop; returns them.
    fn on_local(
        &mut self,
        character: &str,
        size: (u32, u32),
        crop: &Crop,
        system: Option<String>,
        now: Instant,
    ) -> Option<Vec<detect::Flag>> {
        let state = self.clients.get_mut(character)?;
        let flags = crop.image.as_ref().map(detect::hostile_flags);
        match &flags {
            // The picker's box doesn't feed the alerts.
            Some(_) if crop.trial => state.samples.clear(),
            Some(flags) => {
                state.samples.push(now, flags.len() as u32);
                state.warned_size = None;
                let better = match &state.last_hit {
                    Some((at, _, best)) => flags.len() >= best.len() || at.elapsed() > HOLD,
                    None => true,
                };
                if let (false, true, Some(image)) = (flags.is_empty(), better, &crop.image) {
                    state.last_hit = Some((now, image.clone(), flags.clone()));
                }
            }
            None => {
                state.samples.clear();
                if state.warned_size != Some(size) {
                    state.warned_size = Some(size);
                    eprintln!(
                        "Local scan '{character}': no Local region inside its {}x{} frame",
                        size.0, size.1
                    );
                }
            }
        }
        lock(&self.shared.status).insert(
            character.to_string(),
            ClientStatus {
                system,
                threats: flags.as_ref().map(|f| f.len() as u32),
                flags: flags
                    .iter()
                    .flatten()
                    .map(|f| to_client(f, crop.scale))
                    .collect(),
                last_shot: now,
                fresh_for: state.fresh_for.max(STALE),
            },
        );
        flags
    }

    /// Read a client's overview crop; returns what it found, boxed.
    fn on_grid(
        &mut self,
        character: &str,
        size: (u32, u32),
        crop: &Crop,
        system: Option<String>,
        now: Instant,
    ) -> Option<Vec<detect::Flag>> {
        let settings = self.shared.grid_settings();
        let mut picked = 0;
        let state = &mut self.clients.get_mut(character)?.grid;
        state.last_shot = Some(now);
        // The picker's box is where the tabs get set up: the line may be
        // anywhere in it. Set up, it is at its row; not set up, nothing
        // is read.
        let at = match (crop.trial, crop.region.and_then(|r| r.tab_line)) {
            (true, _) => Some(None),
            (false, Some(y)) => Some(Some((y as f32 * crop.scale.1).round() as u32)),
            (false, None) => None,
        };
        let reading = crop
            .image
            .as_ref()
            .zip(at)
            .map(|(image, at)| overview::read(image, at));
        let marks: Option<Vec<detect::Flag>> = crop
            .image
            .as_ref()
            .zip(reading.as_ref())
            .map(|(image, r)| overview_marks(r, image.width()));
        let view = match (&crop.image, &reading) {
            (None, _) => GridView::Outside,
            (Some(_), None) => GridView::NotSetUp,
            (Some(_), Some(overview::Reading::NoTab)) => GridView::NoTab,
            (Some(image), Some(overview::Reading::Tab { line, entries })) => {
                // In the picker's box, the tabs are its strip, as Apply
                // would set them up; otherwise those set up.
                let tabs = if crop.trial {
                    let strip = strip_tabs(image, line, crop.scale);
                    picked = strip.len();
                    let tabs = merge_tabs(&settings.tabs, &strip);
                    if let Some(region) = crop.region {
                        let row = (line.y as f32 / crop.scale.1).round() as u32;
                        lock(&self.shared.picked_tabs)
                            .insert(character.to_string(), (region, row, strip));
                    }
                    tabs
                } else {
                    settings.tabs.clone()
                };
                let middle = (line.x as f32 + line.width as f32 / 2.0) / crop.scale.0;
                match tab_at(&tabs, middle) {
                    None => GridView::UnknownTab,
                    Some(index) => {
                        let name = tab_name(&tabs, index);
                        // Its label, as read when the line got there or
                        // last `RELABEL`: still the tab's look?
                        let changed = !crop.trial && {
                            let label = match state.label {
                                Some((l, at, label)) if l == *line && at.elapsed() < RELABEL => {
                                    label
                                }
                                _ => {
                                    let label = overview::label(image, line);
                                    state.label = Some((*line, now, label));
                                    label
                                }
                            };
                            label
                                .zip(tab_label(&tabs[index]))
                                .is_some_and(|(seen, set_up)| !seen.matches(&set_up))
                        };
                        if changed {
                            GridView::Changed { index, name }
                        } else {
                            GridView::Tab {
                                index,
                                alert: alerts_on(&tabs, index),
                                name,
                                entries: entries.len() as u32,
                            }
                        }
                    }
                }
            }
        };
        // Another tab: its counts start over.
        let tab = match &view {
            GridView::Tab { name, .. } => Some(name.clone()),
            _ => None,
        };
        if state.tab != tab {
            state.samples.clear();
            state.tab = tab;
        }
        match &view {
            GridView::Tab {
                alert: true,
                entries,
                ..
            } if !crop.trial => {
                let n = *entries;
                state.samples.push(now, n);
                // The boxes are the tab's line and then the entries.
                let better = match &state.last_hit {
                    Some((at, _, best)) => n as usize + 1 >= best.len() || at.elapsed() > HOLD,
                    None => true,
                };
                if let (true, true, Some(image)) = (n > 0, better, &crop.image) {
                    let boxes = marks.clone().unwrap_or_default();
                    state.last_hit = Some((now, image.clone(), boxes));
                }
            }
            // A tab that doesn't alert, no tab, or the picker's box.
            _ => state.samples.clear(),
        }
        if view == GridView::Outside {
            if state.warned_size != Some(size) {
                state.warned_size = Some(size);
                eprintln!(
                    "Grid scan '{character}': no overview region inside its {}x{} frame",
                    size.0, size.1
                );
            }
        } else {
            state.warned_size = None;
        }
        lock(&self.shared.grid_status).insert(
            character.to_string(),
            GridStatus {
                system,
                view,
                picked,
                marks: marks
                    .iter()
                    .flatten()
                    .map(|f| to_client(f, crop.scale))
                    .collect(),
                last_shot: now,
            },
        );
        marks
    }

    /// Pick which clients the grabber skips this round. Every client in a
    /// system sees the same Local, so each system's clients take turns: one
    /// is captured every `CAPTURE` or so, a different one each time (which also
    /// varies the space scene behind the translucent window). A client
    /// whose frames stopped (minimized) never sits out, so it is noticed
    /// when they come back; the picker's box is shown in every client.
    fn take_turns(&mut self, tracker: &SystemTracker) {
        let mut systems: HashMap<&str, Vec<&String>> = HashMap::new();
        for character in self.clients.keys() {
            if let Some(system) = tracker.system_of(character) {
                systems.entry(system).or_default().push(character);
            }
        }
        let live: HashSet<String> = systems.keys().map(|s| s.to_string()).collect();
        let mut resting = HashSet::new();
        let mut fresh_for = HashMap::new();
        let trial = self.shared.trial(Watch::Local).is_some();
        for (system, mut members) in systems {
            members.sort();
            let window =
                (CAPTURE + Duration::from_millis(JITTER_MS)) * members.len() as u32 + STALE;
            for &m in &members {
                fresh_for.insert(m.clone(), window);
            }
            let healthy: Vec<&String> = members
                .into_iter()
                .filter(|m| {
                    self.clients[*m]
                        .last_shot
                        .is_some_and(|t| t.elapsed() < window)
                })
                .collect();
            if trial || healthy.len() < 2 {
                continue;
            }
            let turn = self.turns.entry(system.to_string()).or_default();
            *turn = turn.wrapping_add(1);
            let watcher = healthy[*turn % healthy.len()];
            resting.extend(healthy.into_iter().filter(|m| *m != watcher).cloned());
        }
        self.turns.retain(|system, _| live.contains(system));
        for (character, c) in &mut self.clients {
            c.fresh_for = fresh_for.get(character).copied().unwrap_or(STALE);
        }
        let mut status = lock(&self.shared.status);
        for (character, s) in status.iter_mut() {
            s.fresh_for = fresh_for.get(character).copied().unwrap_or(STALE);
        }
        drop(status);
        *lock(&self.shared.resting) = resting;
    }

    fn check(&mut self, tracker: &SystemTracker) {
        self.clients
            .retain(|_, c| c.last_shot.is_some_and(|t| t.elapsed() < GONE));
        lock(&self.shared.status).retain(|name, _| self.clients.contains_key(name));
        lock(&self.shared.grid_status).retain(|name, _| self.clients.contains_key(name));
        if !self.shared.settings().enabled || self.shared.trial(Watch::Local).is_some() {
            return;
        }
        let mut clients: Vec<Client> = self
            .clients
            .iter()
            .map(|(character, c)| Client {
                character: character.clone(),
                system: tracker.system_of(character).map(str::to_string),
                threats: c.fresh().then(|| c.samples.count()).flatten(),
            })
            .collect();
        clients.sort_by(|a, b| a.character.cmp(&b.character));
        for alert in self.alerts.update(&clients, Instant::now()) {
            let body = if alert.known_system {
                format!(
                    "{} in {} ({})",
                    threats_label(alert.threats),
                    alert.place,
                    alert.characters.join(", ")
                )
            } else {
                format!(
                    "{} in {}'s Local",
                    threats_label(alert.threats),
                    alert.place
                )
            };
            println!("Local scan: danger in local: {body}");
            notify::send("Danger in local", &body, self.shared.settings().urgency);
            let stamp = LocalTime::now().file_stamp();
            for character in &alert.characters {
                if let Some((_, crop, flags)) = self
                    .clients
                    .get(character)
                    .and_then(|c| c.last_hit.as_ref())
                {
                    let name = format!("scan-local-{character}-{stamp}-alert");
                    save_region(&name, crop, flags, true);
                }
            }
        }
    }

    fn check_grid(&mut self, tracker: &SystemTracker) {
        if !self.shared.grid_settings().enabled || self.shared.trial(Watch::Grid).is_some() {
            return;
        }
        let mut clients: Vec<grid_alerts::Client> = self
            .clients
            .iter()
            .map(|(character, c)| grid_alerts::Client {
                character: character.clone(),
                system: tracker.system_of(character).map(str::to_string),
                tab: c.grid.tab.clone(),
                entries: c
                    .grid
                    .last_shot
                    .is_some_and(|t| t.elapsed() < GRID_CAPTURE + STALE)
                    .then(|| c.grid.samples.count())
                    .flatten(),
            })
            .collect();
        clients.sort_by(|a, b| a.character.cmp(&b.character));
        for alert in self.grid_alerts.update(&clients, Instant::now()) {
            let what = match &alert.tab {
                Some(tab) => format!("{} on {tab}", entries_label(alert.entries)),
                None => entries_label(alert.entries),
            };
            let body = if alert.known_system {
                format!(
                    "{what} in {} ({})",
                    alert.place,
                    alert.characters.join(", ")
                )
            } else {
                format!("{what}, {}'s grid", alert.place)
            };
            println!("Grid scan: new on grid: {body}");
            notify::send("New on grid", &body, self.shared.grid_settings().urgency);
            let stamp = LocalTime::now().file_stamp();
            for character in &alert.characters {
                if let Some((_, crop, boxes)) = self
                    .clients
                    .get(character)
                    .and_then(|c| c.grid.last_hit.as_ref())
                {
                    let name = format!("scan-grid-{character}-{stamp}-alert");
                    save_region(&name, crop, boxes, true);
                }
            }
        }
    }
}

/// A box in crop pixels as (x, y, width, height) in client window units.
fn to_client(f: &detect::Flag, (sx, sy): (f32, f32)) -> [f32; 4] {
    [
        f.x as f32 / sx,
        f.y as f32 / sy,
        f.width as f32 / sx,
        f.height as f32 / sy,
    ]
}

/// What an overview reading found, as boxes in its crop: the selected
/// tab's line, then each entry across the crop's `width`.
fn overview_marks(reading: &overview::Reading, width: u32) -> Vec<detect::Flag> {
    match reading {
        overview::Reading::NoTab => Vec::new(),
        overview::Reading::Tab { line, entries, .. } => std::iter::once(detect::Flag {
            x: line.x,
            y: line.y,
            width: line.width,
            height: 1,
        })
        .chain(entries.iter().map(|b| detect::Flag {
            x: 1,
            y: b.y,
            width: width.saturating_sub(2),
            height: b.height,
        }))
        .collect(),
    }
}

/// The tab strip above the selected tab's `line`, as tabs to set up.
fn strip_tabs(image: &RgbImage, line: &overview::Line, (sx, _): (f32, f32)) -> Vec<SeenTab> {
    let unit = |x: u32| (x as f32 / sx).round() as u32;
    overview::tab_labels(image, line)
        .iter()
        .filter_map(|l| {
            Some(SeenTab {
                label: overview::label(image, l)?,
                span: [unit(l.x), unit(l.x + l.width)],
                picture: overview::label_picture(image, l)?,
            })
        })
        .collect()
}

/// The tabs set up from `strip`, left to right: one saved before (the
/// same look) keeps its name and Alert tick.
pub fn merge_tabs(saved: &[OverviewTab], strip: &[SeenTab]) -> Vec<OverviewTab> {
    let mut left: Vec<&OverviewTab> = saved.iter().collect();
    strip
        .iter()
        .map(|t| {
            let old = left
                .iter()
                .enumerate()
                .filter_map(|(i, o)| Some((i, tab_label(o)?)))
                .filter(|(_, l)| l.matches(&t.label))
                .min_by_key(|(_, l)| l.distance(&t.label))
                .map(|(i, _)| left.remove(i));
            OverviewTab {
                name: old.map(|o| o.name.clone()).unwrap_or_default(),
                grid: t.label.grid_hex(),
                colour: t.label.colour,
                alert: old.is_some_and(|o| o.alert),
                version: overview::LABEL_VERSION,
                span: Some(t.span),
            }
        })
        .collect()
}

/// Which of the set-up `tabs` a selected tab's line is under: the one
/// whose label is over its `middle` (client window units from the
/// region's left), or the closest within `TAB_SLACK`.
fn tab_at(tabs: &[OverviewTab], middle: f32) -> Option<usize> {
    tabs.iter()
        .enumerate()
        .filter_map(|(i, t)| {
            let [l, r] = t.span?.map(|x| x as f32);
            Some((i, (l - middle).max(middle - r).max(0.0)))
        })
        .filter(|&(_, off)| off <= TAB_SLACK)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// A tab's name in alerts: its own, or "Tab N" counting from the left.
pub fn tab_name(tabs: &[OverviewTab], index: usize) -> String {
    match tabs.get(index).map(|t| t.name.trim()) {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => format!("Tab {}", index + 1),
    }
}

/// A saved tab's look; `None` when it was read another way (an older
/// Nicotine).
pub fn tab_label(t: &OverviewTab) -> Option<overview::Label> {
    (t.version == overview::LABEL_VERSION)
        .then(|| overview::Label::from_hex(&t.grid, t.colour))
        .flatten()
}

/// Whether new entries on the tab at `index` alert: the tabs ticked to
/// alert do; with none ticked, the first (leftmost) tab does.
fn alerts_on(tabs: &[OverviewTab], index: usize) -> bool {
    if tabs.iter().any(|t| t.alert) {
        tabs.get(index).is_some_and(|t| t.alert)
    } else {
        index == 0
    }
}

/// "1 entry", "3 entries".
pub fn entries_label(n: u32) -> String {
    match n {
        1 => "1 entry".to_string(),
        n => format!("{n} entries"),
    }
}

/// "1 threat", "3 threats".
pub fn threats_label(n: u32) -> String {
    match n {
        1 => "1 threat".to_string(),
        n => format!("{n} threats"),
    }
}

/// The scan directory, made if needed, without scans older than
/// `KEEP_SCANS`.
fn scan_files() -> Option<PathBuf> {
    let dir = scan_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("Scan: can't create {}: {e}", dir.display());
        return None;
    }
    prune_scans(&dir, KEEP_SCANS);
    Some(dir)
}

/// Delete the scans (`scan-*.png`) in `dir` last changed longer than
/// `keep` ago; anything else is left alone.
fn prune_scans(dir: &std::path::Path, keep: Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !(name.starts_with("scan-") && name.ends_with(".png")) {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > keep);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Save a client's frame, and its Local region with the hostile flags
/// boxed.
fn save_snapshot(
    character: &str,
    stamp: &str,
    full: &RgbImage,
    local: Option<&Crop>,
    flags: Option<Vec<detect::Flag>>,
) {
    let Some(dir) = scan_files() else {
        return;
    };
    let path = dir.join(format!("scan-frame-{character}-{stamp}.png"));
    match full.save(&path) {
        Ok(()) => println!("Scan: saved {}", path.display()),
        Err(e) => eprintln!("Scan: can't save {}: {e}", path.display()),
    }
    if let (
        Some(Crop {
            image: Some(crop), ..
        }),
        Some(flags),
    ) = (local, flags)
    {
        save_region(
            &format!("scan-local-{character}-{stamp}-snapshot"),
            crop,
            &flags,
            false,
        );
    }
}

/// Save a client's region with what was found in it boxed (hostile flags,
/// overview entries), as `<name>.png` in the scan directory; with `raw`,
/// also as it was, without the boxes, as `<name>-raw.png` (the boxes hide
/// pixels the detectors looked at).
fn save_region(name: &str, crop: &RgbImage, flags: &[detect::Flag], raw: bool) {
    let Some(dir) = scan_files() else {
        return;
    };
    if raw {
        let path = dir.join(format!("{name}-raw.png"));
        if let Err(e) = crop.save(&path) {
            eprintln!("Scan: can't save {}: {e}", path.display());
        }
    }
    let mut boxed = crop.clone();
    for f in flags {
        draw_box(&mut boxed, f);
    }
    let path = dir.join(format!("{name}.png"));
    match boxed.save(&path) {
        Ok(()) => println!("Scan: saved {} ({} boxed)", path.display(), flags.len()),
        Err(e) => eprintln!("Scan: can't save {}: {e}", path.display()),
    }
}

/// A 1 px cyan outline one pixel outside `f`, clipped to the image.
fn draw_box(img: &mut RgbImage, f: &detect::Flag) {
    let cyan = image::Rgb([0, 255, 255]);
    let (w, h) = (img.width() as i64, img.height() as i64);
    let (x0, y0) = (f.x as i64 - 1, f.y as i64 - 1);
    let (x1, y1) = (f.x as i64 + f.width as i64, f.y as i64 + f.height as i64);
    let mut put = |x: i64, y: i64| {
        if (0..w).contains(&x) && (0..h).contains(&y) {
            img.put_pixel(x as u32, y as u32, cyan);
        }
    };
    for x in x0..=x1 {
        put(x, y0);
        put(x, y1);
    }
    for y in y0..=y1 {
        put(x0, y);
        put(x1, y);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(name: &str, label: overview::Label, alert: bool, version: u32) -> OverviewTab {
        OverviewTab {
            name: name.into(),
            grid: label.grid_hex(),
            colour: label.colour,
            alert,
            version,
            span: None,
        }
    }

    #[test]
    fn prunes_only_old_scans() {
        let dir = std::env::temp_dir().join(format!("nicotine-prune-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in [
            "scan-grid-A-x-alert.png",
            "scan-frame-A-x.png",
            "notes.txt",
            "other.png",
        ] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        // Nothing is older than an hour: all kept.
        prune_scans(&dir, Duration::from_secs(3600));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 4);
        // Everything is older than nothing: only the scans go.
        std::thread::sleep(Duration::from_millis(20));
        prune_scans(&dir, Duration::from_millis(1));
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["notes.txt", "other.png"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tabs_set_up_keep_their_names_and_are_found_by_place() {
        let look = |bits, colour| overview::Label { bits, colour };
        let combat = look([u64::MAX, 0, u64::MAX, 0], [230, 90, 90]);
        let targets = look([u64::MAX, u64::MAX, 0, 0], [230, 230, 60]);
        let friendly = look([0, u64::MAX, 0, u64::MAX], [90, 180, 230]);
        let seen = |label, span| SeenTab {
            label,
            span,
            picture: RgbImage::new(1, 1),
        };
        let strip = [
            seen(combat, [10, 50]),
            seen(targets, [70, 110]),
            seen(friendly, [130, 170]),
        ];
        let v = overview::LABEL_VERSION;
        // Named before: Friendly ticked, and Combat by an older Nicotine.
        let saved = [
            tab("Friendly", friendly, true, v),
            tab("Combat", combat, true, 0),
        ];
        let tabs = merge_tabs(&saved, &strip);
        let names: Vec<String> = (0..3).map(|i| tab_name(&tabs, i)).collect();
        assert_eq!(names, ["Tab 1", "Tab 2", "Friendly"]);
        assert_eq!(
            tabs.iter().map(|t| t.alert).collect::<Vec<_>>(),
            [false, false, true]
        );
        assert_eq!(tabs[1].span, Some([70, 110]));
        assert_eq!(tab_label(&tabs[1]), Some(targets));
        // The tab over the line's middle, a little off its label too; not
        // between two tabs.
        assert_eq!(tab_at(&tabs, 30.0), Some(0));
        assert_eq!(tab_at(&tabs, 115.0), Some(1));
        assert_eq!(tab_at(&tabs, 60.0), None);
        assert_eq!(tab_at(&tabs, 300.0), None);
        // Friendly ticked: only it alerts. None ticked: the first one.
        assert!(alerts_on(&tabs, 2) && !alerts_on(&tabs, 0));
        let mut none = tabs.clone();
        none[2].alert = false;
        assert!(alerts_on(&none, 0) && !alerts_on(&none, 1));
    }
}
