//! The daemon's own Wayland client on a chat's screen: the agent's eyes and hands.
//!
//! Connected before any app starts, it makes **one** virtual pointer and keyboard (a headless
//! seat has no devices otherwise, and nothing would receive input), takes screenshots through
//! `ext-image-copy-capture` and owns or reads the screen's clipboard through `ext-data-control`.
//! Never `uinput`: that is the kernel's, and would drive the user's real desktop.
//!
//! The connection lives on a thread of its own that dispatches all the time (a clipboard we
//! own must answer whenever an app pastes); calls reach it as closures ([`Wl::run`]).

use super::keys::{self, Keymap};
use std::collections::HashMap;
use std::io::Write;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::mpsc;
use std::time::Instant;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
    backend::ObjectId,
    delegate_noop, event_created_child,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{wl_buffer, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool},
};
use wayland_protocols::ext::{
    data_control::v1::client::{
        ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
        ext_data_control_manager_v1::ExtDataControlManagerV1,
        ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
        ext_data_control_source_v1::{self, ExtDataControlSourceV1},
    },
    image_capture_source::v1::client::{
        ext_image_capture_source_v1::ExtImageCaptureSourceV1,
        ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
    },
    image_copy_capture::v1::client::{
        ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
        ext_image_copy_capture_manager_v1::{self, ExtImageCopyCaptureManagerV1},
        ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
    },
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

/// Linux button codes.
pub const BTN_LEFT: u32 = 0x110;
pub const BTN_RIGHT: u32 = 0x111;
pub const BTN_MIDDLE: u32 = 0x112;

const TEXT_TYPES: &[&str] = &[
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "TEXT",
    "STRING",
];

/// A picture of the screen: RGB, 3 bytes a pixel.
pub struct Shot {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

/// What a call on the connection's thread gets.
pub struct Ctx {
    conn: Connection,
    queue: EventQueue<State>,
    qh: QueueHandle<State>,
    state: State,
    _seat: wl_seat::WlSeat,
    output: wl_output::WlOutput,
    shm: wl_shm::WlShm,
    pointer: ZwlrVirtualPointerV1,
    keyboard: ZwpVirtualKeyboardV1,
    capture: ExtImageCopyCaptureManagerV1,
    sources: ExtOutputImageCaptureSourceManagerV1,
    clipboard: Option<(ExtDataControlManagerV1, ExtDataControlDeviceV1)>,
    keymap: Keymap,
    started: Instant,
    /// The screen's size, for absolute pointer motion.
    pub size: (u32, u32),
}

#[derive(Default)]
struct State {
    capture: Capture,
    /// Mime types of each offer.
    offers: HashMap<ObjectId, Vec<String>>,
    selection: Option<ExtDataControlOfferV1>,
    /// The text we put on the clipboard, while it is ours.
    owned: Option<(ExtDataControlSourceV1, String)>,
    closed: bool,
}

#[derive(Default)]
struct Capture {
    size: Option<(u32, u32)>,
    formats: Vec<wl_shm::Format>,
    done: bool,
    stopped: bool,
    ready: bool,
    failed: Option<String>,
}

type Job = Box<dyn FnOnce(&mut Ctx) + Send>;

/// Read-only probe checking whether a Wayland compositor at `socket` advertises all required
/// capture and virtual-input globals, without creating any virtual devices, uploading a keymap,
/// or spawning an event thread.
pub fn probe_globals(socket: &Path) -> bool {
    let Ok(stream) = UnixStream::connect(socket) else {
        return false;
    };
    let Ok(conn) = Connection::from_socket(stream) else {
        return false;
    };
    let Ok((globals, _queue)) = registry_queue_init::<State>(&conn) else {
        return false;
    };
    const REQUIRED: &[&str] = &[
        "wl_seat",
        "wl_output",
        "wl_shm",
        "zwlr_virtual_pointer_manager_v1",
        "zwp_virtual_keyboard_manager_v1",
        "ext_image_copy_capture_manager_v1",
        "ext_output_image_capture_source_manager_v1",
    ];
    globals.contents().with_list(|list| {
        REQUIRED
            .iter()
            .all(|req| list.iter().any(|g| g.interface == *req))
    })
}

/// The connection; dropping it ends its thread.
pub struct Wl {
    jobs: mpsc::Sender<Job>,
    wake: UnixStream,
}

impl Wl {
    /// Connect to the compositor at `socket` and make the devices. `size`: the screen's.
    pub fn connect(socket: &Path, size: (u32, u32)) -> anyhow::Result<Self> {
        let stream = UnixStream::connect(socket)?;
        let conn = Connection::from_socket(stream)?;
        let (globals, queue) = registry_queue_init::<State>(&conn)?;
        let qh = queue.handle();
        let ctx = Ctx::bind(conn, &globals, queue, qh, size)?;
        let (jobs, rx) = mpsc::channel::<Job>();
        let (wake, woken) = UnixStream::pair()?;
        woken.set_nonblocking(true)?;
        std::thread::Builder::new()
            .name("turnout-desktop-wl".into())
            .spawn(move || ctx.serve(rx, woken))?;
        Ok(Self { jobs, wake })
    }

    /// Run `f` on the connection's thread.
    pub async fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Ctx) -> anyhow::Result<T> + Send + 'static,
    ) -> anyhow::Result<T> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.jobs
            .send(Box::new(move |ctx| {
                let _ = tx.send(f(ctx));
            }))
            .map_err(|_| anyhow::anyhow!("the screen is gone"))?;
        let _ = (&self.wake).write(&[1]);
        tokio::time::timeout(std::time::Duration::from_secs(20), rx)
            .await
            .map_err(|_| anyhow::anyhow!("the screen didn't answer"))?
            .map_err(|_| anyhow::anyhow!("the screen is gone"))?
    }
}

impl Ctx {
    fn bind(
        conn: Connection,
        globals: &GlobalList,
        queue: EventQueue<State>,
        qh: QueueHandle<State>,
        size: (u32, u32),
    ) -> anyhow::Result<Self> {
        fn need(
            what: &'static str,
        ) -> impl Fn(wayland_client::globals::BindError) -> anyhow::Error {
            move |e| anyhow::anyhow!("the compositor has no {what}: {e}")
        }
        let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=7, ()).map_err(need("seat"))?;
        let output: wl_output::WlOutput = globals.bind(&qh, 1..=4, ()).map_err(need("output"))?;
        let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).map_err(need("wl_shm"))?;
        let vp: ZwlrVirtualPointerManagerV1 = globals
            .bind(&qh, 1..=2, ())
            .map_err(need("virtual pointer"))?;
        let vk: ZwpVirtualKeyboardManagerV1 = globals
            .bind(&qh, 1..=1, ())
            .map_err(need("virtual keyboard"))?;
        let capture: ExtImageCopyCaptureManagerV1 = globals
            .bind(&qh, 1..=1, ())
            .map_err(need("ext-image-copy-capture"))?;
        let sources: ExtOutputImageCaptureSourceManagerV1 = globals
            .bind(&qh, 1..=1, ())
            .map_err(need("output capture source"))?;
        let clipboard = globals
            .bind::<ExtDataControlManagerV1, _, _>(&qh, 1..=1, ())
            .ok()
            .map(|m| {
                let d = m.get_data_device(&seat, &qh, ());
                (m, d)
            });
        let pointer = vp.create_virtual_pointer(Some(&seat), &qh, ());
        let keyboard = vk.create_virtual_keyboard(&seat, &qh, ());
        let mut ctx = Self {
            conn,
            queue,
            qh,
            state: State::default(),
            _seat: seat,
            output,
            shm,
            pointer,
            keyboard,
            capture,
            sources,
            clipboard,
            keymap: Keymap::new(),
            started: Instant::now(),
            size,
        };
        ctx.send_keymap()?;
        ctx.sync()?;
        Ok(ctx)
    }

    fn serve(mut self, jobs: mpsc::Receiver<Job>, woken: UnixStream) {
        loop {
            loop {
                match jobs.try_recv() {
                    Ok(job) => job(&mut self),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return,
                }
            }
            if let Err(e) = self.queue.dispatch_pending(&mut self.state) {
                tracing::info!(error = %e, "the screen's Wayland connection ended");
                return;
            }
            if self.conn.flush().is_err() || self.state.closed {
                return;
            }
            let Some(guard) = self.queue.prepare_read() else {
                continue;
            };
            let mut fds = [
                libc::pollfd {
                    fd: guard.connection_fd().as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: woken.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            // SAFETY: two valid pollfds.
            let n = unsafe { libc::poll(fds.as_mut_ptr(), 2, 1000) };
            if n > 0 && fds[0].revents != 0 {
                match guard.read() {
                    Ok(_) => {}
                    // Ready, but somebody (a roundtrip of a call) read it first.
                    Err(wayland_client::backend::WaylandError::Io(e))
                        if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => {
                        tracing::info!(error = %e, "the screen's Wayland connection ended");
                        return;
                    }
                }
            } else {
                drop(guard);
            }
            if fds[1].revents != 0 {
                let mut buf = [0u8; 64];
                while std::io::Read::read(&mut &woken, &mut buf).is_ok_and(|n| n > 0) {}
            }
        }
    }

    fn time(&self) -> u32 {
        self.started.elapsed().as_millis() as u32
    }

    fn flush(&mut self) -> anyhow::Result<()> {
        self.conn.flush()?;
        Ok(())
    }

    /// Wait for the compositor to have handled everything sent so far.
    pub fn sync(&mut self) -> anyhow::Result<()> {
        self.queue.roundtrip(&mut self.state)?;
        Ok(())
    }

    // ---- pointer ----

    pub fn move_to(&mut self, x: f64, y: f64) -> anyhow::Result<()> {
        let (w, h) = self.size;
        let x = x.clamp(0.0, f64::from(w.saturating_sub(1)));
        let y = y.clamp(0.0, f64::from(h.saturating_sub(1)));
        let t = self.time();
        self.pointer
            .motion_absolute(t, x.round() as u32, y.round() as u32, w, h);
        self.pointer.frame();
        self.flush()
    }

    pub fn button(&mut self, button: u32, down: bool) -> anyhow::Result<()> {
        let state = if down {
            wl_pointer::ButtonState::Pressed
        } else {
            wl_pointer::ButtonState::Released
        };
        let t = self.time();
        self.pointer.button(t, button, state);
        self.pointer.frame();
        self.flush()
    }

    /// Wheel clicks: `dy` down, `dx` right (negative: up, left).
    pub fn wheel(&mut self, dx: i32, dy: i32) -> anyhow::Result<()> {
        let t = self.time();
        self.pointer.axis_source(wl_pointer::AxisSource::Wheel);
        for (axis, n) in [
            (wl_pointer::Axis::VerticalScroll, dy),
            (wl_pointer::Axis::HorizontalScroll, dx),
        ] {
            if n != 0 {
                self.pointer.axis_discrete(t, axis, f64::from(n) * 15.0, n);
            }
        }
        self.pointer.frame();
        self.flush()
    }

    // ---- keyboard ----

    fn send_keymap(&mut self) -> anyhow::Result<()> {
        let text = self.keymap.text();
        let fd = memfd("turnout-keymap")?;
        let file = std::fs::File::from(fd);
        file.write_all_at(text.as_bytes(), 0)?;
        self.keyboard.keymap(1, file.as_fd(), text.len() as u32);
        self.flush()
    }

    /// Codes for these keysyms, sending a new keymap first if they need one.
    fn codes(&mut self, syms: &[String]) -> anyhow::Result<Vec<u32>> {
        let (codes, changed) = self.keymap.codes(syms);
        if changed {
            self.send_keymap()?;
            // Apps get the new keymap before the keys that need it.
            self.sync()?;
        }
        Ok(codes)
    }

    fn key(&mut self, code: u32, down: bool) {
        let t = self.time();
        self.keyboard.key(t, code, u32::from(down));
    }

    fn modifiers(&mut self, mods: u32) {
        self.keyboard.modifiers(mods, 0, 0, 0);
    }

    /// Press and release a chord.
    pub fn chord(&mut self, c: &keys::Chord) -> anyhow::Result<()> {
        let code = self.codes(std::slice::from_ref(&c.sym))?[0];
        if c.mods != 0 {
            self.modifiers(c.mods);
        }
        self.key(code, true);
        self.key(code, false);
        if c.mods != 0 {
            self.modifiers(0);
        }
        self.flush()
    }

    /// Press (`true`) or release a key without letting go of it (a drag with a modifier).
    pub fn hold(&mut self, mods: u32) -> anyhow::Result<()> {
        self.modifiers(mods);
        self.flush()
    }

    /// Type text, any Unicode. Returns after the compositor has it all.
    pub fn type_text(&mut self, text: &str) -> anyhow::Result<()> {
        let syms: Vec<String> = text.chars().map(keys::char_sym).collect();
        // A keymap at a time: long texts with many different characters go in pieces.
        for piece in syms.chunks(64) {
            let codes = self.codes(piece)?;
            for c in codes {
                self.key(c, true);
                self.key(c, false);
            }
            self.flush()?;
            self.sync()?;
        }
        Ok(())
    }

    // ---- screenshots ----

    /// The whole screen.
    pub fn screenshot(&mut self) -> anyhow::Result<Shot> {
        let source: ExtImageCaptureSourceV1 =
            self.sources.create_source(&self.output, &self.qh, ());
        let session = self.capture.create_session(
            &source,
            ext_image_copy_capture_manager_v1::Options::empty(),
            &self.qh,
            (),
        );
        self.state.capture = Capture::default();
        let res = self.capture_with(&session);
        session.destroy();
        source.destroy();
        self.flush()?;
        res
    }

    fn capture_with(&mut self, session: &ExtImageCopyCaptureSessionV1) -> anyhow::Result<Shot> {
        while !self.state.capture.done && !self.state.capture.stopped {
            self.queue.blocking_dispatch(&mut self.state)?;
        }
        anyhow::ensure!(!self.state.capture.stopped, "the screen stopped");
        let (w, h) = self
            .state
            .capture
            .size
            .ok_or_else(|| anyhow::anyhow!("the compositor said no size"))?;
        let format = [wl_shm::Format::Xrgb8888, wl_shm::Format::Argb8888]
            .into_iter()
            .find(|f| self.state.capture.formats.contains(f))
            .ok_or_else(|| anyhow::anyhow!("no 32-bit format to capture in"))?;
        let stride = w * 4;
        let len = (stride * h) as usize;
        let fd = memfd("turnout-shot")?;
        let file = std::fs::File::from(fd);
        file.set_len(len as u64)?;
        let pool = self.shm.create_pool(file.as_fd(), len as i32, &self.qh, ());
        let buffer = pool.create_buffer(0, w as i32, h as i32, stride as i32, format, &self.qh, ());
        let frame = session.create_frame(&self.qh, ());
        frame.attach_buffer(&buffer);
        frame.damage_buffer(0, 0, w as i32, h as i32);
        frame.capture();
        self.flush()?;
        while !self.state.capture.ready && self.state.capture.failed.is_none() {
            self.queue.blocking_dispatch(&mut self.state)?;
        }
        frame.destroy();
        buffer.destroy();
        pool.destroy();
        if let Some(why) = self.state.capture.failed.take() {
            anyhow::bail!("the screenshot failed: {why}");
        }
        let mut raw = vec![0u8; len];
        file.read_exact_at(&mut raw, 0)?;
        // Little-endian XRGB: B, G, R, X in memory.
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for px in raw.chunks_exact(4) {
            rgb.extend_from_slice(&[px[2], px[1], px[0]]);
        }
        Ok(Shot {
            width: w,
            height: h,
            rgb,
        })
    }

    // ---- clipboard ----

    /// Put text on the screen's clipboard (never the user's).
    pub fn set_clipboard(&mut self, text: String) -> anyhow::Result<()> {
        let Some((m, d)) = &self.clipboard else {
            anyhow::bail!("the compositor has no clipboard protocol");
        };
        let source = m.create_data_source(&self.qh, ());
        for t in TEXT_TYPES {
            source.offer((*t).to_owned());
        }
        d.set_selection(Some(&source));
        if let Some((old, _)) = self.state.owned.replace((source, text)) {
            old.destroy();
        }
        self.sync()
    }

    /// Start reading the clipboard: the pipe the app writes it into, `None` when empty. Our own
    /// text comes back at once.
    pub fn clipboard(&mut self) -> anyhow::Result<Result<Option<OwnedFd>, String>> {
        anyhow::ensure!(
            self.clipboard.is_some(),
            "the compositor has no clipboard protocol"
        );
        self.sync()?;
        if let Some((_, t)) = &self.state.owned {
            return Ok(Err(t.clone()));
        }
        let Some(offer) = self.state.selection.clone() else {
            return Ok(Ok(None));
        };
        let types = self
            .state
            .offers
            .get(&offer.id())
            .cloned()
            .unwrap_or_default();
        let Some(mime) = TEXT_TYPES.iter().find(|t| types.iter().any(|m| m == *t)) else {
            return Ok(Err(String::new()));
        };
        let (read, write) = pipe()?;
        offer.receive((*mime).to_owned(), write.as_fd());
        drop(write);
        self.flush()?;
        Ok(Ok(Some(read)))
    }
}

fn memfd(name: &str) -> anyhow::Result<OwnedFd> {
    let name = std::ffi::CString::new(name)?;
    // SAFETY: a valid C string; the fd is ours.
    let fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
    anyhow::ensure!(fd >= 0, "memfd_create: {}", std::io::Error::last_os_error());
    // SAFETY: a new fd nobody else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn pipe() -> anyhow::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    // SAFETY: two ints to write into.
    let r = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    anyhow::ensure!(r == 0, "pipe: {}", std::io::Error::last_os_error());
    // SAFETY: new fds nobody else owns.
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

// ---- events ----

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ignore wl_output::WlOutput);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ZwlrVirtualPointerManagerV1);
delegate_noop!(State: ZwlrVirtualPointerV1);
delegate_noop!(State: ZwpVirtualKeyboardManagerV1);
delegate_noop!(State: ZwpVirtualKeyboardV1);
delegate_noop!(State: ExtImageCopyCaptureManagerV1);
delegate_noop!(State: ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(State: ignore ExtImageCaptureSourceV1);
delegate_noop!(State: ExtDataControlManagerV1);

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for State {
    fn event(
        s: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        ev: ext_image_copy_capture_session_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_session_v1::Event;
        match ev {
            Event::BufferSize { width, height } => s.capture.size = Some((width, height)),
            Event::ShmFormat {
                format: WEnum::Value(f),
            } => s.capture.formats.push(f),
            Event::Done => s.capture.done = true,
            Event::Stopped => s.capture.stopped = true,
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for State {
    fn event(
        s: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        ev: ext_image_copy_capture_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_frame_v1::{Event, FailureReason};
        match ev {
            Event::Ready => s.capture.ready = true,
            Event::Failed { reason } => {
                s.capture.failed = Some(
                    match reason {
                        WEnum::Value(FailureReason::BufferConstraints) => "buffer constraints",
                        WEnum::Value(FailureReason::Stopped) => "stopped",
                        _ => "unknown",
                    }
                    .into(),
                )
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtDataControlDeviceV1, ()> for State {
    fn event(
        s: &mut Self,
        _: &ExtDataControlDeviceV1,
        ev: ext_data_control_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_data_control_device_v1::Event;
        match ev {
            Event::DataOffer { id } => {
                s.offers.insert(id.id(), vec![]);
            }
            Event::Selection { id } => {
                if let Some(old) = s.selection.take()
                    && Some(&old) != id.as_ref()
                {
                    s.offers.remove(&old.id());
                    old.destroy();
                }
                s.selection = id;
            }
            Event::PrimarySelection { id: Some(o) } => {
                s.offers.remove(&o.id());
                o.destroy();
            }
            Event::Finished => s.closed = true,
            _ => {}
        }
    }

    event_created_child!(State, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, ()> for State {
    fn event(
        s: &mut Self,
        offer: &ExtDataControlOfferV1,
        ev: ext_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = ev {
            s.offers.entry(offer.id()).or_default().push(mime_type);
        }
    }
}

impl Dispatch<ExtDataControlSourceV1, ()> for State {
    fn event(
        s: &mut Self,
        source: &ExtDataControlSourceV1,
        ev: ext_data_control_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match ev {
            ext_data_control_source_v1::Event::Send { fd, .. } => {
                if let Some((_, text)) = s.owned.as_ref().filter(|(o, _)| o == source) {
                    let mut f = std::fs::File::from(fd);
                    let _ = f.write_all(text.as_bytes());
                }
            }
            ext_data_control_source_v1::Event::Cancelled => {
                if s.owned.as_ref().is_some_and(|(o, _)| o == source) {
                    s.owned = None;
                }
                source.destroy();
            }
            _ => {}
        }
    }
}
