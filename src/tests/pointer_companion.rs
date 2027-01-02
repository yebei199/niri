use std::io::{BufRead as _, BufReader, ErrorKind, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use serde_json::{json, Value};
use smithay::backend::input::{
    Axis, AxisRelativeDirection, AxisSource, ButtonState, Event, GestureBeginEvent,
    GestureEndEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
    GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent,
    GestureSwipeUpdateEvent, InputEvent, InputTime, KeyState, Keycode, PointerAxisEvent,
    PointerButtonEvent,
};
use smithay::backend::renderer::element::Element as _;
use smithay::desktop::{PopupKind, PopupManager};
use smithay::input::pointer::{CursorIcon, CursorImageStatus, MotionEvent};
use smithay::output::{Output, Scale as OutputScale};
use smithay::reexports::wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3::ZwpTextInputManagerV3, zwp_text_input_v3::ZwpTextInputV3,
};
use smithay::reexports::wayland_protocols::xdg::shell::client::xdg_popup::XdgPopup;
use smithay::reexports::wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};
use smithay::reexports::wayland_protocols::xdg::shell::client::xdg_positioner::{
    Anchor, Gravity, XdgPositioner,
};
use smithay::reexports::wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2, zwp_input_method_v2::ZwpInputMethodV2,
    zwp_input_popup_surface_v2::ZwpInputPopupSurfaceV2,
};
use smithay::reexports::wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::Layer;
use smithay::reexports::wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::KeyboardInteractivity;
use smithay::utils::{Physical, Rectangle, Scale, SERIAL_COUNTER};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{delegate_noop, Connection, Dispatch, Proxy, QueueHandle};

use super::animations::set_time;
use super::client::{Client, ClientId, LayerConfigureProps, State as ClientState};
use super::test_input_backend::{TestInputBackend, TestInputDevice, TestKeyboardKeyEvent};
use super::Fixture;
use crate::niri::PointerVisibility;
use crate::render_helpers::{RenderCtx, RenderTarget};

struct Companion(BufReader<UnixStream>);

impl Companion {
    fn attach(f: &mut Fixture) -> Self {
        let (ours, theirs) = UnixStream::pair().unwrap();
        ours.set_nonblocking(true).unwrap();
        f.niri().companion.attach(theirs).unwrap();
        f.state.server.dispatch();
        Self(BufReader::new(ours))
    }

    /// Everything niri has said since the last call.
    fn heard(&mut self) -> Vec<Value> {
        let mut out = vec![];
        let mut line = String::new();
        while self.0.read_line(&mut line).is_ok_and(|n| n > 0) {
            out.push(serde_json::from_str(&line).unwrap());
            line.clear();
        }
        out
    }

    fn send(&mut self, f: &mut Fixture, data: &[u8]) {
        let mut rest = data;
        while !rest.is_empty() {
            match self.0.get_mut().write(rest) {
                Ok(n) => rest = &rest[n..],
                Err(err) => assert_eq!(err.kind(), ErrorKind::WouldBlock),
            }
            f.state.server.dispatch();
            if !f.niri().companion.is_attached() {
                return;
            }
        }
        // What the socket holds takes several rounds to read.
        for _ in 0..8 {
            f.state.server.dispatch();
        }
    }

    fn show(&mut self, f: &mut Fixture, image: Value) {
        let bytes = image["width"].as_u64().unwrap() * image["height"].as_u64().unwrap() * 4;
        self.send(f, &picture(image, bytes as usize));
    }
}

fn picture(image: Value, bytes: usize) -> Vec<u8> {
    let mut data = json!({"bytes": bytes, "image": image})
        .to_string()
        .into_bytes();
    data.push(b'\n');
    data.resize(data.len() + bytes, 255);
    data
}

fn fixture() -> (Fixture, Output, Output) {
    let mut f = Fixture::new();
    f.niri_state().backend.headless().add_renderer().unwrap();
    f.add_output(1, (1280, 720));
    f.add_output(2, (1280, 720));
    let outputs = (f.niri_output(1), f.niri_output(2));
    point(&mut f, 100., 200.);
    (f, outputs.0, outputs.1)
}

fn point(f: &mut Fixture, x: f64, y: f64) {
    let state = f.niri_state();
    let pointer = state.niri.seat.get_pointer().unwrap();
    let event = MotionEvent {
        location: (x, y).into(),
        serial: SERIAL_COUNTER.next_serial(),
        time: InputTime::from_millis(0),
    };
    pointer.motion(state, None, &event);
    f.state.server.dispatch();
}

/// The areas the pointer covers on an output.
fn drawn(f: &mut Fixture, output: &Output) -> Vec<Rectangle<i32, Physical>> {
    let state = f.niri_state();
    let mut areas = vec![];
    state
        .backend
        .with_primary_renderer(|renderer| {
            state.niri.render_pointer(renderer, output, &mut |element| {
                areas.push(element.geometry(Scale::from(1.)))
            });
        })
        .unwrap();
    areas
}

fn area(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Physical> {
    Rectangle::new((x, y).into(), (w, h).into())
}

#[test]
fn pictures_follow_the_pointer_or_stay_on_the_screen() {
    let (mut f, first, second) = fixture();
    let ordinary = drawn(&mut f, &first);
    let mut c = Companion::attach(&mut f);
    assert_eq!(drawn(&mut f, &first), ordinary);

    c.show(&mut f, json!({"width": 40, "height": 30, "x": -5, "y": -7}));
    assert_eq!(drawn(&mut f, &first), [area(95, 193, 40, 30)]);
    assert!(drawn(&mut f, &second).is_empty());
    c.show(
        &mut f,
        json!({"layer": 2, "anchor": "screen", "scale": 2, "width": 400, "height": 200, "x": 1200, "y": 9}),
    );
    point(&mut f, 300., 300.);
    // The top layer comes first. This one spans both outputs.
    let kept = area(1200, 9, 200, 100);
    assert_eq!(drawn(&mut f, &first), [kept, area(295, 293, 40, 30)]);
    assert_eq!(drawn(&mut f, &second), [area(-80, 9, 200, 100)]);

    // Same byte count, other shape.
    c.show(&mut f, json!({"width": 30, "height": 40, "x": 0, "y": 0}));
    assert_eq!(drawn(&mut f, &first), [kept, area(300, 300, 30, 40)]);
    c.send(&mut f, b"{\"clear\": {\"layer\": 2}}\n");
    assert_eq!(drawn(&mut f, &first), [area(300, 300, 30, 40)]);
    c.send(&mut f, b"{\"clear\": {}}\n");
    assert_eq!(drawn(&mut f, &first).len(), ordinary.len());
}

#[test]
fn a_companion_hears_about_a_refresh_once_per_request() {
    let (mut f, first, second) = fixture();
    let mut c = Companion::attach(&mut f);
    let frames = |c: &mut Companion| -> Vec<_> {
        let heard = c.heard().into_iter();
        heard.filter_map(|m| m.get("frame").cloned()).collect()
    };
    let draw = |f: &mut Fixture, output| f.niri().send_frame_callbacks(output, true);
    draw(&mut f, &first);
    assert!(frames(&mut c).is_empty());

    f.niri().tablet_cursor_location = Some((5., 5.).into());
    c.send(&mut f, b"{\"frame\": {}}\n");
    draw(&mut f, &first);
    f.niri().tablet_cursor_location = None;
    draw(&mut f, &second);
    assert!(frames(&mut c).is_empty());
    draw(&mut f, &first);
    draw(&mut f, &first);
    let heard = frames(&mut c);
    assert_eq!(heard.len(), 1);
    assert!(heard[0]["next"].as_u64() >= heard[0]["t"].as_u64());

    // The successor did not ask.
    c.send(&mut f, b"{\"frame\": {}}\n");
    let mut other = Companion::attach(&mut f);
    draw(&mut f, &first);
    assert!(frames(&mut other).is_empty());
}

#[test]
fn applications_tablets_and_silence_win_over_pictures() {
    let (mut f, first, _) = fixture();
    let mut c = Companion::attach(&mut f);
    let size = json!({"width": 77, "height": 77, "x": 0, "y": 0});
    c.show(&mut f, size);
    let shows = |f: &mut Fixture| drawn(f, &first).iter().any(|a| a.size.w == 77);
    assert!(shows(&mut f));
    f.niri().tablet_cursor_location = Some((5., 5.).into());
    assert!(!shows(&mut f));
    f.niri().tablet_cursor_location = None;
    let manager = |f: &mut Fixture, image| f.niri().cursor_manager.set_cursor_image(image);
    manager(&mut f, CursorImageStatus::Hidden);
    assert_eq!(drawn(&mut f, &first), []);
    manager(&mut f, CursorImageStatus::default_named());
    assert!(shows(&mut f));
}

#[test]
fn a_restarted_companion_takes_over_and_a_lost_one_is_forgotten() {
    let (mut f, first, _) = fixture();
    let widths =
        |f: &mut Fixture| -> Vec<_> { drawn(f, &first).iter().map(|a| a.size.w).collect() };
    let ordinary = widths(&mut f);
    let image = |w: i32| json!({"width": w, "height": 9, "x": 0, "y": 0});
    let mut old = Companion::attach(&mut f);
    old.show(&mut f, image(61));
    old.show(
        &mut f,
        json!({"layer": 1, "width": 62, "height": 9, "x": 0, "y": 0}),
    );
    drop(old);
    f.state.server.dispatch();
    assert_eq!(widths(&mut f), [62, 61]);
    let mut new = Companion::attach(&mut f);
    assert_eq!(widths(&mut f), [62, 61]);
    new.show(&mut f, image(63));
    assert_eq!(widths(&mut f), [63]);

    // A second connection replaces a live one.
    let mut newest = Companion::attach(&mut f);
    let last = new.heard().pop().unwrap();
    assert_eq!(last["bye"]["reason"], "replaced");
    assert_eq!(new.0.read(&mut [0; 1]).unwrap(), 0);
    newest.show(&mut f, image(64));
    // The timers of the earlier ones leave the newest alone.
    std::thread::sleep(Duration::from_millis(2100));
    f.state.server.dispatch();
    assert_eq!(widths(&mut f), [64]);
    drop(newest);
    f.state.server.dispatch();
    std::thread::sleep(Duration::from_millis(2100));
    f.state.server.dispatch();
    assert_eq!(widths(&mut f), ordinary);
}

#[test]
fn messages_survive_splitting_and_unknown_kinds() {
    let (mut f, first, _) = fixture();
    let mut c = Companion::attach(&mut f);
    let data = picture(
        json!({"width": 21, "height": 3, "x": 0, "y": 0, "glow": 1}),
        252,
    );
    for part in data.chunks(50) {
        c.send(&mut f, part);
    }
    assert_eq!(drawn(&mut f, &first)[0].size.w, 21);
    let mut both = b"{\"bytes\": 5, \"sound\": {}}\nhello".to_vec();
    both.extend(picture(
        json!({"width": 22, "height": 3, "x": 0, "y": 0}),
        264,
    ));
    c.send(&mut f, &both);
    assert_eq!(drawn(&mut f, &first)[0].size.w, 22);
}

#[test]
fn nonsense_disconnects_only_the_companion() {
    let image = |change: Value| {
        let mut image = json!({"width": 4, "height": 4, "x": 0, "y": 0});
        for (key, value) in change.as_object().unwrap() {
            image[key] = value.clone();
        }
        picture(image, 64)
    };
    let mut cases = vec![
        b"nonsense\n".to_vec(),
        vec![b' '; 5000],
        b"{\"bytes\": 99999999999}\n".to_vec(),
        picture(json!({"width": 4, "height": 4, "x": 0, "y": 0}), 63),
    ];
    for change in [
        json!({"layer": 8}),
        json!({"scale": 0}),
        json!({"scale": 3}),
        json!({"width": 0}),
        json!({"width": -4}),
        json!({"width": 1 << 30, "height": 1 << 30}),
        json!({"x": i32::MIN}),
        json!({"anchor": "moon"}),
        json!({"shown": "never"}),
    ] {
        cases.push(image(change));
    }
    let (mut f, ..) = fixture();
    for case in cases {
        let mut c = Companion::attach(&mut f);
        c.send(&mut f, &case);
        let shown = String::from_utf8_lossy(&case[..case.len().min(90)]).into_owned();
        assert!(!f.niri().companion.is_attached(), "{shown}");
    }
    let mut c = Companion::attach(&mut f);
    c.send(&mut f, &image(json!({})));
    assert!(f.niri().companion.is_attached());
}

#[test]
fn a_companion_that_stops_reading_is_disconnected() {
    let (mut f, ..) = fixture();
    let _c = Companion::attach(&mut f);
    for i in 0..20_000 {
        if !f.niri().companion.is_attached() {
            return;
        }
        point(&mut f, f64::from(i % 1000), 0.);
    }
    panic!("the backlog grew without a limit");
}

#[test]
fn the_companion_learns_what_the_pointer_does() {
    let (mut f, ..) = fixture();
    let mut c = Companion::attach(&mut f);
    let said = c.heard();
    let kinds: Vec<_> = said
        .iter()
        .map(|v| v.as_object().unwrap().keys().next().unwrap().as_str())
        .collect();
    assert_eq!(kinds, ["hello", "look", "output", "motion"]);
    assert_eq!(said[0]["hello"]["protocol"], 1);
    assert_eq!(
        said[0]["hello"]["shown"],
        json!(["pointer", "caret", "always"])
    );
    assert_eq!(
        said[1]["look"],
        json!({"visible": true, "shape": "default"})
    );
    assert_eq!(said[2]["output"]["width"], 1280);
    assert_eq!(said[3]["motion"]["x"], 100.);

    point(&mut f, 103., 196.);
    let said = c.heard();
    assert_eq!(said.len(), 1, "{said:?}");
    let motion = &said[0]["motion"];
    assert_eq!((&motion["dx"], &motion["dy"]), (&json!(3.), &json!(-4.)));
    f.state.server.dispatch();
    assert_eq!(c.heard(), [] as [Value; 0]);

    point(&mut f, 1300., 0.);
    assert_eq!(c.heard()[0]["output"]["x"], 1280);
    let text = CursorImageStatus::Named(CursorIcon::Text);
    f.niri().cursor_manager.set_cursor_image(text);
    f.state.server.dispatch();
    assert_eq!(c.heard()[0]["look"]["shape"], "text");
}

#[test]
fn typing_is_reported_without_the_key() {
    let (mut f, ..) = fixture();
    let mut c = Companion::attach(&mut f);
    c.heard();
    for state in [KeyState::Pressed, KeyState::Released] {
        f.niri_state()
            .process_input_event(InputEvent::<TestInputBackend>::Keyboard {
                event: TestKeyboardKeyEvent {
                    time: InputTime::from_millis(0),
                    code: Keycode::new(38),
                    state,
                    count: 1,
                },
            });
    }
    let said = c.heard();
    let typing: Vec<_> = said.iter().filter(|v| v.get("typing").is_some()).collect();
    assert_eq!(typing.len(), 1);
    let fields = typing[0]["typing"].as_object().unwrap();
    assert_eq!(fields.keys().collect::<Vec<_>>(), ["t"]);
}

/// Any event of a mouse or a touchpad. Every one carries the same numbers.
pub struct TestPointerEvent(bool);

impl Event<TestInputBackend> for TestPointerEvent {
    fn time(&self) -> InputTime {
        InputTime::from_millis(0)
    }
    fn device(&self) -> TestInputDevice {
        TestInputDevice
    }
}
impl PointerButtonEvent<TestInputBackend> for TestPointerEvent {
    fn button_code(&self) -> u32 {
        0x110
    }
    fn state(&self) -> ButtonState {
        if self.0 {
            ButtonState::Pressed
        } else {
            ButtonState::Released
        }
    }
}
impl PointerAxisEvent<TestInputBackend> for TestPointerEvent {
    fn amount(&self, axis: Axis) -> Option<f64> {
        (axis == Axis::Vertical).then_some(15.)
    }
    fn amount_v120(&self, axis: Axis) -> Option<f64> {
        (axis == Axis::Vertical).then_some(120.)
    }
    fn source(&self) -> AxisSource {
        if self.0 {
            AxisSource::Wheel
        } else {
            AxisSource::Finger
        }
    }
    fn relative_direction(&self, _axis: Axis) -> AxisRelativeDirection {
        AxisRelativeDirection::Identical
    }
}
impl GestureBeginEvent<TestInputBackend> for TestPointerEvent {
    fn fingers(&self) -> u32 {
        3
    }
}
impl GestureEndEvent<TestInputBackend> for TestPointerEvent {
    fn cancelled(&self) -> bool {
        self.0
    }
}
impl GestureSwipeBeginEvent<TestInputBackend> for TestPointerEvent {}
impl GestureSwipeEndEvent<TestInputBackend> for TestPointerEvent {}
impl GesturePinchBeginEvent<TestInputBackend> for TestPointerEvent {}
impl GesturePinchEndEvent<TestInputBackend> for TestPointerEvent {}
impl GestureHoldBeginEvent<TestInputBackend> for TestPointerEvent {}
impl GestureHoldEndEvent<TestInputBackend> for TestPointerEvent {}
impl GestureSwipeUpdateEvent<TestInputBackend> for TestPointerEvent {
    fn delta_x(&self) -> f64 {
        2.
    }
    fn delta_y(&self) -> f64 {
        -3.
    }
}
impl GesturePinchUpdateEvent<TestInputBackend> for TestPointerEvent {
    fn delta_x(&self) -> f64 {
        2.
    }
    fn delta_y(&self) -> f64 {
        -3.
    }
    fn scale(&self) -> f64 {
        1.5
    }
    fn rotation(&self) -> f64 {
        10.
    }
}

#[test]
fn buttons_scrolling_and_gestures_reach_the_companion() {
    use InputEvent::*;
    let (mut f, ..) = fixture();
    let mut c = Companion::attach(&mut f);
    c.heard();
    let wheel =
        |source: &str| json!({"source": source, "x": null, "y": 15., "x120": null, "y120": 120.});
    let begin = |kind: &str| json!({"kind": kind, "phase": "begin", "fingers": 3});
    let end = |kind: &str| json!({"kind": kind, "phase": "end", "cancelled": true});
    let cases: [(InputEvent<TestInputBackend>, &str, Value); 12] = [
        (
            PointerButton {
                event: TestPointerEvent(true),
            },
            "button",
            json!({"code": 272, "down": true}),
        ),
        (
            PointerButton {
                event: TestPointerEvent(false),
            },
            "button",
            json!({"code": 272, "down": false}),
        ),
        (
            PointerAxis {
                event: TestPointerEvent(true),
            },
            "scroll",
            wheel("wheel"),
        ),
        (
            PointerAxis {
                event: TestPointerEvent(false),
            },
            "scroll",
            wheel("finger"),
        ),
        (
            GestureSwipeBegin {
                event: TestPointerEvent(true),
            },
            "gesture",
            begin("swipe"),
        ),
        (
            GesturePinchBegin {
                event: TestPointerEvent(true),
            },
            "gesture",
            begin("pinch"),
        ),
        (
            GestureHoldBegin {
                event: TestPointerEvent(true),
            },
            "gesture",
            begin("hold"),
        ),
        (
            GestureSwipeEnd {
                event: TestPointerEvent(true),
            },
            "gesture",
            end("swipe"),
        ),
        (
            GesturePinchEnd {
                event: TestPointerEvent(true),
            },
            "gesture",
            end("pinch"),
        ),
        (
            GestureHoldEnd {
                event: TestPointerEvent(true),
            },
            "gesture",
            end("hold"),
        ),
        (
            GestureSwipeUpdate {
                event: TestPointerEvent(true),
            },
            "gesture",
            json!({"kind": "swipe", "phase": "update", "dx": 2., "dy": -3.}),
        ),
        (
            GesturePinchUpdate {
                event: TestPointerEvent(true),
            },
            "gesture",
            json!({"kind": "pinch", "phase": "update", "dx": 2., "dy": -3., "scale": 1.5, "rotation": 10.}),
        ),
    ];
    for (event, kind, expected) in cases {
        f.niri().tell_companion(&event);
        let mut said = c.heard();
        assert_eq!(said.len(), 1, "{expected}");
        let mut body = said.remove(0)[kind].take();
        assert!(body.as_object_mut().unwrap().remove("t").is_some());
        assert_eq!(body, expected);
    }
}

/// For objects that only the tests in this file know.
struct Late;
impl Dispatch<WlRegistry, Late> for ClientState {
    fn event(
        _state: &mut Self,
        _registry: &WlRegistry,
        _event: wl_registry::Event,
        _data: &Late,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<XdgSurface, Late> for ClientState {
    fn event(
        _state: &mut Self,
        xdg_surface: &XdgSurface,
        event: xdg_surface::Event,
        _data: &Late,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
        }
    }
}
delegate_noop!(ClientState: ignore ZwpTextInputManagerV3);
delegate_noop!(ClientState: ignore ZwpTextInputV3);
delegate_noop!(ClientState: ignore ZwpInputMethodManagerV2);
delegate_noop!(ClientState: ignore ZwpInputMethodV2);
delegate_noop!(ClientState: ignore ZwpInputPopupSurfaceV2);
delegate_noop!(ClientState: ignore XdgPositioner);
delegate_noop!(ClientState: ignore XdgPopup);

fn bind<I: Proxy + 'static>(client: &Client) -> I
where
    ClientState: Dispatch<I, ()>,
{
    let registry = client.display.get_registry(&client.qh, Late);
    let mut globals = client.state.globals.iter();
    let global = globals.find(|g| g.interface == I::interface().name);
    registry.bind(global.unwrap().name, 1, &client.qh, ())
}

/// A client that is the application and the input method at once.
struct Typist {
    id: ClientId,
    text_input: ZwpTextInputV3,
    input_method: ZwpInputMethodV2,
}

impl Typist {
    fn new(f: &mut Fixture) -> Self {
        let id = f.add_client();
        let client = f.client(id);
        let seat = client.state.seats.keys().next().unwrap().clone();
        let text_inputs: ZwpTextInputManagerV3 = bind(client);
        let input_methods: ZwpInputMethodManagerV2 = bind(client);
        let input_method = input_methods.get_input_method(&seat, &client.qh, ());
        let text_input = text_inputs.get_text_input(&seat, &client.qh, ());
        f.roundtrip(id);
        Self {
            id,
            text_input,
            input_method,
        }
    }

    /// Show a candidate window, from which on niri hears about the caret.
    fn suggest(&self, f: &mut Fixture) {
        let client = f.client(self.id);
        let surface = client.state.create_surface();
        self.input_method
            .get_input_popup_surface(&surface, &client.qh, ());
        f.roundtrip(self.id);
    }

    /// A window with a shadow of 20 pixels on the left and 10 at the top.
    fn open_window(&self, f: &mut Fixture, (w, h): (u16, u16)) -> WlSurface {
        let window = f.client(self.id).create_window();
        let surface = window.surface.clone();
        window.commit();
        f.roundtrip(self.id);
        let window = f.client(self.id).window(&surface);
        window.attach_new_buffer();
        window.set_size(w + 40, h + 40);
        let size = (i32::from(w), i32::from(h));
        window
            .xdg_surface
            .set_window_geometry(20, 10, size.0, size.1);
        window.ack_last_and_commit();
        f.double_roundtrip(self.id);
        f.niri_complete_animations();
        surface
    }

    fn enable(&self, f: &mut Fixture) {
        self.text_input.enable();
        self.text_input.commit();
        f.double_roundtrip(self.id);
    }

    fn caret_at(&self, f: &mut Fixture, x: i32, y: i32) {
        self.text_input.set_cursor_rectangle(x, y, 1, 16);
        self.text_input.commit();
        f.double_roundtrip(self.id);
    }
}

fn carets(c: &mut Companion) -> Vec<Value> {
    let heard = c.heard().into_iter();
    heard.filter_map(|m| m.get("caret").cloned()).collect()
}

fn caret(x: f64, y: f64, scale: f64) -> Value {
    json!({"x": x, "y": y, "width": 1., "height": 16., "scale": scale})
}

/// Two windows next to each other on the first output, 16 pixels from its edges and each other.
/// The second has the focus and a caret.
fn typing() -> (Fixture, Output, Output, Companion, Typist) {
    let (mut f, first, second) = fixture();
    f.niri_focus_output(1);
    let t = Typist::new(&mut f);
    t.open_window(&mut f, (500, 600));
    t.open_window(&mut f, (500, 600));
    let mut c = Companion::attach(&mut f);
    c.heard();
    t.enable(&mut f);
    t.suggest(&mut f);
    t.caret_at(&mut f, 120, 60);
    (f, first, second, c, t)
}

#[test]
fn the_caret_is_reported_where_it_is_on_the_screen() {
    let (mut f, _, _, mut c, t) = typing();
    // 16 + 500 + 16 + 120 - 20 and 16 + 60 - 10.
    assert_eq!(carets(&mut c), [caret(632., 66., 1.)]);
    t.caret_at(&mut f, 120, 60);
    assert_eq!(carets(&mut c), [] as [Value; 0]);
    t.caret_at(&mut f, 130, 60);
    assert_eq!(carets(&mut c), [caret(642., 66., 1.)]);

    // A newcomer is told at once.
    let mut c = Companion::attach(&mut f);
    assert_eq!(carets(&mut c), [caret(642., 66., 1.)]);

    // The other window does not inherit the rectangle.
    f.niri().layout.focus_left();
    f.double_roundtrip(t.id);
    assert_eq!(carets(&mut c), [Value::Null]);
    t.enable(&mut f);
    assert_eq!(carets(&mut c), [] as [Value; 0]);
    t.caret_at(&mut f, 120, 60);
    assert_eq!(carets(&mut c), [caret(116., 66., 1.)]);

    t.text_input.disable();
    t.text_input.commit();
    f.double_roundtrip(t.id);
    assert_eq!(carets(&mut c), [Value::Null]);
}

#[test]
fn an_input_method_that_dies_takes_the_caret_along() {
    let (mut f, _, _, mut c, t) = typing();
    assert_eq!(carets(&mut c).len(), 1);
    t.input_method.destroy();
    f.double_roundtrip(t.id);
    assert_eq!(carets(&mut c), [Value::Null]);
}

#[test]
fn a_closed_window_takes_the_caret_along() {
    let (mut f, _, _, mut c, t) = typing();
    assert_eq!(carets(&mut c).len(), 1);
    let window = f.client(t.id).state.windows.last().unwrap();
    window.attach_null();
    window.commit();
    f.double_roundtrip(t.id);
    assert_eq!(carets(&mut c), [Value::Null]);
}

#[test]
fn the_caret_follows_its_window_until_it_is_out_of_sight() {
    let (mut f, first, _, mut c, t) = typing();
    carets(&mut c);
    // Without a change of focus, so the text field stays active.
    let now = Duration::ZERO;
    let layout = &mut f.niri().layout;
    layout.view_offset_gesture_begin(&first, None, true);
    layout.view_offset_gesture_update(-100., now, true);
    f.double_roundtrip(t.id);
    let moved = carets(&mut c).pop().unwrap();
    assert!(moved["x"].as_f64().unwrap() > 632., "{moved}");
    assert_eq!(moved["y"], 66.);
    for _ in 0..20 {
        let layout = &mut f.niri().layout;
        layout.view_offset_gesture_update(-100., now, true);
    }
    f.double_roundtrip(t.id);
    assert_eq!(carets(&mut c), [Value::Null]);
}

#[test]
fn the_overview_has_no_caret() {
    let (mut f, _, _, mut c, t) = typing();
    let (surface, area) = f.niri().companion.text_caret.clone().unwrap();
    carets(&mut c);
    f.niri().layout.toggle_overview();
    f.double_roundtrip(t.id);
    assert_eq!(carets(&mut c), [Value::Null]);

    // Even if a text field was active.
    f.niri().companion.text_caret = Some((surface, area));
    f.state.server.dispatch();
    f.niri_complete_animations();
    f.state.server.dispatch();
    assert_eq!(carets(&mut c), [] as [Value; 0]);
}

#[test]
fn the_caret_follows_a_workspace_switch() {
    let (mut f, _, _, mut c, _t) = typing();
    let text_caret = f.niri().companion.text_caret.clone();
    carets(&mut c);
    set_time(f.niri(), Duration::ZERO);
    f.niri().layout.switch_workspace_down(true);
    f.state.server.dispatch();
    assert_eq!(carets(&mut c), [Value::Null]);
    // niri drops the caret along with the focus. Pretend that it did not.
    f.niri().companion.text_caret = text_caret;
    let mut y = 66.;
    for ms in [5, 10, 15] {
        set_time(f.niri(), Duration::from_millis(ms));
        f.state.server.dispatch();
        let places = carets(&mut c);
        assert_eq!(places.len(), 1);
        let before = std::mem::replace(&mut y, places[0]["y"].as_f64().unwrap());
        assert!(y < before, "{places:?}");
    }
    set_time(f.niri(), Duration::from_secs(5));
    f.state.server.dispatch();
    assert_eq!(carets(&mut c), [Value::Null]);
}

#[test]
fn the_caret_is_found_on_other_outputs_and_scales() {
    let (mut f, _, second) = fixture();
    second.change_current_state(None, None, Some(OutputScale::Fractional(1.5)), None);
    f.niri().output_resized(&second);
    f.niri_focus_output(2);
    let t = Typist::new(&mut f);
    t.open_window(&mut f, (300, 400));
    let mut c = Companion::attach(&mut f);
    t.enable(&mut f);
    t.suggest(&mut f);
    t.caret_at(&mut f, 120, 60);
    assert_eq!(carets(&mut c), [caret(1280. + 116., 66., 1.5)]);
}

#[test]
fn the_caret_is_found_in_a_popup() {
    let (mut f, _, _, mut c, t) = typing();
    carets(&mut c);
    let client = f.client(t.id);
    let qh = client.qh.clone();
    let wm_base = client.state.xdg_wm_base.clone().unwrap();
    let positioner = wm_base.create_positioner(&qh, ());
    positioner.set_size(200, 100);
    positioner.set_anchor_rect(50, 70, 1, 1);
    positioner.set_anchor(Anchor::TopLeft);
    positioner.set_gravity(Gravity::BottomRight);
    let surface = client.state.create_surface();
    let buffers = client.state.spbm.clone().unwrap();
    let viewporter = client.state.viewporter.clone().unwrap();
    let viewport = viewporter.get_viewport(&surface, &qh, ());
    let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, Late);
    let parent = client.state.windows.last().unwrap();
    xdg_surface.get_popup(Some(&parent.xdg_surface), &positioner, &qh, ());
    surface.commit();
    f.double_roundtrip(t.id);
    // A shadow of 5 pixels around the popup.
    let buffer = buffers.create_u32_rgba_buffer(0, 0, 0, 0, &qh, ());
    surface.attach(Some(&buffer), 0, 0);
    viewport.set_destination(210, 110);
    xdg_surface.set_window_geometry(5, 5, 200, 100);
    surface.commit();
    f.double_roundtrip(t.id);

    let companion = &mut f.niri().companion;
    let (window, area) = companion.text_caret.clone().unwrap();
    let (popup, _) = PopupManager::popups_for_surface(&window)
        .find(|(popup, _)| matches!(popup, PopupKind::Xdg(_)))
        .unwrap();
    companion.text_caret = Some((popup.wl_surface().clone(), area));
    f.state.server.dispatch();
    // 532 + 50 + 120 - 5 and 16 + 70 + 60 - 5.
    assert_eq!(carets(&mut c), [caret(697., 141., 1.)]);
}

#[test]
fn the_caret_is_found_in_a_launcher() {
    let (mut f, _, _) = fixture();
    f.niri_focus_output(1);
    let t = Typist::new(&mut f);
    let layer = f.client(t.id).create_layer(None, Layer::Overlay, "");
    let surface = layer.surface.clone();
    layer.set_configure_props(LayerConfigureProps {
        size: Some((400, 200)),
        kb_interactivity: Some(KeyboardInteractivity::Exclusive),
        ..Default::default()
    });
    layer.commit();
    f.roundtrip(t.id);
    let layer = f.client(t.id).layer(&surface);
    layer.attach_new_buffer();
    layer.set_size(400, 200);
    layer.ack_last_and_commit();
    f.double_roundtrip(t.id);

    let mut c = Companion::attach(&mut f);
    t.enable(&mut f);
    t.suggest(&mut f);
    t.caret_at(&mut f, 120, 60);
    // Centered: (1280 - 400) / 2 + 120 and (720 - 200) / 2 + 60.
    assert_eq!(carets(&mut c), [caret(560., 320., 1.)]);
}

/// Every element of an output that is as wide as the test pictures.
fn on_output(f: &mut Fixture, output: &Output) -> Vec<Rectangle<i32, Physical>> {
    let state = f.niri_state();
    state.niri.update_render_elements(Some(output));
    let scale = Scale::from(1.);
    state
        .backend
        .with_primary_renderer(|renderer| {
            let ctx = RenderCtx {
                renderer,
                target: RenderTarget::Output,
                xray: None,
            };
            let elements = state.niri.render_to_vec(ctx, output, true);
            let areas = elements.iter().map(|element| element.geometry(scale));
            areas.filter(|a| [77, 78].contains(&a.size.w)).collect()
        })
        .unwrap()
}

#[test]
fn caret_pictures_need_a_caret_and_not_the_pointer() {
    let (mut f, first, _, mut c, t) = typing();
    let ordinary = drawn(&mut f, &first);
    let at_caret = json!({
        "layer": 1, "width": 77, "height": 9, "x": 632, "y": 50, "anchor": "screen", "shown": "caret",
    });
    c.show(&mut f, at_caret);
    // The ordinary pointer stays.
    assert_eq!(drawn(&mut f, &first), ordinary);
    assert_eq!(on_output(&mut f, &first), [area(632, 50, 77, 9)]);

    // The pointer is always on top.
    let at_pointer = json!({"width": 78, "height": 9, "x": 0, "y": 0, "shown": "pointer"});
    c.show(&mut f, at_pointer);
    let both = [area(100, 200, 78, 9), area(632, 50, 77, 9)];
    assert_eq!(on_output(&mut f, &first), both);
    for hidden in [PointerVisibility::Hidden, PointerVisibility::Disabled] {
        f.niri().pointer_visibility = hidden;
        assert_eq!(on_output(&mut f, &first), both[1..]);
    }
    f.niri().pointer_visibility = PointerVisibility::Visible;
    f.niri()
        .cursor_manager
        .set_cursor_image(CursorImageStatus::Hidden);
    assert_eq!(on_output(&mut f, &first), both[1..]);

    t.text_input.disable();
    t.text_input.commit();
    f.double_roundtrip(t.id);
    assert_eq!(on_output(&mut f, &first), []);
}

#[test]
fn a_picture_can_stay_without_pointer_and_caret() {
    let (mut f, first, second) = fixture();
    let mut c = Companion::attach(&mut f);
    let ordinary = drawn(&mut f, &first);
    let free = json!({
        "layer": 1, "width": 77, "height": 9, "x": 1300, "y": 50, "anchor": "screen", "shown": "always",
    });
    c.show(&mut f, free);
    assert_eq!(drawn(&mut f, &first), ordinary);
    let place = [area(20, 50, 77, 9)];
    for visibility in [
        PointerVisibility::Visible,
        PointerVisibility::Hidden,
        PointerVisibility::Disabled,
    ] {
        f.niri().pointer_visibility = visibility;
        assert_eq!(on_output(&mut f, &second), place);
        assert_eq!(on_output(&mut f, &first), []);
    }

    // It keeps time with the output it is on, although the pointer is on the other one.
    for visibility in [PointerVisibility::Hidden, PointerVisibility::Visible] {
        f.niri().pointer_visibility = visibility;
        c.heard();
        c.send(&mut f, b"{\"frame\": {}}\n");
        let heard = c.heard();
        let answers = heard.iter().filter(|m| m.get("frame").is_some());
        assert_eq!(answers.count(), 1);
    }

    c.send(&mut f, b"{\"clear\": {\"layer\": 1}}\n");
    assert_eq!(on_output(&mut f, &second), []);
}

#[test]
fn pictures_below_the_pointer_are_stacked_by_layer() {
    let (mut f, first, _, mut c, _t) = typing();
    let picture = |layer: u8, width: i32, shown: &str| {
        json!({
            "layer": layer, "width": width, "height": 9, "x": 632, "y": 50, "anchor": "screen", "shown": shown,
        })
    };
    let (caret, free) = (area(632, 50, 77, 9), area(632, 50, 78, 9));
    c.show(&mut f, picture(3, 77, "caret"));
    c.show(&mut f, picture(2, 78, "always"));
    assert_eq!(on_output(&mut f, &first), [caret, free]);
    c.send(&mut f, b"{\"clear\": {\"layer\": 2}}\n");
    c.show(&mut f, picture(4, 78, "always"));
    assert_eq!(on_output(&mut f, &first), [free, caret]);
}

#[test]
fn a_caret_picture_keeps_time_with_its_own_output() {
    let (mut f, first, second, mut c, t) = typing();
    let drawn = |f: &mut Fixture| {
        [&first, &second].map(|output| f.niri().output_state[output].frame_callback_sequence)
    };
    let answers = |c: &mut Companion| {
        let heard = c.heard();
        heard.iter().filter(|m| m.get("frame").is_some()).count()
    };
    let ask = b"{\"frame\": {}}\n";
    let picture = |shown: &str, layer: u8| {
        json!({
            "layer": layer, "width": 77, "height": 9, "x": 632, "y": 50, "anchor": "screen", "shown": shown,
        })
    };
    // The pointer is on the other output.
    point(&mut f, 1400., 200.);
    c.show(&mut f, picture("caret", 1));
    for visibility in [PointerVisibility::Visible, PointerVisibility::Hidden] {
        f.niri().pointer_visibility = visibility;
        let before = drawn(&mut f);
        c.send(&mut f, ask);
        assert_eq!(answers(&mut c), 1);
        for _ in 0..5 {
            f.state.server.dispatch();
        }
        assert_eq!(answers(&mut c), 0);
        // One output was redrawn, once.
        assert_eq!(drawn(&mut f), [before[0] + 1, before[1]]);
    }

    // Once pictures replace the visible pointer, its output counts.
    f.niri().pointer_visibility = PointerVisibility::Visible;
    c.show(&mut f, picture("pointer", 0));
    c.send(&mut f, ask);
    assert_eq!(answers(&mut c), 0);
    f.niri().queue_redraw(&second);
    f.state.server.dispatch();
    assert_eq!(answers(&mut c), 1);

    // Without a caret the request waits for the pointer.
    f.niri().pointer_visibility = PointerVisibility::Hidden;
    t.text_input.disable();
    t.text_input.commit();
    f.double_roundtrip(t.id);
    c.send(&mut f, ask);
    f.niri().queue_redraw_all();
    f.state.server.dispatch();
    assert_eq!(answers(&mut c), 0);
    f.niri().pointer_visibility = PointerVisibility::Visible;
    f.niri().queue_redraw_all();
    f.state.server.dispatch();
    assert_eq!(answers(&mut c), 1);
}

#[test]
fn a_caret_picture_comes_and_goes_with_a_redraw() {
    let (mut f, first, _, mut c, t) = typing();
    let drawn = |f: &mut Fixture| f.niri().output_state[&first].frame_callback_sequence;
    let picture = json!({
        "width": 77, "height": 9, "x": 632, "y": 50, "anchor": "screen", "shown": "caret",
    });
    c.show(&mut f, picture);
    let before = drawn(&mut f);
    // Nothing else changes on the screen.
    t.text_input.disable();
    t.text_input.commit();
    f.double_roundtrip(t.id);
    assert_eq!(drawn(&mut f), before + 1);
    t.enable(&mut f);
    assert_eq!(drawn(&mut f), before + 1);
    t.caret_at(&mut f, 120, 60);
    assert_eq!(drawn(&mut f), before + 2);
}
