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
use smithay::input::pointer::{CursorIcon, CursorImageStatus, MotionEvent};
use smithay::output::Output;
use smithay::utils::{Physical, Rectangle, Scale, SERIAL_COUNTER};

use super::test_input_backend::{TestInputBackend, TestInputDevice, TestKeyboardKeyEvent};
use super::Fixture;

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
