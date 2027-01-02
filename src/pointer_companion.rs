//! Let another program draw the pointer.
//!
//! The companion connects to a socket, learns what the pointer does and sends pictures. Everything
//! about the looks and the behavior lives in that program, so it can change without a new session.
//! See POINTER-COMPANION.md for the protocol.
use std::collections::BTreeMap;
use std::io::{self, Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{ensure, Context as _};
use calloop::generic::Generic;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{Interest, LoopHandle, Mode, PostAction, RegistrationToken};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use smithay::backend::allocator::Fourcc;
use smithay::backend::input::{
    Axis, AxisSource, ButtonState, GestureBeginEvent as _, GestureEndEvent as _,
    GesturePinchUpdateEvent as _, GestureSwipeUpdateEvent as _, InputBackend, InputEvent, KeyState,
    KeyboardKeyEvent as _, PointerAxisEvent as _, PointerButtonEvent as _,
};
use smithay::backend::renderer::element::memory::MemoryRenderBuffer;
use smithay::desktop::{
    find_popup_root_surface, layer_map_for_output, PopupManager, WindowSurfaceType,
};
use smithay::input::pointer::CursorImageStatus;
use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle, Transform};
use smithay::wayland::input_method::InputMethodSeat as _;

use crate::layout::LayoutElement as _;
use crate::niri::{Niri, State};
use crate::utils::get_monotonic_time;

const PROTOCOL: u32 = 1;
/// The longest header line, the longest side of a picture and the number of layers.
const HEADER: usize = 4096;
const SIDE: i32 = 2048;
const LAYERS: u8 = 8;
/// A companion that leaves this much unread has hung and is disconnected.
const BACKLOG: usize = 256 * 1024;
/// How many chunks of 64 KiB to read before input and rendering get their turn.
const ROUND: usize = 64;
/// How long pictures outlive the companion that sent them, so that it can be restarted unnoticed.
const GRACE: Duration = Duration::from_secs(2);

pub struct PointerCompanion {
    event_loop: LoopHandle<'static, State>,
    socket: Option<PathBuf>,
    client: Option<Client>,
    clients: u64,
    layers: BTreeMap<u8, Layer>,
    /// The caret as the application reports it, relative to the surface that is being typed in.
    pub text_caret: Option<(WlSurface, Rectangle<i32, Logical>)>,
    /// The same caret on the screen, if it can be seen, as of the last refresh.
    caret: Option<Caret>,
    told: Told,
    /// The companion waits for the next refresh.
    wants_frame: bool,
}

/// What the current companion already knows.
#[derive(Default)]
struct Told {
    output: Option<Value>,
    look: Option<Value>,
    position: Option<Point<f64, Logical>>,
    /// A companion that has heard nothing assumes that there is no caret.
    caret: Option<Value>,
}

struct Caret {
    output: Output,
    /// In the global coordinate space.
    area: Rectangle<f64, Logical>,
}

struct Client {
    id: u64,
    stream: UnixStream,
    token: RegistrationToken,
    inbox: Vec<u8>,
    outbox: Vec<u8>,
}

struct Layer {
    owner: u64,
    buffer: MemoryRenderBuffer,
    size: (i32, i32),
    anchor: Anchor,
    shown: Shown,
    /// Relative to the hotspot or to the global coordinate space.
    area: Rectangle<i32, Logical>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Anchor {
    #[default]
    Pointer,
    Screen,
}

/// What a picture waits for to be visible.
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Shown {
    /// The picture replaces the ordinary pointer.
    #[default]
    Pointer,
    Caret,
    /// The companion alone decides, by sending the picture and clearing it.
    Always,
}

impl Shown {
    const ALL: [Self; 3] = [Self::Pointer, Self::Caret, Self::Always];
    /// The pictures that leave the pointer alone and are drawn below it.
    pub const BELOW_POINTER: [Self; 2] = [Self::Caret, Self::Always];
}

/// One line from the companion, followed by `bytes` bytes. Unknown fields are skipped, so a newer
/// companion keeps working.
#[derive(Deserialize)]
struct Message {
    #[serde(default)]
    bytes: usize,
    image: Option<Image>,
    clear: Option<Clear>,
    frame: Option<Frame>,
}
#[derive(Deserialize)]
struct Image {
    #[serde(default)]
    layer: u8,
    width: i32,
    height: i32,
    #[serde(default = "one")]
    scale: i32,
    #[serde(default)]
    anchor: Anchor,
    #[serde(default)]
    shown: Shown,
    x: i32,
    y: i32,
}
#[derive(Deserialize)]
struct Frame {}
#[derive(Deserialize)]
struct Clear {
    /// Every layer when missing.
    layer: Option<u8>,
}
fn one() -> i32 {
    1
}

impl Image {
    fn check(&self, bytes: usize) -> anyhow::Result<()> {
        ensure!(self.layer < LAYERS, "layer {} is too high", self.layer);
        ensure!((1..=8).contains(&self.scale), "invalid scale");
        for side in [self.width, self.height] {
            ensure!((1..=SIDE).contains(&side), "invalid picture size");
            ensure!(
                side % self.scale == 0,
                "size is not a multiple of the scale"
            );
        }
        for position in [self.x, self.y] {
            let far = 1 << 20;
            ensure!((-far..=far).contains(&position), "invalid position");
        }
        ensure!(
            bytes == (self.width * self.height * 4) as usize,
            "the picture needs four bytes per pixel"
        );
        Ok(())
    }
}

/// Split the next message off the front, or return `None` until all of it has arrived.
fn next_message(inbox: &mut Vec<u8>) -> anyhow::Result<Option<(Message, Vec<u8>)>> {
    let window = &inbox[..inbox.len().min(HEADER)];
    let Some(end) = window.iter().position(|b| *b == b'\n') else {
        ensure!(inbox.len() < HEADER, "header line too long");
        return Ok(None);
    };
    let message: Message = serde_json::from_slice(&inbox[..end]).context("invalid header")?;
    ensure!(
        message.bytes <= (SIDE * SIDE * 4) as usize,
        "payload too large"
    );
    if let Some(image) = &message.image {
        image.check(message.bytes)?;
    }
    let start = end + 1;
    if inbox.len() < start + message.bytes {
        return Ok(None);
    }
    let rest = inbox.split_off(start + message.bytes);
    let payload = std::mem::replace(inbox, rest).split_off(start);
    Ok(Some((message, payload)))
}

/// Not a `.sock`: tools that search the runtime directory for `niri*.sock` would connect here
/// and take the pointer away from the companion.
fn beside(ipc: &Path) -> PathBuf {
    ipc.with_extension("companion")
}

impl Client {
    /// Read what has arrived, so that a picture does not take several rounds of the event loop.
    /// Returns whether the connection is still open.
    fn receive(&mut self) -> bool {
        let mut chunk = [0; 64 * 1024];
        for _ in 0..ROUND {
            match self.stream.read(&mut chunk) {
                Ok(n) if n > 0 => self.inbox.extend_from_slice(&chunk[..n]),
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => return true,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => (),
                _ => return false,
            }
        }
        true
    }
}

impl PointerCompanion {
    /// `ipc` is niri's own socket. The companion's socket sits next to it.
    pub fn new(event_loop: LoopHandle<'static, State>, ipc: Option<&Path>) -> Self {
        let socket = ipc.and_then(|ipc| {
            let path = beside(ipc);
            match listen(&event_loop, &path) {
                Ok(()) => Some(path),
                Err(err) => {
                    warn!("error listening for a pointer companion: {err:#}");
                    None
                }
            }
        });
        Self {
            event_loop,
            socket,
            client: None,
            clients: 0,
            layers: BTreeMap::new(),
            text_caret: None,
            caret: None,
            told: Told::default(),
            wants_frame: false,
        }
    }

    /// Take over from the previous companion, whose pictures stay until the new one sends some.
    pub fn attach(&mut self, stream: UnixStream) -> anyhow::Result<()> {
        stream.set_nonblocking(true)?;
        let source = Generic::new(stream.try_clone()?, Interest::READ, Mode::Level);
        self.clients += 1;
        let id = self.clients;
        let token = self
            .event_loop
            .insert_source(source, move |_, _, state| {
                Ok(match state.niri.read_companion(id) {
                    true => PostAction::Continue,
                    false => PostAction::Remove,
                })
            })
            .map_err(|err| err.error)?;
        self.tell(json!({"bye": {"reason": "replaced"}}));
        self.drop_client(true);
        self.client = Some(Client {
            id,
            stream,
            token,
            inbox: Vec::new(),
            outbox: Vec::new(),
        });
        self.told = Told::default();
        self.wants_frame = false;
        self.tell(json!({"hello": {"protocol": PROTOCOL, "shown": Shown::ALL}}));
        Ok(())
    }

    fn drop_client(&mut self, remove_source: bool) {
        let Some(client) = self.client.take() else {
            return;
        };
        if remove_source {
            self.event_loop.remove(client.token);
        }
        // Without a successor the ordinary pointer returns.
        let timer = Timer::from_duration(GRACE);
        let res = self.event_loop.insert_source(timer, |_, _, state| {
            let companion = &mut state.niri.companion;
            let owner = companion.client.as_ref().map(|c| c.id);
            let before = companion.layers.len();
            companion
                .layers
                .retain(|_, layer| Some(layer.owner) == owner);
            if companion.layers.len() != before {
                state.niri.queue_redraw_all();
            }
            TimeoutAction::Drop
        });
        if let Err(err) = res {
            warn!("error waiting for the next pointer companion: {err}");
            self.layers.clear();
        }
    }

    pub fn is_attached(&self) -> bool {
        self.client.is_some()
    }

    pub fn draws(&self, shown: Shown) -> bool {
        self.layers.values().any(|layer| layer.shown == shown)
    }

    fn tell(&mut self, message: Value) {
        let Some(client) = &mut self.client else {
            return;
        };
        client.outbox.extend(message.to_string().into_bytes());
        client.outbox.push(b'\n');
        let failed = match client.stream.write(&client.outbox) {
            Ok(n) => {
                client.outbox.drain(..n);
                None
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => None,
            Err(err) => Some(err.to_string()),
        };
        let hung = (client.outbox.len() > BACKLOG).then(|| "it stopped reading".to_owned());
        if let Some(reason) = failed.or(hung) {
            warn!("disconnecting the pointer companion: {reason}");
            self.drop_client(true);
        }
    }

    /// Tell the companion about something that happened just now.
    fn notify(&mut self, kind: &str, mut body: Value) {
        body["t"] = json!(get_monotonic_time().as_micros() as u64);
        self.tell(json!({ kind: body }));
    }

    fn paint(&mut self, owner: u64, image: Image, pixels: &[u8]) {
        // The first picture of a new companion replaces everything its predecessor left.
        self.layers.retain(|_, layer| layer.owner == owner);
        let size = (image.width, image.height);
        let area = Rectangle::new(
            (image.x, image.y).into(),
            (image.width / image.scale, image.height / image.scale).into(),
        );
        if let Some(layer) = self
            .layers
            .get_mut(&image.layer)
            .filter(|layer| layer.size == size && layer.area.size == area.size)
        {
            layer.anchor = image.anchor;
            layer.shown = image.shown;
            layer.area = area;
            layer
                .buffer
                .render()
                .draw::<_, std::convert::Infallible>(|data| {
                    data.copy_from_slice(pixels);
                    Ok(vec![Rectangle::from_size(size.into())])
                })
                .expect("copying is infallible");
            return;
        }
        let buffer = MemoryRenderBuffer::from_slice(
            pixels,
            Fourcc::Abgr8888,
            size,
            image.scale,
            Transform::Normal,
            None,
        );
        self.layers.insert(
            image.layer,
            Layer {
                owner,
                buffer,
                size,
                anchor: image.anchor,
                shown: image.shown,
                area,
            },
        );
    }
}

/// Everything but motion, which is reported once per loop from the final position.
fn describe<I: InputBackend>(event: &InputEvent<I>) -> Option<(&'static str, Value)> {
    match event {
        // Which key it was is nobody's business.
        InputEvent::Keyboard { event } => {
            (event.state() == KeyState::Pressed).then(|| ("typing", json!({})))
        }
        InputEvent::PointerButton { event } => {
            let down = event.state() == ButtonState::Pressed;
            Some(("button", json!({"code": event.button_code(), "down": down})))
        }
        InputEvent::PointerAxis { event } => Some(("scroll", scroll::<I>(event))),
        _ => gesture(event).map(|body| ("gesture", body)),
    }
}

fn scroll<I: InputBackend>(event: &I::PointerAxisEvent) -> Value {
    let source = match event.source() {
        AxisSource::Finger => "finger",
        AxisSource::Continuous => "continuous",
        AxisSource::Wheel => "wheel",
        AxisSource::WheelTilt => "tilt",
    };
    json!({
        "source": source,
        "x": event.amount(Axis::Horizontal),
        "y": event.amount(Axis::Vertical),
        "x120": event.amount_v120(Axis::Horizontal),
        "y120": event.amount_v120(Axis::Vertical),
    })
}

fn gesture<I: InputBackend>(event: &InputEvent<I>) -> Option<Value> {
    let begin =
        |kind: &str, fingers: u32| json!({"kind": kind, "phase": "begin", "fingers": fingers});
    let end =
        |kind: &str, cancelled: bool| json!({"kind": kind, "phase": "end", "cancelled": cancelled});
    use InputEvent::*;
    Some(match event {
        GestureSwipeBegin { event } => begin("swipe", event.fingers()),
        GesturePinchBegin { event } => begin("pinch", event.fingers()),
        GestureHoldBegin { event } => begin("hold", event.fingers()),
        GestureSwipeEnd { event } => end("swipe", event.cancelled()),
        GesturePinchEnd { event } => end("pinch", event.cancelled()),
        GestureHoldEnd { event } => end("hold", event.cancelled()),
        GestureSwipeUpdate { event } => json!({
            "kind": "swipe", "phase": "update", "dx": event.delta_x(), "dy": event.delta_y(),
        }),
        GesturePinchUpdate { event } => json!({
            "kind": "pinch", "phase": "update", "dx": event.delta_x(), "dy": event.delta_y(),
            "scale": event.scale(), "rotation": event.rotation(),
        }),
        _ => return None,
    })
}

impl Drop for PointerCompanion {
    fn drop(&mut self) {
        if let Some(path) = &self.socket {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn listen(event_loop: &LoopHandle<'static, State>, path: &Path) -> anyhow::Result<()> {
    let listener = UnixListener::bind(path).context("error binding socket")?;
    listener.set_nonblocking(true)?;
    let source = Generic::new(listener, Interest::READ, Mode::Level);
    event_loop
        .insert_source(source, |_, listener, state| {
            match listener.accept() {
                Ok((stream, _)) => {
                    if let Err(err) = state.niri.companion.attach(stream) {
                        warn!("error accepting a pointer companion: {err:#}");
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => (),
                Err(err) => return Err(err),
            }
            Ok(PostAction::Continue)
        })
        .map_err(|err| err.error)?;
    Ok(())
}

impl Niri {
    /// Pass an input event on, unless the session is locked.
    pub fn tell_companion<I: InputBackend>(&mut self, event: &InputEvent<I>) {
        if !self.companion.is_attached() || self.is_locked() {
            return;
        }
        if let Some((kind, body)) = describe(event) {
            self.companion.notify(kind, body);
        }
    }

    /// Handle what the companion sent. Returns whether to keep listening to it.
    fn read_companion(&mut self, id: u64) -> bool {
        let Some(client) = self.companion.client.as_mut().filter(|c| c.id == id) else {
            return false;
        };
        let open = client.receive();
        if !self.obey_companion(id) {
            return false;
        }
        if !open {
            debug!("the pointer companion disconnected");
            self.companion.drop_client(false);
        }
        open
    }

    /// Carry out every complete message. Returns whether the companion makes sense.
    fn obey_companion(&mut self, id: u64) -> bool {
        loop {
            let client = self.companion.client.as_mut().unwrap();
            let (message, payload) = match next_message(&mut client.inbox) {
                Ok(Some(message)) => message,
                Ok(None) => return true,
                Err(err) => {
                    warn!("disconnecting the pointer companion: {err:#}");
                    self.companion.drop_client(false);
                    return false;
                }
            };
            self.companion.wants_frame |= message.frame.is_some();
            let replaced = self.companion.draws(Shown::Pointer);
            self.redraw_companion();
            if let Some(image) = message.image {
                self.companion.paint(id, image, &payload);
            }
            if let Some(clear) = message.clear {
                self.companion
                    .layers
                    .retain(|n, _| clear.layer.is_some_and(|layer| layer != *n));
            }
            self.redraw_companion();
            if self.companion.draws(Shown::Pointer) != replaced {
                // The ordinary pointer leaves or returns.
                self.queue_redraw_all();
            }
        }
    }

    fn companion_shows(&self, shown: Shown) -> bool {
        match shown {
            Shown::Pointer => self.companion_visible(),
            Shown::Caret => self.companion.caret.is_some(),
            Shown::Always => !self.is_locked() && !self.screenshot_ui.is_open(),
        }
    }

    /// The pictures of these kinds that are visible now, from top to bottom, and where they are.
    pub fn companion_pictures<'a>(
        &'a self,
        kinds: &[Shown],
    ) -> impl Iterator<Item = (&'a MemoryRenderBuffer, Rectangle<f64, Logical>)> + 'a {
        let visible: Vec<Shown> = kinds
            .iter()
            .copied()
            .filter(|shown| self.companion_shows(*shown))
            .collect();
        let pointer = self.seat.get_pointer().unwrap().current_location();
        let layers = self.companion.layers.values().rev();
        layers
            .filter(move |layer| visible.contains(&layer.shown))
            .map(move |layer| {
                let mut area = layer.area.to_f64();
                if layer.anchor == Anchor::Pointer {
                    area.loc += pointer;
                }
                (&layer.buffer, area)
            })
    }

    /// The output whose refresh the companion draws for: the one with the pointer, unless only
    /// other pictures are visible. Then it is the one with the caret or the topmost picture.
    fn companion_output(&self) -> Option<Output> {
        let pointer = self.companion_visible();
        if pointer && self.companion.draws(Shown::Pointer) {
            return self.output_under_cursor();
        }
        if self.companion.draws(Shown::Caret) {
            if let Some(caret) = &self.companion.caret {
                return Some(caret.output.clone());
            }
        }
        self.companion_pictures(&[Shown::Always])
            .find_map(|(_, area)| self.output_showing_most_of(area))
            .or_else(|| self.output_under_cursor().filter(|_| pointer))
    }

    fn output_showing_most_of(&self, area: Rectangle<f64, Logical>) -> Option<Output> {
        let shared = |output: &Output| {
            let screen = self.global_space.output_geometry(output)?.to_f64();
            let part = area.intersection(screen)?;
            Some(part.size.w * part.size.h)
        };
        self.global_space
            .outputs()
            .filter_map(|output| Some((output, shared(output)?)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(output, _)| output.clone())
    }

    /// Tell a companion that asked for it that the output it draws for has been drawn.
    pub fn frame_companion(&mut self, output: &Output) {
        if !self.companion.wants_frame || self.companion_output().as_ref() != Some(output) {
            return;
        }
        self.companion.wants_frame = false;
        let clock = &self.output_state[output].frame_clock;
        // In this order the next refresh is never in the past.
        let times = [get_monotonic_time(), clock.next_presentation_time()];
        let [t, next] = times.map(|time| time.as_micros() as u64);
        self.companion
            .tell(json!({"frame": {"t": t, "next": next}}));
    }

    /// Redraw the outputs that show a picture, or every output while there is none.
    fn redraw_companion(&mut self) {
        if self.companion.layers.is_empty() {
            self.queue_redraw_all();
            return;
        }
        let areas: Vec<_> = self
            .companion_pictures(&Shown::ALL)
            .map(|picture| picture.1)
            .collect();
        let outputs: Vec<Output> = self
            .global_space
            .outputs()
            .filter(|output| {
                let screen = self.global_space.output_geometry(output).unwrap().to_f64();
                areas.iter().any(|area| area.overlaps(screen))
            })
            .cloned()
            .collect();
        for output in outputs {
            self.queue_redraw(&output);
        }
    }

    /// Whether niri would show an ordinary mouse pointer now.
    pub fn companion_visible(&self) -> bool {
        self.pointer_visibility.is_visible()
            && !matches!(
                self.cursor_manager.cursor_image(),
                CursorImageStatus::Hidden
            )
            && self.tablet_cursor_location.is_none()
            && !self.is_locked()
            && !self.screenshot_ui.is_open()
    }

    /// Find the text caret on the screen, unless it is out of sight.
    fn visible_caret(&self) -> Option<Caret> {
        let (surface, area) = self.companion.text_caret.as_ref()?;
        if self.is_locked()
            || self.screenshot_ui.is_open()
            || self.layout.is_overview_open()
            || self.layout.overview_zoom() != 1.
        {
            return None;
        }

        let popup = self.popups.find_popup(surface);
        let root = match &popup {
            Some(popup) => find_popup_root_surface(popup).ok()?,
            None => surface.clone(),
        };
        let (output, mut loc) = if let Some((mapped, _)) = self.layout.find_window_and_output(&root)
        {
            let (output, mut loc) = self.layout.window_render_loc(&mapped.window)?;
            if popup.is_none() {
                // Shadows of the window's own are outside its geometry.
                loc += mapped.buf_loc().to_f64();
            }
            (output, loc)
        } else {
            self.layout.outputs().find_map(|output| {
                let map = layer_map_for_output(output);
                let layer = map.layer_for_surface(&root, WindowSurfaceType::TOPLEVEL)?;
                let bob = self.mapped_layer_surfaces.get(layer)?.bob_offset();
                Some((output, map.layer_geometry(layer)?.loc.to_f64() + bob))
            })?
        };
        if let Some(popup) = popup {
            let (_, offset) =
                PopupManager::popups_for_surface(&root).find(|(other, _)| *other == popup)?;
            loc += (offset - popup.geometry().loc).to_f64();
        }

        let screen = self.global_space.output_geometry(output)?.to_f64();
        let mut area = area.to_f64();
        area.loc += screen.loc + loc;
        area.overlaps(screen).then(|| Caret {
            output: output.clone(),
            area,
        })
    }

    /// Follow the text caret and report it if it changed since the last call.
    fn refresh_companion_caret(&mut self) {
        if !self.seat.input_method().has_instance() {
            // An input method that crashed did not dismiss its popup.
            self.companion.text_caret = None;
        }
        let used = self.companion.is_attached() || self.companion.draws(Shown::Caret);
        let caret = used.then(|| self.visible_caret()).flatten();
        let appeared = caret.is_some() != self.companion.caret.is_some();
        self.companion.caret = caret;
        if appeared && self.companion.draws(Shown::Caret) {
            self.queue_redraw_all();
        }

        let caret = self.companion.caret.as_ref().map(|caret| {
            json!({
                "x": caret.area.loc.x, "y": caret.area.loc.y,
                "width": caret.area.size.w, "height": caret.area.size.h,
                "scale": caret.output.current_scale().fractional_scale(),
            })
        });
        if self.companion.told.caret != caret {
            self.companion.tell(json!({"caret": caret}));
            self.companion.told.caret = caret;
        }
    }

    /// Report the pointer's position, output and looks and the text caret if they changed since
    /// the last call.
    pub fn refresh_companion(&mut self) {
        self.refresh_companion_caret();
        if !self.companion.is_attached() {
            return;
        }
        let shape = match self.cursor_manager.cursor_image() {
            CursorImageStatus::Hidden => "hidden",
            CursorImageStatus::Surface(_) => "custom",
            CursorImageStatus::Named(icon) => icon.name(),
        };
        let look = json!({"look": {"visible": self.companion_visible(), "shape": shape}});
        if self.companion.told.look.as_ref() != Some(&look) {
            self.companion.tell(look.clone());
            self.companion.told.look = Some(look);
        }
        if self.is_locked() {
            return;
        }
        if let Some(output) = self.output_under_cursor() {
            let area = self.global_space.output_geometry(&output).unwrap();
            let refresh = self.output_state[&output].frame_clock.refresh_interval();
            let output = json!({"output": {
                "name": output.name(),
                "x": area.loc.x, "y": area.loc.y,
                "width": area.size.w, "height": area.size.h,
                "scale": output.current_scale().fractional_scale(),
                "refresh_us": refresh.map(|r| r.as_micros() as u64),
            }});
            if self.companion.told.output.as_ref() != Some(&output) {
                self.companion.tell(output.clone());
                self.companion.told.output = Some(output);
            }
        }
        let position = self.seat.get_pointer().unwrap().current_location();
        let before = self.companion.told.position.replace(position);
        if before != Some(position) {
            let moved = before.map_or_else(Point::default, |before| position - before);
            self.companion.notify(
                "motion",
                json!({"x": position.x, "y": position.y, "dx": moved.x, "dy": moved.y}),
            );
        }
    }
}
