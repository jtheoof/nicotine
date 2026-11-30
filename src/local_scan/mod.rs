//! Local threats: watch the Local member list of every EVE client and
//! warn when someone who isn't friendly is in a character's system.
//!
//! - `systems` knows which system each character is in, from the Local
//!   chat logs.
//! - `capture_wayland` grabs one client's frame per system every
//!   `CAPTURE` or so (the clients of a system take turns) and crops
//!   the region (`[local_scan] region`, or a per-character one from
//!   `[local_scan.regions]`), scaled to the client's frame size.
//! - `detect` counts the hostile standing flags in the crop.
//! - `alerts` turns the counts into one notification per system, and a
//!   new one when more threats show up.
//! - `picker` is the box the user drags over a client's Local member
//!   list to set the region (the panel's Threats tab opens it). While it
//!   is open the scanner looks at the box instead, and the box shows
//!   what it finds.
//!
//! Notify-only: nothing is ever sent to the clients.
//!
//! A snapshot (Threats tab, or `nicotine local-scan-snapshot`) saves every
//! client's next frame, and the region with the flags it counted boxed,
//! under `$XDG_STATE_HOME/nicotine/local-scan`.

pub mod alerts;
#[cfg(unix)]
mod capture_wayland;
pub mod detect;
#[cfg(unix)]
pub mod picker;
pub mod systems;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use image::RgbImage;

use crate::config::{Config, LocalScanSettings, ScanRegion};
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
/// How often the config, the systems and the alerts are checked.
const CHECK: Duration = Duration::from_secs(1);
/// A client with no frame for this long is blind: it doesn't count.
pub const STALE: Duration = Duration::from_secs(5);
/// A client with no frame for this long is gone (closed).
const GONE: Duration = Duration::from_secs(60);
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

/// What the scanner last saw in one client.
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

/// State the scanner shares with the capture thread, the region picker
/// and the panel.
pub struct Shared {
    settings: Mutex<LocalScanSettings>,
    /// The picker's box while it is open: looked at instead of the
    /// configured regions, and no alerts are sent.
    trial: Mutex<Option<ScanRegion>>,
    status: Mutex<HashMap<String, ClientStatus>>,
    /// Set by a snapshot request; the grabber sends every client's
    /// whole frame with its next shot.
    snapshot: AtomicBool,
    /// The capture thread is running.
    capturing: AtomicBool,
    /// Characters the grabber skips this round: every client in a system
    /// sees the same Local, so one of them at a time is enough.
    resting: Mutex<HashSet<String>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    pub fn settings(&self) -> LocalScanSettings {
        lock(&self.settings).clone()
    }

    pub fn trial(&self) -> Option<ScanRegion> {
        *lock(&self.trial)
    }

    #[cfg_attr(not(unix), allow(dead_code))] // set by the Wayland picker
    pub fn set_trial(&self, region: Option<ScanRegion>) {
        *lock(&self.trial) = region;
    }

    /// Every client's latest status, by character.
    pub fn status(&self) -> HashMap<String, ClientStatus> {
        lock(&self.status).clone()
    }

    pub fn capturing(&self) -> bool {
        self.capturing.load(Ordering::Relaxed)
    }

    /// The region to crop in `character`'s client right now.
    #[cfg_attr(not(unix), allow(dead_code))] // only the Wayland grabber crops
    fn region_for(&self, character: &str) -> Option<(ScanRegion, bool)> {
        if let Some(trial) = self.trial() {
            return Some((trial, true));
        }
        self.settings().region_for(character).map(|r| (r, false))
    }

    /// Whether `character`'s client sits this round out.
    #[cfg_attr(not(unix), allow(dead_code))]
    fn resting(&self, character: &str) -> bool {
        lock(&self.resting).contains(character)
    }

    /// Whether frames are wanted at all.
    #[cfg_attr(not(unix), allow(dead_code))]
    fn wanted(&self) -> bool {
        self.settings().enabled || self.trial().is_some()
    }
}

/// One client frame.
pub struct Shot {
    pub character: String,
    /// The frame's size in pixels.
    pub size: (u32, u32),
    /// The region; `None` when no region is set or it misses the frame.
    pub crop: Option<RgbImage>,
    /// Frame pixels per client window unit, in x and y.
    pub scale: (f32, f32),
    /// The crop is the picker's box, not a configured region.
    pub trial: bool,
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

/// Where snapshots go.
pub fn snapshot_dir() -> PathBuf {
    #[cfg(unix)]
    let base = crate::paths::log_dir();
    #[cfg(not(unix))]
    let base = std::env::temp_dir().join("nicotine");
    base.join("local-scan")
}

/// Start the scanner in the background.
pub fn spawn(config: &Config) {
    let eve_settings_dir = config.eve_settings_dir.clone();
    let shared = Arc::new(Shared {
        settings: Mutex::new(config.local_scan.clone()),
        trial: Mutex::new(None),
        status: Mutex::new(HashMap::new()),
        snapshot: AtomicBool::new(false),
        capturing: AtomicBool::new(false),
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
    last_shot: Option<Instant>,
    /// Logged that the region misses the frame, once per frame size.
    warned_size: Option<(u32, u32)>,
    /// The region with the most hostile flags over the last `HOLD` (when,
    /// the crop, its flags): saved when an alert fires, to show what it
    /// was about.
    last_hit: Option<(Instant, RgbImage, Vec<detect::Flag>)>,
    /// See `ClientStatus::fresh_for`.
    fresh_for: Duration,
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
    /// System -> rounds so far, to rotate which of its clients is captured.
    turns: HashMap<String, usize>,
}

impl Scanner {
    fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            clients: HashMap::new(),
            alerts: Alerts::default(),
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
        loop {
            if last_reload.elapsed() >= RELOAD {
                last_reload = Instant::now();
                if let Ok(config) = Config::load() {
                    *lock(&self.shared.settings) = config.local_scan;
                }
            }
            if !capture_tried && (self.shared.settings().enabled || self.shared.trial().is_some()) {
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

            if last_check.elapsed() >= CHECK {
                last_check = Instant::now();
                for change in tracker.poll() {
                    println!("Local scan: {} is in {}", change.character, change.system);
                    if let Some(s) = lock(&self.shared.status).get_mut(&change.character) {
                        s.system = Some(change.system.clone());
                    }
                }
                self.check(&tracker);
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
                println!("Local scan: capturing each system's Local about 3 times a second");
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
        let flags = shot.crop.as_ref().map(detect::hostile_flags);
        match &flags {
            // The picker's box doesn't feed the alerts.
            Some(_) if shot.trial => state.samples.clear(),
            Some(flags) => {
                state.samples.push(now, flags.len() as u32);
                state.warned_size = None;
                let better = match &state.last_hit {
                    Some((at, _, best)) => flags.len() >= best.len() || at.elapsed() > HOLD,
                    None => true,
                };
                if let (false, true, Some(crop)) = (flags.is_empty(), better, &shot.crop) {
                    state.last_hit = Some((now, crop.clone(), flags.clone()));
                }
            }
            None => {
                state.samples.clear();
                if state.warned_size != Some(shot.size) {
                    state.warned_size = Some(shot.size);
                    eprintln!(
                        "Local scan '{}': no region inside its {}x{} frame",
                        shot.character, shot.size.0, shot.size.1
                    );
                }
            }
        }
        let (sx, sy) = shot.scale;
        lock(&self.shared.status).insert(
            shot.character.clone(),
            ClientStatus {
                system: tracker.system_of(&shot.character).map(str::to_string),
                threats: flags.as_ref().map(|f| f.len() as u32),
                flags: flags
                    .iter()
                    .flatten()
                    .map(|f| {
                        [
                            f.x as f32 / sx,
                            f.y as f32 / sy,
                            f.width as f32 / sx,
                            f.height as f32 / sy,
                        ]
                    })
                    .collect(),
                last_shot: now,
                fresh_for: state.fresh_for.max(STALE),
            },
        );
        if let Some(full) = &shot.full {
            save_snapshot(&shot.character, full, shot.crop.as_ref(), flags.as_deref());
        }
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
        let trial = self.shared.trial().is_some();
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
        if !self.shared.settings().enabled || self.shared.trial().is_some() {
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
            notify::send("Danger in local", &body, Urgency::Critical);
            for character in &alert.characters {
                if let Some((_, crop, flags)) = self
                    .clients
                    .get(character)
                    .and_then(|c| c.last_hit.as_ref())
                {
                    save_region(&format!("alert-{character}"), crop, flags);
                }
            }
        }
    }
}

/// "1 threat", "3 threats".
pub fn threats_label(n: u32) -> String {
    match n {
        1 => "1 threat".to_string(),
        n => format!("{n} threats"),
    }
}

/// Save a client's frame, and its region with the hostile flags boxed.
fn save_snapshot(
    character: &str,
    full: &RgbImage,
    crop: Option<&RgbImage>,
    flags: Option<&[detect::Flag]>,
) {
    let dir = snapshot_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("Local scan: can't create {}: {e}", dir.display());
        return;
    }
    let path = dir.join(format!("{character}.png"));
    match full.save(&path) {
        Ok(()) => println!("Local scan: saved {}", path.display()),
        Err(e) => eprintln!("Local scan: can't save {}: {e}", path.display()),
    }
    if let (Some(crop), Some(flags)) = (crop, flags) {
        save_region(&format!("{character}-region"), crop, flags);
    }
}

/// Save a client's region with the hostile flags boxed, as `<name>.png`
/// in the snapshot directory.
fn save_region(name: &str, crop: &RgbImage, flags: &[detect::Flag]) {
    let dir = snapshot_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("Local scan: can't create {}: {e}", dir.display());
        return;
    }
    let mut boxed = crop.clone();
    for f in flags {
        draw_box(&mut boxed, f);
    }
    let path = dir.join(format!("{name}.png"));
    match boxed.save(&path) {
        Ok(()) => println!(
            "Local scan: saved {} ({} hostile flag(s))",
            path.display(),
            flags.len()
        ),
        Err(e) => eprintln!("Local scan: can't save {}: {e}", path.display()),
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
