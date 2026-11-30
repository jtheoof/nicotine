//! The region picker: a box drawn over an EVE client that the user drags
//! over the Local member list's standing flags, or over the
//! overview's tabs and first columns, resizes by its edges, then applies.
//!
//! One full-output layer surface (transparent, on the overlay layer, so
//! it is above fullscreen clients) holds the box as a subsurface: moving
//! the box only moves the subsurface, and only the box is redrawn. The
//! surface takes input only over the box and its title strip, so the
//! client underneath stays usable.
//!
//! While the picker is open its watcher looks at the box (in every
//! client: they share one layout) and the box outlines what it finds in
//! the client under it (flags; the selected tab's line and the entries),
//! with the count in the strip. Apply hands
//! the region, relative to that client's window and with the window's
//! size, to the panel, which saves it.
//!
//! Hyprland only: window geometry comes from `hyprctl`.

use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde_json::Value;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat, delegate_shm, delegate_subcompositor,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        pointer::{
            CursorIcon, PointerEvent, PointerEventKind, PointerHandler, ThemeSpec, ThemedPointer,
        },
        Capability, SeatHandler, SeatState,
    },
    shell::{
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
        WaylandSurface,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
    subcompositor::SubcompositorState,
};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{
        wl_output::{self, WlOutput},
        wl_pointer::WlPointer,
        wl_seat::WlSeat,
        wl_shm,
        wl_subsurface::WlSubsurface,
        wl_surface::WlSurface,
    },
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};

use super::{threats_label, Shared, Watch, STALE};
use crate::config::ScanRegion;
use crate::text_render::{self, Antialias, TextFont, TextMask};

/// Height of the title strip above the box.
const STRIP_H: i32 = 24;
/// The strip is at least this wide, even over a narrow box.
const STRIP_MIN_W: i32 = 340;
const BUTTON_W: i32 = 64;
/// Pointer this close to an edge (inside or out) resizes.
const EDGE: i32 = 6;
const MIN_SIZE: i32 = 8;
const TEXT_EM: f32 = 13.0;
const TICK: Duration = Duration::from_millis(50);
/// How often the client geometry and the scan status are refreshed.
const REFRESH: Duration = Duration::from_millis(500);
const BTN_LEFT: u32 = 0x110;

const STRIP_BG: (u8, u8, u8) = (0x2e, 0x34, 0x40);
const APPLY_BG: (u8, u8, u8) = (0x5e, 0x81, 0xac);
const CANCEL_BG: (u8, u8, u8) = (0x4c, 0x56, 0x6a);
const TEXT: (u8, u8, u8) = (0xec, 0xef, 0xf4);
const BORDER: (u8, u8, u8) = (0xec, 0xef, 0xf4);
const FLAG: (u8, u8, u8) = (0x00, 0xff, 0xff);

/// What the panel can tell an open picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerCommand {
    Apply,
    Cancel,
}

static PICKER: Mutex<Option<Sender<PickerCommand>>> = Mutex::new(None);

/// Whether a picker is open.
pub fn is_open() -> bool {
    PICKER.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// Apply or cancel the open picker.
pub fn send(cmd: PickerCommand) {
    if let Some(tx) = PICKER.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = tx.send(cmd);
    }
}

/// A rectangle in global (all-monitor) logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }

    fn intersect(&self, o: &Rect) -> Option<Rect> {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = (self.x + self.w).min(o.x + o.w);
        let y1 = (self.y + self.h).min(o.y + o.h);
        (x1 > x0 && y1 > y0).then(|| Rect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        })
    }
}

/// An EVE client window, from `hyprctl clients`.
#[derive(Debug, Clone, PartialEq)]
struct Win {
    character: String,
    rect: Rect,
    monitor: String,
    /// On its monitor's active workspace and mapped.
    visible: bool,
    /// 0 for the focused window, higher for older focus.
    focus: i64,
}

/// A monitor, from `hyprctl monitors`.
#[derive(Debug, Clone, PartialEq)]
struct Monitor {
    name: String,
    rect: Rect,
}

fn hyprctl_json(what: &str) -> Result<Value> {
    let out = Command::new("hyprctl")
        .args([what, "-j"])
        .output()
        .context("run hyprctl")?;
    serde_json::from_slice(&out.stdout).with_context(|| format!("parse hyprctl {what}"))
}

fn int(v: &Value, key: &str) -> i64 {
    v.get(key).and_then(Value::as_i64).unwrap_or(0)
}

fn pair(v: &Value, key: &str) -> (i32, i32) {
    let a = v.get(key).and_then(Value::as_array);
    let at = |i| {
        a.and_then(|a| a.get(i))
            .and_then(Value::as_i64)
            .unwrap_or(0) as i32
    };
    (at(0), at(1))
}

/// Monitors and EVE windows, from `hyprctl` JSON.
fn parse_layout(monitors: &Value, clients: &Value) -> (Vec<Monitor>, Vec<Win>) {
    let mut mons = Vec::new();
    // Monitor id -> (name, active workspace ids).
    let mut active: Vec<(i64, String, [i64; 2])> = Vec::new();
    for m in monitors.as_array().into_iter().flatten() {
        let name = m
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let scale = m
            .get("scale")
            .and_then(Value::as_f64)
            .unwrap_or(1.0)
            .max(0.1);
        let (w, h) = (
            int(m, "width") as f64 / scale,
            int(m, "height") as f64 / scale,
        );
        mons.push(Monitor {
            name: name.clone(),
            rect: Rect {
                x: int(m, "x") as i32,
                y: int(m, "y") as i32,
                w: w.round() as i32,
                h: h.round() as i32,
            },
        });
        let ws = |k: &str| m.get(k).map(|w| int(w, "id")).unwrap_or(i64::MIN);
        active.push((
            int(m, "id"),
            name,
            [ws("activeWorkspace"), ws("specialWorkspace")],
        ));
    }
    let mut wins = Vec::new();
    for c in clients.as_array().into_iter().flatten() {
        let title = c.get("title").and_then(Value::as_str).unwrap_or("");
        let Some(character) = title.strip_prefix("EVE - ") else {
            continue;
        };
        let (x, y) = pair(c, "at");
        let (w, h) = pair(c, "size");
        let workspace = c.get("workspace").map(|w| int(w, "id")).unwrap_or(i64::MIN);
        let mon = active.iter().find(|(id, _, _)| *id == int(c, "monitor"));
        let mapped = c.get("mapped").and_then(Value::as_bool).unwrap_or(true);
        let hidden = c.get("hidden").and_then(Value::as_bool).unwrap_or(false);
        wins.push(Win {
            character: character.to_string(),
            rect: Rect { x, y, w, h },
            monitor: mon.map(|(_, n, _)| n.clone()).unwrap_or_default(),
            visible: mapped && !hidden && mon.is_some_and(|(_, _, ws)| ws.contains(&workspace)),
            focus: c
                .get("focusHistoryID")
                .and_then(Value::as_i64)
                .unwrap_or(i64::MAX),
        });
    }
    (mons, wins)
}

fn layout() -> Result<(Vec<Monitor>, Vec<Win>)> {
    Ok(parse_layout(
        &hyprctl_json("monitors")?,
        &hyprctl_json("clients")?,
    ))
}

/// The visible EVE window the point is over, the most recently focused
/// first; or, with no point, the most recently focused visible one.
fn window_at(wins: &[Win], point: Option<(i32, i32)>) -> Option<&Win> {
    wins.iter()
        .filter(|w| w.visible)
        .filter(|w| point.is_none_or(|(x, y)| w.rect.contains(x, y)))
        .min_by_key(|w| w.focus)
}

/// The box in global pixels for `region` on `win`.
fn box_for(region: &ScanRegion, win: &Rect) -> Rect {
    let (sx, sy) = match region.client {
        Some([cw, ch]) if cw > 0 && ch > 0 => (win.w as f64 / cw as f64, win.h as f64 / ch as f64),
        _ => (1.0, 1.0),
    };
    Rect {
        x: win.x + (region.x as f64 * sx).round() as i32,
        y: win.y + (region.y as f64 * sy).round() as i32,
        w: ((region.width as f64 * sx).round() as i32).max(MIN_SIZE),
        h: ((region.height as f64 * sy).round() as i32).max(MIN_SIZE),
    }
}

/// The part of `b` over `win`, as a region of that window.
fn region_for(b: &Rect, win: &Rect) -> Option<ScanRegion> {
    let r = b.intersect(win)?;
    Some(ScanRegion {
        x: (r.x - win.x) as u32,
        y: (r.y - win.y) as u32,
        width: r.w as u32,
        height: r.h as u32,
        client: Some([win.w as u32, win.h as u32]),
        tab_line: None,
    })
}

/// A starting box when no region is saved: for Local, a narrow column on
/// the left third of the window, where EVE's chat windows usually sit;
/// for the overview, a column at the top right, where it usually sits.
fn default_box(watch: Watch, win: &Rect) -> Rect {
    match watch {
        Watch::Local => Rect {
            x: win.x + win.w / 10,
            y: win.y + win.h / 3,
            w: 40,
            h: win.h / 3,
        },
        Watch::Grid => Rect {
            x: win.x + win.w * 3 / 4,
            y: win.y + win.h / 10,
            w: win.w / 5,
            h: win.h / 3,
        },
    }
}

/// What a point on the picker does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    Nothing,
    Apply,
    Cancel,
    Move,
    Resize {
        left: bool,
        right: bool,
        top: bool,
        bottom: bool,
    },
}

/// The title strip and its two buttons, for a box.
fn strip_layout(b: &Rect) -> (Rect, Rect, Rect) {
    let strip = Rect {
        x: b.x,
        y: b.y - STRIP_H,
        w: b.w.max(STRIP_MIN_W),
        h: STRIP_H,
    };
    let cancel = Rect {
        x: strip.x + strip.w - BUTTON_W - 2,
        y: strip.y + 2,
        w: BUTTON_W,
        h: STRIP_H - 4,
    };
    let apply = Rect {
        x: cancel.x - BUTTON_W - 4,
        ..cancel
    };
    (strip, apply, cancel)
}

fn hit(b: &Rect, px: i32, py: i32) -> Hit {
    let (strip, apply, cancel) = strip_layout(b);
    if apply.contains(px, py) {
        return Hit::Apply;
    }
    if cancel.contains(px, py) {
        return Hit::Cancel;
    }
    if strip.contains(px, py) {
        return Hit::Move;
    }
    let outer = Rect {
        x: b.x - EDGE,
        y: b.y - EDGE,
        w: b.w + 2 * EDGE,
        h: b.h + 2 * EDGE,
    };
    if !outer.contains(px, py) {
        return Hit::Nothing;
    }
    let left = px < b.x + EDGE;
    let right = px >= b.x + b.w - EDGE;
    let top = py < b.y + EDGE;
    let bottom = py >= b.y + b.h - EDGE;
    if left || right || top || bottom {
        Hit::Resize {
            left,
            right: right && !left,
            top,
            bottom: bottom && !top,
        }
    } else {
        Hit::Move
    }
}

/// `start` dragged by (`dx`, `dy`) from a `hit`.
fn dragged(start: &Rect, hit: Hit, dx: i32, dy: i32) -> Rect {
    let mut r = *start;
    match hit {
        Hit::Move => {
            r.x += dx;
            r.y += dy;
        }
        Hit::Resize {
            left,
            right,
            top,
            bottom,
        } => {
            if left {
                let dx = dx.min(start.w - MIN_SIZE);
                r.x += dx;
                r.w -= dx;
            }
            if right {
                r.w = (start.w + dx).max(MIN_SIZE);
            }
            if top {
                let dy = dy.min(start.h - MIN_SIZE);
                r.y += dy;
                r.h -= dy;
            }
            if bottom {
                r.h = (start.h + dy).max(MIN_SIZE);
            }
        }
        _ => {}
    }
    r
}

fn cursor_for(hit: Hit) -> CursorIcon {
    match hit {
        Hit::Apply | Hit::Cancel => CursorIcon::Pointer,
        Hit::Move => CursorIcon::Move,
        Hit::Resize {
            left,
            right,
            top,
            bottom,
        } => match (left, right, top, bottom) {
            (true, _, true, _) | (_, true, _, true) => CursorIcon::NwseResize,
            (true, _, _, true) | (_, true, true, _) => CursorIcon::NeswResize,
            (true, _, _, _) | (_, true, _, _) => CursorIcon::EwResize,
            _ => CursorIcon::NsResize,
        },
        Hit::Nothing => CursorIcon::Default,
    }
}

/// Open the picker for `watch` over the most recently focused visible EVE
/// client, with `saved` as the starting box. `done` gets the region on
/// Apply, `None` on Cancel.
pub fn open(
    shared: Arc<Shared>,
    watch: Watch,
    saved: Option<ScanRegion>,
    done: impl FnOnce(Option<ScanRegion>) + Send + 'static,
) -> Result<(), String> {
    if is_open() {
        return Ok(());
    }
    let (monitors, wins) = layout().map_err(|e| format!("{e:#}"))?;
    let win = window_at(&wins, None)
        .cloned()
        .ok_or("Put an EVE client on screen first.")?;
    let monitor = monitors
        .iter()
        .find(|m| m.name == win.monitor)
        .cloned()
        .ok_or("Can't find the EVE client's monitor.")?;
    let start = saved
        .map(|r| box_for(&r, &win.rect))
        .unwrap_or_else(|| default_box(watch, &win.rect));
    let (tx, rx) = mpsc::channel();
    *PICKER.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    std::thread::Builder::new()
        .name("local-scan-picker".into())
        .spawn(move || {
            let result = match Picker::connect(shared.clone(), watch, rx, monitor, win, start) {
                Ok((mut queue, mut picker)) => match picker.run(&mut queue) {
                    Ok(r) => r,
                    Err(e) => {
                        eprintln!("Local scan: region picker failed: {e:#}");
                        None
                    }
                },
                Err(e) => {
                    eprintln!("Local scan: can't open the region picker: {e:#}");
                    None
                }
            };
            shared.set_trial(watch, None);
            *PICKER.lock().unwrap_or_else(|e| e.into_inner()) = None;
            done(result);
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

struct Drag {
    hit: Hit,
    from: (i32, i32),
    start: Rect,
}

/// The full-output layer surface and the box's subsurface.
struct Surfaces {
    layer: LayerSurface,
    viewport: WpViewport,
    sub_surface: WlSurface,
    subsurface: WlSubsurface,
}

struct Picker {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor: CompositorState,
    shm: Shm,
    subcompositor: SubcompositorState,
    layer_shell: LayerShell,
    viewporter: WpViewporter,
    conn: Connection,
    pool: SlotPool,
    /// Created once the outputs are known (see `run`).
    surfaces: Option<Surfaces>,
    pointer: Option<ThemedPointer>,
    configured: bool,
    shared: Arc<Shared>,
    watch: Watch,
    cmds: Receiver<PickerCommand>,
    monitor: Monitor,
    win: Win,
    rect: Rect,
    drag: Option<Drag>,
    pointer_at: (i32, i32),
    font: TextFont,
    last_refresh: Instant,
    dirty: bool,
    /// Set when done: the region on Apply, `None` on Cancel.
    result: Option<Option<ScanRegion>>,
}

impl Picker {
    fn connect(
        shared: Arc<Shared>,
        watch: Watch,
        cmds: Receiver<PickerCommand>,
        monitor: Monitor,
        win: Win,
        rect: Rect,
    ) -> Result<(EventQueue<Self>, Self)> {
        let conn = Connection::connect_to_env().context("connect to Wayland display")?;
        let (globals, queue) = registry_queue_init::<Self>(&conn).context("registry init")?;
        let qh = queue.handle();
        let compositor = CompositorState::bind(&globals, &qh).context("wl_compositor")?;
        let subcompositor =
            SubcompositorState::bind(compositor.wl_compositor().clone(), &globals, &qh)
                .context("wl_subcompositor")?;
        let shm = Shm::bind(&globals, &qh).context("wl_shm")?;
        let layer_shell = LayerShell::bind(&globals, &qh).context("zwlr_layer_shell_v1")?;
        let viewporter: WpViewporter = globals
            .bind(&qh, 1..=1, ())
            .context("compositor lacks wp_viewporter")?;
        let output_state = OutputState::new(&globals, &qh);
        let registry_state = RegistryState::new(&globals);
        let seat_state = SeatState::new(&globals, &qh);
        let pool = SlotPool::new(1024 * 1024, &shm).context("shm pool")?;

        let picker = Picker {
            registry_state,
            seat_state,
            output_state,
            compositor,
            shm,
            subcompositor,
            layer_shell,
            viewporter,
            conn,
            pool,
            surfaces: None,
            pointer: None,
            configured: false,
            shared,
            watch,
            cmds,
            monitor,
            win,
            rect,
            drag: None,
            pointer_at: (0, 0),
            font: TextFont::bundled(),
            last_refresh: Instant::now() - REFRESH,
            dirty: true,
            result: None,
        };
        Ok((queue, picker))
    }

    fn run(&mut self, queue: &mut EventQueue<Self>) -> Result<Option<ScanRegion>> {
        // Put the surface on the client's output, now that the outputs'
        // names are known.
        queue.roundtrip(self).context("roundtrip")?;
        let output = self
            .output_state
            .outputs()
            .find(|o| {
                self.output_state
                    .info(o)
                    .and_then(|i| i.name)
                    .is_some_and(|n| n == self.monitor.name)
            })
            .with_context(|| format!("no Wayland output named {}", self.monitor.name))?;
        let qh = queue.handle();
        let surface = self.compositor.create_surface(&qh);
        let layer = self.layer_shell.create_layer_surface(
            &qh,
            surface,
            Layer::Overlay,
            Some(match self.watch {
                Watch::Local => "nicotine-local-region",
                Watch::Grid => "nicotine-grid-region",
            }),
            Some(&output),
        );
        layer.set_anchor(Anchor::TOP | Anchor::LEFT | Anchor::RIGHT | Anchor::BOTTOM);
        // -1: cover the whole output, bars included, so its origin is the
        // monitor's.
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        let viewport = self.viewporter.get_viewport(layer.wl_surface(), &qh, ());
        let (subsurface, sub_surface) = self
            .subcompositor
            .create_subsurface(layer.wl_surface().clone(), &qh);
        subsurface.set_desync();
        // The box takes no input itself: the layer surface gets it all.
        if let Ok(region) = Region::new(&self.compositor) {
            sub_surface.set_input_region(Some(region.wl_region()));
        }
        layer.commit();
        self.surfaces = Some(Surfaces {
            layer,
            viewport,
            sub_surface,
            subsurface,
        });
        loop {
            queue.flush().context("flush")?;
            queue.dispatch_pending(self).context("dispatch")?;
            if let Some(guard) = queue.prepare_read() {
                use std::os::fd::AsFd;
                let fd = guard.connection_fd();
                let mut fds = [nix::poll::PollFd::new(
                    fd.as_fd(),
                    nix::poll::PollFlags::POLLIN,
                )];
                let readable = matches!(
                    nix::poll::poll(&mut fds, nix::poll::PollTimeout::from(TICK.as_millis() as u16)),
                    Ok(n) if n > 0
                );
                if readable {
                    let _ = guard.read();
                }
            }
            queue.dispatch_pending(self).context("dispatch")?;
            while let Ok(cmd) = self.cmds.try_recv() {
                self.finish(cmd);
            }
            if let Some(result) = self.result {
                return Ok(result);
            }
            if self.last_refresh.elapsed() >= REFRESH {
                self.last_refresh = Instant::now();
                self.refresh();
                self.dirty = true;
            }
            if self.dirty && self.configured {
                self.dirty = false;
                self.draw();
            }
        }
    }

    fn finish(&mut self, cmd: PickerCommand) {
        self.result = Some(match cmd {
            PickerCommand::Apply => {
                let region = region_for(&self.rect, &self.win.rect);
                // The overview's tabs, as read in the box, are set up:
                // where they are and what they look like.
                match (self.watch, region) {
                    (Watch::Grid, Some(r)) => {
                        let (r, n) = self.shared.set_up_tabs(&self.win.character, r);
                        println!("Grid scan: {n} overview tab(s) set up in the new region");
                        Some(r)
                    }
                    _ => region,
                }
            }
            PickerCommand::Cancel => None,
        });
    }

    /// Follow the client under the box (it may move, or the box may be
    /// dragged onto another one) and tell the scanner where to look.
    fn refresh(&mut self) {
        if let Ok((_, wins)) = layout() {
            let center = (self.rect.x + self.rect.w / 2, self.rect.y + self.rect.h / 2);
            if let Some(w) = window_at(&wins, Some(center)) {
                self.win = w.clone();
            } else if let Some(w) = wins.iter().find(|w| w.character == self.win.character) {
                self.win = w.clone();
            }
        }
        self.shared
            .set_trial(self.watch, region_for(&self.rect, &self.win.rect));
    }

    /// Keep the box (and its strip) on the monitor.
    fn clamp(&self, mut r: Rect) -> Rect {
        let m = self.monitor.rect;
        r.w = r.w.min(m.w);
        r.h = r.h.min(m.h - STRIP_H);
        r.x = r.x.clamp(m.x, m.x + m.w - r.w);
        r.y = r.y.clamp(m.y + STRIP_H, m.y + m.h - r.h);
        r
    }

    fn status_text(&self) -> String {
        if self.rect.intersect(&self.win.rect).is_none() {
            return "Move the box over an EVE client".into();
        }
        let name = &self.win.character;
        let seen = match self.watch {
            Watch::Local => match self.shared.status().get(name) {
                Some(s) if s.last_shot.elapsed() < STALE => Some(s.threats.map(threats_label)),
                _ => None,
            },
            Watch::Grid => match self.shared.grid_status().get(name) {
                Some(s) if s.fresh() => Some(Some(match s.picked {
                    0 => s.view.describe(),
                    1 => format!("{} · 1 tab", s.view.describe()),
                    n => format!("{} · {n} tabs", s.view.describe()),
                })),
                _ => None,
            },
        };
        match seen {
            Some(Some(what)) => format!("{name}: {what}"),
            Some(None) => format!("{name}: box outside the frame"),
            None => format!("{name}: waiting for frames…"),
        }
    }

    /// What the scanner found in the client under the box, as (x, y,
    /// width, height) relative to the region, in client window units.
    fn marks(&self) -> Option<Vec<[f32; 4]>> {
        let name = &self.win.character;
        match self.watch {
            Watch::Local => self
                .shared
                .status()
                .remove(name)
                .filter(|s| s.last_shot.elapsed() < STALE)
                .map(|s| s.flags),
            Watch::Grid => self
                .shared
                .grid_status()
                .remove(name)
                .filter(|s| s.fresh())
                .map(|s| s.marks),
        }
    }

    fn draw(&mut self) {
        let status = self.status_text();
        let flags: Vec<[f32; 4]> = match (region_for(&self.rect, &self.win.rect), self.marks()) {
            (Some(region), Some(marks)) => {
                // Region origin in box coordinates (below the strip).
                let ox = (self.win.rect.x + region.x as i32 - self.rect.x) as f32;
                let oy = (self.win.rect.y + region.y as i32 - self.rect.y + STRIP_H) as f32;
                marks
                    .iter()
                    .map(|f| [ox + f[0], oy + f[1], f[2], f[3]])
                    .collect()
            }
            _ => Vec::new(),
        };
        let Some(surfaces) = &self.surfaces else {
            return;
        };
        let (w, h) = (self.rect.w.max(STRIP_MIN_W), self.rect.h + STRIP_H);
        let stride = w * 4;
        let Ok((buffer, canvas)) = self
            .pool
            .create_buffer(w, h, stride, wl_shm::Format::Argb8888)
        else {
            eprintln!("Local scan: picker buffer allocation failed");
            return;
        };
        canvas.fill(0);
        let (cw, ch) = (w as usize, h as usize);
        let opaque = |c: (u8, u8, u8)| [c.2, c.1, c.0, 0xff];
        let fill = |canvas: &mut [u8], r: (i32, i32, i32, i32), px: [u8; 4]| {
            for y in r.1.max(0)..(r.1 + r.3).min(h) {
                for x in r.0.max(0)..(r.0 + r.2).min(w) {
                    let off = (y as usize * cw + x as usize) * 4;
                    canvas[off..off + 4].copy_from_slice(&px);
                }
            }
        };

        // The strip, with the status and the buttons.
        let (strip, apply, cancel) = strip_layout(&self.rect);
        let local = |r: &Rect| (r.x - strip.x, r.y - strip.y, r.w, r.h);
        fill(canvas, local(&strip), opaque(STRIP_BG));
        fill(canvas, local(&apply), opaque(APPLY_BG));
        fill(canvas, local(&cancel), opaque(CANCEL_BG));
        let text = |canvas: &mut [u8], font: &TextFont, s: &str, x: i32, y: i32, max_w: i32| {
            let mask: TextMask = text_render::rasterize(font, s, TEXT_EM, Antialias::Grayscale);
            let top = y + (STRIP_H - 4 - mask.height as i32).max(0) / 2;
            text_render::blend_mask(
                canvas,
                cw,
                ch,
                x.max(0) as usize,
                top.max(0) as usize,
                max_w.max(0) as usize,
                &mask,
                TEXT,
            );
        };
        text(canvas, &self.font, &status, 8, 2, apply.x - strip.x - 12);
        let (ax, ay, _, _) = local(&apply);
        text(canvas, &self.font, "Apply", ax + 10, ay, BUTTON_W - 12);
        let (cx, cy, _, _) = local(&cancel);
        text(canvas, &self.font, "Cancel", cx + 6, cy, BUTTON_W - 8);

        // The box: a faint tint inside a 2 px border.
        let bw = self.rect.w;
        let bh = self.rect.h;
        fill(canvas, (0, STRIP_H, bw, bh), [0x14, 0x14, 0x14, 0x14]);
        let border = opaque(BORDER);
        fill(canvas, (0, STRIP_H, bw, 2), border);
        fill(canvas, (0, STRIP_H + bh - 2, bw, 2), border);
        fill(canvas, (0, STRIP_H, 2, bh), border);
        fill(canvas, (bw - 2, STRIP_H, 2, bh), border);

        // What the scanner found, outlined.
        let flag = opaque(FLAG);
        for f in &flags {
            let x0 = f[0].floor() as i32 - 1;
            let y0 = f[1].floor() as i32 - 1;
            let x1 = (f[0] + f[2]).ceil() as i32;
            let y1 = (f[1] + f[3]).ceil() as i32;
            fill(canvas, (x0, y0, x1 - x0 + 1, 1), flag);
            fill(canvas, (x0, y1, x1 - x0 + 1, 1), flag);
            fill(canvas, (x0, y0, 1, y1 - y0 + 1), flag);
            fill(canvas, (x1, y0, 1, y1 - y0 + 1), flag);
        }

        let m = self.monitor.rect;
        surfaces
            .subsurface
            .set_position(strip.x - m.x, strip.y - m.y);
        if buffer.attach_to(&surfaces.sub_surface).is_err() {
            return;
        }
        surfaces.sub_surface.damage_buffer(0, 0, w, h);
        surfaces.sub_surface.commit();

        // Input only over the box (with its resize margin) and the strip.
        if let Ok(region) = Region::new(&self.compositor) {
            region.add(strip.x - m.x, strip.y - m.y, strip.w, strip.h);
            region.add(
                self.rect.x - m.x - EDGE,
                self.rect.y - m.y - EDGE,
                self.rect.w + 2 * EDGE,
                self.rect.h + 2 * EDGE,
            );
            surfaces
                .layer
                .wl_surface()
                .set_input_region(Some(region.wl_region()));
        }
        surfaces.layer.wl_surface().commit();
    }

    fn set_cursor(&self, icon: CursorIcon) {
        if let Some(p) = &self.pointer {
            let _ = p.set_cursor(&self.conn, icon);
        }
    }

    fn handle_pointer(&mut self, event: &PointerEvent) {
        let m = self.monitor.rect;
        let (px, py) = (
            event.position.0.round() as i32 + m.x,
            event.position.1.round() as i32 + m.y,
        );
        self.pointer_at = (px, py);
        match event.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                if let Some(d) = &self.drag {
                    let r = dragged(&d.start, d.hit, px - d.from.0, py - d.from.1);
                    let r = self.clamp(r);
                    if r != self.rect {
                        self.rect = r;
                        self.shared
                            .set_trial(self.watch, region_for(&self.rect, &self.win.rect));
                        self.dirty = true;
                    }
                } else {
                    self.set_cursor(cursor_for(hit(&self.rect, px, py)));
                }
            }
            PointerEventKind::Press { button, .. } if button == BTN_LEFT => {
                match hit(&self.rect, px, py) {
                    Hit::Apply => self.finish(PickerCommand::Apply),
                    Hit::Cancel => self.finish(PickerCommand::Cancel),
                    Hit::Nothing => {}
                    h => {
                        self.drag = Some(Drag {
                            hit: h,
                            from: (px, py),
                            start: self.rect,
                        })
                    }
                }
            }
            // The client under the box may have changed.
            PointerEventKind::Release { button, .. }
                if button == BTN_LEFT && self.drag.take().is_some() =>
            {
                self.last_refresh = Instant::now() - REFRESH;
            }
            _ => {}
        }
    }
}

impl CompositorHandler for Picker {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: i32,
    ) {
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: u32) {}
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }
}

impl OutputHandler for Picker {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
}

impl LayerShellHandler for Picker {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.result = Some(None);
    }
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        let (w, h) = configure.new_size;
        let (w, h) = if w > 0 && h > 0 {
            (w as i32, h as i32)
        } else {
            (self.monitor.rect.w, self.monitor.rect.h)
        };
        // A transparent 1x1 buffer stretched over the output.
        let Some(surfaces) = &self.surfaces else {
            return;
        };
        if let Ok((buffer, canvas)) = self.pool.create_buffer(1, 1, 4, wl_shm::Format::Argb8888) {
            canvas.fill(0);
            if buffer.attach_to(surfaces.layer.wl_surface()).is_ok() {
                surfaces.viewport.set_destination(w, h);
            }
        }
        self.configured = true;
        self.dirty = true;
    }
}

impl ShmHandler for Picker {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl SeatHandler for Picker {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}
    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer && self.pointer.is_none() {
            let cursor_surface = self.compositor.create_surface(qh);
            self.pointer = self
                .seat_state
                .get_pointer_with_theme::<_, smithay_client_toolkit::compositor::SurfaceData>(
                    qh,
                    &seat,
                    self.shm.wl_shm(),
                    cursor_surface,
                    ThemeSpec::System,
                )
                .ok();
        }
    }
    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer {
            self.pointer = None;
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}
}

impl PointerHandler for Picker {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            self.handle_pointer(event);
        }
    }
}

impl ProvidesRegistryState for Picker {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(Picker);
delegate_subcompositor!(Picker);
delegate_output!(Picker);
delegate_shm!(Picker);
delegate_seat!(Picker);
delegate_pointer!(Picker);
delegate_layer!(Picker);
delegate_registry!(Picker);

impl Dispatch<WpViewporter, ()> for Picker {
    fn event(
        _: &mut Self,
        _: &WpViewporter,
        _: <WpViewporter as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpViewport, ()> for Picker {
    fn event(
        _: &mut Self,
        _: &WpViewport,
        _: <WpViewport as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIN: Rect = Rect {
        x: 1000,
        y: 200,
        w: 2560,
        h: 1440,
    };

    #[test]
    fn region_round_trips_through_the_box() {
        let b = Rect {
            x: 1100,
            y: 700,
            w: 30,
            h: 400,
        };
        let r = region_for(&b, &WIN).unwrap();
        assert_eq!((r.x, r.y, r.width, r.height), (100, 500, 30, 400));
        assert_eq!(r.client, Some([2560, 1440]));
        assert_eq!(box_for(&r, &WIN), b);
        // The same region on a half-size window: half the box.
        let small = Rect {
            x: 0,
            y: 0,
            w: 1280,
            h: 720,
        };
        assert_eq!(
            box_for(&r, &small),
            Rect {
                x: 50,
                y: 250,
                w: 15,
                h: 200
            }
        );
        // Only the part over the window counts; none of it, no region.
        let half_out = Rect { x: 990, ..b };
        assert_eq!(region_for(&half_out, &WIN).unwrap().width, 20);
        assert!(region_for(&Rect { x: 0, ..b }, &WIN).is_none());
    }

    #[test]
    fn hits_buttons_edges_and_inside() {
        let b = Rect {
            x: 100,
            y: 100,
            w: 40,
            h: 200,
        };
        let (strip, apply, cancel) = strip_layout(&b);
        assert_eq!(strip.w, STRIP_MIN_W);
        assert_eq!(hit(&b, apply.x + 1, apply.y + 1), Hit::Apply);
        assert_eq!(hit(&b, cancel.x + 1, cancel.y + 1), Hit::Cancel);
        assert_eq!(hit(&b, strip.x + 1, strip.y + 1), Hit::Move);
        assert_eq!(hit(&b, 120, 200), Hit::Move);
        assert_eq!(
            hit(&b, 98, 200),
            Hit::Resize {
                left: true,
                right: false,
                top: false,
                bottom: false
            }
        );
        assert_eq!(
            hit(&b, 141, 302),
            Hit::Resize {
                left: false,
                right: true,
                top: false,
                bottom: true
            }
        );
        assert_eq!(hit(&b, 300, 200), Hit::Nothing);
    }

    #[test]
    fn drags_and_resizes_with_a_minimum_size() {
        let b = Rect {
            x: 100,
            y: 100,
            w: 40,
            h: 200,
        };
        assert_eq!(dragged(&b, Hit::Move, 5, -3), Rect { x: 105, y: 97, ..b });
        let left = Hit::Resize {
            left: true,
            right: false,
            top: false,
            bottom: false,
        };
        assert_eq!(dragged(&b, left, -10, 0), Rect { x: 90, w: 50, ..b });
        // Past the right edge: stops at MIN_SIZE, the right edge stays.
        let r = dragged(&b, left, 100, 0);
        assert_eq!((r.x + r.w, r.w), (140, MIN_SIZE));
        let corner = Hit::Resize {
            left: false,
            right: true,
            top: false,
            bottom: true,
        };
        assert_eq!(dragged(&b, corner, 10, 20), Rect { w: 50, h: 220, ..b });
    }

    #[test]
    fn parses_hyprctl_layout() {
        let monitors = serde_json::json!([
            {"id": 0, "name": "DP-1", "x": 4960, "y": 0, "width": 2560, "height": 1440,
             "scale": 1.0, "activeWorkspace": {"id": 1}, "specialWorkspace": {"id": 0}},
            {"id": 1, "name": "DP-2", "x": 0, "y": 0, "width": 3840, "height": 2160,
             "scale": 2.0, "activeWorkspace": {"id": 5}, "specialWorkspace": {"id": 0}}
        ]);
        let clients = serde_json::json!([
            {"title": "EVE - Moona Rockaya", "at": [4960, 0], "size": [2560, 1440],
             "workspace": {"id": 1}, "monitor": 0, "mapped": true, "hidden": false,
             "focusHistoryID": 3},
            {"title": "EVE - Atul Sherpa", "at": [4960, 0], "size": [2560, 1440],
             "workspace": {"id": 2}, "monitor": 0, "mapped": true, "hidden": false,
             "focusHistoryID": 0},
            {"title": "Firefox", "at": [0, 0], "size": [100, 100],
             "workspace": {"id": 5}, "monitor": 1, "focusHistoryID": 1}
        ]);
        let (mons, wins) = parse_layout(&monitors, &clients);
        assert_eq!(mons[1].rect.w, 1920, "logical size at scale 2");
        assert_eq!(wins.len(), 2);
        assert!(wins[0].visible && !wins[1].visible);
        assert_eq!(wins[0].monitor, "DP-1");
        // Atul was focused last but is on a hidden workspace.
        assert_eq!(window_at(&wins, None).unwrap().character, "Moona Rockaya");
        assert!(window_at(&wins, Some((10, 10))).is_none());
    }
}
