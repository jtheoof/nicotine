//! Grab EVE client frames on Wayland: a few times a second per system for
//! Local, about once a second per client for the overview.
//!
//! Its own Wayland connection, independent of the previews (which may be
//! off): `ext_foreign_toplevel_list_v1` finds the "EVE - <name>" windows
//! and one `ext_image_copy_capture` session per window copies its frame
//! into a shm buffer, which the CPU reads. Windows covered by others, or
//! on another workspace, are captured as long as the compositor keeps
//! rendering them; a minimized client sends no frames.

use anyhow::{Context, Result};
use image::RgbImage;
use std::collections::HashMap;
use std::os::fd::AsFd;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use smithay_client_toolkit::{
    delegate_foreign_toplevel_list, delegate_registry, delegate_shm,
    foreign_toplevel_list::{ForeignToplevelList, ForeignToplevelListHandler},
    registry::{ProvidesRegistryState, RegistryState},
    shm::{raw::RawPool, Shm, ShmHandler},
};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_buffer::WlBuffer, wl_shm},
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1;
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1, FailureReason},
    ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1, Options},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};

use super::{Crop, Shared, Shot, Watch};

/// How often the event loop wakes up to start captures.
const TICK: Duration = Duration::from_millis(100);

struct Buffer {
    /// Holds the memory `buffer` points into.
    pool: RawPool,
    buffer: WlBuffer,
    width: u32,
    height: u32,
}

impl Drop for Buffer {
    fn drop(&mut self) {
        self.buffer.destroy();
    }
}

/// One capture session on an EVE window.
struct Session {
    character: String,
    handle: ExtForeignToplevelHandleV1,
    source: ExtImageCaptureSourceV1,
    session: ExtImageCopyCaptureSessionV1,
    /// Buffer size and shm formats being received, until `done`.
    pending_size: Option<(u32, u32)>,
    pending_formats: Vec<wl_shm::Format>,
    buffer: Option<Buffer>,
    frame: Option<ExtImageCopyCaptureFrameV1>,
    last_start: Option<Instant>,
    /// How long after `last_start` the next capture may start.
    gap: Duration,
    stopped: bool,
    /// Send the whole frame with the next shot.
    snapshot: bool,
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(frame) = self.frame.take() {
            frame.destroy();
        }
        self.session.destroy();
        self.source.destroy();
    }
}

struct Grabber {
    registry_state: RegistryState,
    shm: Shm,
    toplevel_list: ForeignToplevelList,
    source_manager: ExtForeignToplevelImageCaptureSourceManagerV1,
    capture_manager: ExtImageCopyCaptureManagerV1,
    sessions: HashMap<u64, Session>,
    next_id: u64,
    shared: Arc<Shared>,
    shots: Sender<Shot>,
}

/// Start grabbing frames in a background thread. Fails when the
/// compositor lacks the protocols (the scanner then can't run).
pub fn spawn(shared: Arc<Shared>, shots: Sender<Shot>) -> Result<()> {
    let (tx, rx) = std::sync::mpsc::channel::<Result<()>>();
    std::thread::Builder::new()
        .name("local-scan-wayland".into())
        .spawn(move || {
            let (mut queue, mut grabber) = match Grabber::connect(shared, shots) {
                Ok(v) => {
                    let _ = tx.send(Ok(()));
                    v
                }
                Err(e) => {
                    let _ = tx.send(Err(e));
                    return;
                }
            };
            if let Err(e) = grabber.run(&mut queue) {
                eprintln!("Local scan: Wayland capture stopped: {e:#}");
            }
        })
        .context("spawn local-scan-wayland thread")?;
    rx.recv().unwrap_or_else(|_| {
        Err(anyhow::anyhow!(
            "local-scan-wayland thread died during init"
        ))
    })
}

impl Grabber {
    fn connect(shared: Arc<Shared>, shots: Sender<Shot>) -> Result<(EventQueue<Self>, Self)> {
        let conn = Connection::connect_to_env().context("connect to Wayland display")?;
        let (globals, queue) = registry_queue_init::<Self>(&conn).context("registry init")?;
        let qh = queue.handle();
        let shm = Shm::bind(&globals, &qh).context("wl_shm")?;
        let source_manager = globals
            .bind(&qh, 1..=1, ())
            .context("compositor lacks ext_foreign_toplevel_image_capture_source_manager_v1")?;
        let capture_manager = globals
            .bind(&qh, 1..=1, ())
            .context("compositor lacks ext_image_copy_capture_manager_v1")?;
        if !globals.contents().with_list(|l| {
            l.iter()
                .any(|g| g.interface == "ext_foreign_toplevel_list_v1")
        }) {
            anyhow::bail!("compositor lacks ext_foreign_toplevel_list_v1");
        }
        let toplevel_list = ForeignToplevelList::new(&globals, &qh);
        let grabber = Grabber {
            registry_state: RegistryState::new(&globals),
            shm,
            toplevel_list,
            source_manager,
            capture_manager,
            sessions: HashMap::new(),
            next_id: 0,
            shared,
            shots,
        };
        Ok((queue, grabber))
    }

    fn run(&mut self, queue: &mut EventQueue<Self>) -> Result<()> {
        loop {
            queue.dispatch_pending(self).context("dispatch")?;
            queue.flush().context("flush")?;
            if let Some(guard) = queue.prepare_read() {
                let readable = {
                    let fd = guard.connection_fd();
                    let mut fds = [nix::poll::PollFd::new(
                        fd.as_fd(),
                        nix::poll::PollFlags::POLLIN,
                    )];
                    match nix::poll::poll(
                        &mut fds,
                        nix::poll::PollTimeout::from(TICK.as_millis() as u16),
                    ) {
                        Ok(n) => n > 0,
                        Err(nix::errno::Errno::EINTR) => false,
                        Err(e) => return Err(e).context("poll wayland fd"),
                    }
                };
                if readable {
                    match guard.read() {
                        Ok(_) => {}
                        Err(wayland_client::backend::WaylandError::Io(e))
                            if e.kind() == std::io::ErrorKind::WouldBlock => {}
                        Err(e) => return Err(e).context("read wayland events"),
                    }
                }
            }
            queue.dispatch_pending(self).context("dispatch")?;
            let qh = queue.handle();
            self.reconcile(&qh);
            self.start_captures(&qh);
        }
    }

    /// One session per "EVE - <name>" window.
    fn reconcile(&mut self, qh: &QueueHandle<Self>) {
        let mut windows: Vec<(ExtForeignToplevelHandleV1, String)> = Vec::new();
        for handle in self.toplevel_list.toplevels() {
            let Some(info) = self.toplevel_list.info(handle) else {
                continue;
            };
            if let Some(name) = info.title.strip_prefix("EVE - ") {
                windows.push((handle.clone(), name.to_string()));
            }
        }
        self.sessions.retain(|_, s| {
            !s.stopped
                && windows
                    .iter()
                    .any(|(h, name)| *h == s.handle && *name == s.character)
        });
        let snapshot = self.shared.snapshot.swap(false, Ordering::Relaxed);
        for (handle, character) in windows {
            if !self.sessions.values().any(|s| s.handle == handle) {
                let id = self.next_id;
                self.next_id += 1;
                let source = self.source_manager.create_source(&handle, qh, ());
                let session =
                    self.capture_manager
                        .create_session(&source, Options::empty(), qh, id);
                self.sessions.insert(
                    id,
                    Session {
                        character,
                        handle,
                        source,
                        session,
                        pending_size: None,
                        pending_formats: Vec::new(),
                        buffer: None,
                        frame: None,
                        last_start: None,
                        gap: super::CAPTURE,
                        stopped: false,
                        snapshot: false,
                    },
                );
            }
        }
        if snapshot {
            for s in self.sessions.values_mut() {
                s.snapshot = true;
            }
        }
    }

    fn start_captures(&mut self, qh: &QueueHandle<Self>) {
        if !self.shared.wanted() {
            return;
        }
        let local = self.shared.watching(Watch::Local);
        let grid_gap = self.shared.grid_gap();
        for (id, s) in &mut self.sessions {
            if s.frame.is_some() {
                continue;
            }
            let since = s.last_start.map_or(Duration::MAX, |t| t.elapsed());
            // Local: its turn in its system. The overview: every client.
            let local_due = local && since >= s.gap && !self.shared.resting(&s.character);
            let grid_due = grid_gap.is_some_and(|gap| since >= gap);
            if !local_due && !grid_due {
                continue;
            }
            let Some(buf) = &s.buffer else {
                continue;
            };
            let frame = s.session.create_frame(qh, *id);
            frame.attach_buffer(&buf.buffer);
            frame.damage_buffer(0, 0, buf.width as i32, buf.height as i32);
            frame.capture();
            s.frame = Some(frame);
            s.last_start = Some(Instant::now());
            s.gap = super::capture_gap();
        }
    }

    fn on_constraints_done(&mut self, id: u64, qh: &QueueHandle<Self>) {
        let Some(s) = self.sessions.get_mut(&id) else {
            return;
        };
        let formats = std::mem::take(&mut s.pending_formats);
        let Some((width, height)) = s.pending_size.take() else {
            return;
        };
        if s.buffer
            .as_ref()
            .is_some_and(|b| (b.width, b.height) == (width, height))
        {
            return;
        }
        // Little-endian XRGB/ARGB: bytes are B, G, R, X in memory.
        let Some(format) = [wl_shm::Format::Xrgb8888, wl_shm::Format::Argb8888]
            .into_iter()
            .find(|f| formats.contains(f))
        else {
            eprintln!(
                "Local scan '{}': no XRGB/ARGB shm capture format offered",
                s.character
            );
            return;
        };
        let stride = width as i32 * 4;
        let mut pool = match RawPool::new((stride * height as i32) as usize, &self.shm) {
            Ok(pool) => pool,
            Err(e) => {
                eprintln!("Local scan '{}': capture pool: {e}", s.character);
                return;
            }
        };
        let buffer = pool.create_buffer(0, width as i32, height as i32, stride, format, (), qh);
        s.buffer = Some(Buffer {
            pool,
            buffer,
            width,
            height,
        });
    }

    fn on_frame_ready(&mut self, id: u64) {
        let Some(s) = self.sessions.get_mut(&id) else {
            return;
        };
        if let Some(frame) = s.frame.take() {
            frame.destroy();
        }
        let Some(buf) = s.buffer.as_mut() else {
            return;
        };
        let (width, height) = (buf.width, buf.height);
        let bytes: &[u8] = buf.pool.mmap();
        let shared = &self.shared;
        let crop = |watch| {
            shared.watching(watch).then(|| {
                let region = shared.region_for(watch, &s.character);
                let scale = match region.and_then(|(r, _)| r.client) {
                    Some([cw, ch]) if cw > 0 && ch > 0 => {
                        (width as f32 / cw as f32, height as f32 / ch as f32)
                    }
                    _ => (1.0, 1.0),
                };
                Crop {
                    image: region
                        .and_then(|(r, _)| r.in_frame(width, height))
                        .map(|(x, y, w, h)| bgrx_to_rgb(bytes, width, x, y, w, h)),
                    scale,
                    trial: region.is_some_and(|(_, trial)| trial),
                    region: region.map(|(r, _)| r),
                }
            })
        };
        let (local, grid) = (crop(Watch::Local), crop(Watch::Grid));
        let full =
            std::mem::take(&mut s.snapshot).then(|| bgrx_to_rgb(bytes, width, 0, 0, width, height));
        let _ = self.shots.send(Shot {
            character: s.character.clone(),
            size: (width, height),
            local,
            grid,
            full,
        });
    }

    fn on_frame_failed(&mut self, id: u64, reason: WEnum<FailureReason>) {
        let Some(s) = self.sessions.get_mut(&id) else {
            return;
        };
        if let Some(frame) = s.frame.take() {
            frame.destroy();
        }
        // BufferConstraints: new constraints and `done` follow. Unknown:
        // retried at the next interval.
        if let WEnum::Value(FailureReason::Stopped) = reason {
            s.stopped = true;
        }
    }
}

/// The `width` x `height` rectangle at (`x`, `y`) of a BGRX frame
/// `stride_px` pixels wide, as RGB.
fn bgrx_to_rgb(bytes: &[u8], stride_px: u32, x: u32, y: u32, width: u32, height: u32) -> RgbImage {
    let mut out = RgbImage::new(width, height);
    for row in 0..height {
        let start = (((y + row) * stride_px + x) * 4) as usize;
        let src = &bytes[start..start + width as usize * 4];
        for (col, px) in src.as_chunks::<4>().0.iter().enumerate() {
            out.put_pixel(col as u32, row, image::Rgb([px[2], px[1], px[0]]));
        }
    }
    out
}

impl ShmHandler for Grabber {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ForeignToplevelListHandler for Grabber {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelList {
        &mut self.toplevel_list
    }
    fn new_toplevel(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: ExtForeignToplevelHandleV1,
    ) {
    }
    fn update_toplevel(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: ExtForeignToplevelHandleV1,
    ) {
    }
    fn toplevel_closed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: ExtForeignToplevelHandleV1,
    ) {
    }
}

impl ProvidesRegistryState for Grabber {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    smithay_client_toolkit::registry_handlers![];
}

delegate_shm!(Grabber);
delegate_registry!(Grabber);
delegate_foreign_toplevel_list!(Grabber);

impl Dispatch<ExtForeignToplevelImageCaptureSourceManagerV1, ()> for Grabber {
    fn event(
        _: &mut Self,
        _: &ExtForeignToplevelImageCaptureSourceManagerV1,
        _: <ExtForeignToplevelImageCaptureSourceManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtImageCaptureSourceV1, ()> for Grabber {
    fn event(
        _: &mut Self,
        _: &ExtImageCaptureSourceV1,
        _: <ExtImageCaptureSourceV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtImageCopyCaptureManagerV1, ()> for Grabber {
    fn event(
        _: &mut Self,
        _: &ExtImageCopyCaptureManagerV1,
        _: <ExtImageCopyCaptureManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlBuffer, ()> for Grabber {
    fn event(
        _: &mut Self,
        _: &WlBuffer,
        _: <WlBuffer as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Capture buffers are never attached to a surface: no release.
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, u64> for Grabber {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        id: &u64,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_session_v1::Event;
        match event {
            Event::BufferSize { width, height } => {
                if let Some(s) = state.sessions.get_mut(id) {
                    s.pending_size = Some((width, height));
                }
            }
            Event::ShmFormat {
                format: WEnum::Value(format),
            } => {
                if let Some(s) = state.sessions.get_mut(id) {
                    s.pending_formats.push(format);
                }
            }
            Event::Done => state.on_constraints_done(*id, qh),
            Event::Stopped => {
                if let Some(s) = state.sessions.get_mut(id) {
                    s.stopped = true;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, u64> for Grabber {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        id: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_frame_v1::Event;
        match event {
            Event::Ready => state.on_frame_ready(*id),
            Event::Failed { reason } => state.on_frame_failed(*id, reason),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crops_bgrx_to_rgb() {
        // 3x2 frame, pixel (x, y) = B=x, G=y, R=10*x+y.
        let mut bytes = Vec::new();
        for y in 0..2u8 {
            for x in 0..3u8 {
                bytes.extend_from_slice(&[x, y, 10 * x + y, 0xff]);
            }
        }
        let crop = bgrx_to_rgb(&bytes, 3, 1, 1, 2, 1);
        assert_eq!((crop.width(), crop.height()), (2, 1));
        assert_eq!(crop.get_pixel(0, 0).0, [11, 1, 1]);
        assert_eq!(crop.get_pixel(1, 0).0, [21, 1, 2]);
    }
}
