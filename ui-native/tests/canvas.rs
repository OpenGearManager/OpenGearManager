// SPDX-License-Identifier: MIT
//! Curve, keys and meter, each alone in a window.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::Root;
use gpui_kit::prelude::*;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, Bounds, Context, ElementId, Entity, InputEvent as _,
    Modifiers, Pixels, Point, ScrollDelta, SharedString, TestAppContext, Window, div, point, px,
    size,
};
use ogm_plugin_api::schema::{self, DeviceLayout, Kind, LayoutKey, Unit};
use ogm_ui::widgets::curve::{Axis, Curve, CurveEvent, CurvePoint};
use ogm_ui::widgets::keys::{KeyFace, Keys, KeysEvent, KeysState, Selection};
use ogm_ui::widgets::meter::Meter;
use serde_json::json;

type Draw = Box<dyn Fn(&mut App) -> AnyElement>;

/// Shows one widget.
struct Host(Draw);

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().p(px(20.)).child((self.0)(cx))
    }
}

struct Test {
    window: AnyWindowHandle,
}

impl Test {
    fn open(cx: &mut TestAppContext, draw: impl Fn(&mut App) -> AnyElement + 'static) -> Self {
        let window = cx.open_window(size(px(860.), px(600.)), |window, cx| {
            // Only an active window says that the focus moved.
            window.activate_window();
            let host = cx.new(|_| Host(Box::new(draw)));
            Root::new(host, window, cx)
        });
        cx.run_until_parked();
        Self {
            window: window.into(),
        }
    }

    fn with<R>(&self, cx: &mut TestAppContext, act: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        let result = cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                act(window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        result
    }

    fn bounds(&self, id: impl Into<ElementId>, cx: &mut TestAppContext) -> Bounds<Pixels> {
        self.with(cx, |window, _| window.find(id).bounds())
    }

    fn press(&self, keys: &str, cx: &mut TestAppContext) {
        for key in keys.split(' ') {
            self.with(cx, |window, cx| window.press(key, cx));
        }
    }

    /// Down on the element, then these moves from there, one frame each. The button stays
    /// down.
    fn drag(
        &self,
        id: impl Into<ElementId>,
        moves: &[(f32, f32)],
        modifiers: Modifiers,
        cx: &mut TestAppContext,
    ) -> Point<Pixels> {
        let mut at = self.bounds(id, cx).center();
        self.with(cx, |window, cx| {
            window.simulate_mouse_move(at, cx);
            mouse_down(window, at, cx);
        });
        for (x, y) in moves {
            at += point(px(*x), px(*y));
            self.with(cx, |window, cx| mouse_drag(window, at, modifiers, cx));
        }
        at
    }

    fn release(&self, at: Point<Pixels>, cx: &mut TestAppContext) {
        self.with(cx, |window, cx| mouse_up(window, at, cx));
    }
}

fn mouse_down(window: &mut Window, position: Point<Pixels>, cx: &mut App) {
    let event = gpui_kit::MouseDownEvent {
        position,
        click_count: 1,
        ..Default::default()
    };
    window.dispatch_event(event.to_platform_input(), cx);
}

fn mouse_drag(window: &mut Window, position: Point<Pixels>, modifiers: Modifiers, cx: &mut App) {
    let event = gpui_kit::MouseMoveEvent {
        position,
        modifiers,
        pressed_button: Some(gpui_kit::MouseButton::Left),
    };
    window.dispatch_event(event.to_platform_input(), cx);
}

fn mouse_up(window: &mut Window, position: Point<Pixels>, cx: &mut App) {
    let event = gpui_kit::MouseUpEvent {
        position,
        click_count: 1,
        ..Default::default()
    };
    window.dispatch_event(event.to_platform_input(), cx);
}

// ---- curve

struct CurveTest {
    test: Test,
    curve: Entity<Curve>,
    events: Rc<RefCell<Vec<CurveEvent>>>,
}

impl CurveTest {
    fn open(curve: Curve, points: Vec<CurvePoint>, cx: &mut TestAppContext) -> Self {
        cx.update(ogm_ui::init);
        let curve = cx.new(|_| curve);
        curve.update(cx, |curve, cx| curve.set_points(points, cx));
        let events: Rc<RefCell<Vec<_>>> = Rc::default();
        let sink = events.clone();
        cx.update(|cx| {
            let sent = cx.subscribe(&curve, move |_, e: &CurveEvent, _| {
                sink.borrow_mut().push(*e);
            });
            sent.detach();
        });
        let shown = curve.clone();
        let test = Test::open(cx, move |_| shown.clone().into_any_element());
        Self {
            test,
            curve,
            events,
        }
    }

    fn fan(cx: &mut TestAppContext) -> Self {
        let kind = Kind::Curve {
            x: schema::Axis::new("Temperature", 0., 100., Some(Unit::Celsius)),
            y: schema::Axis::new("Speed", 0., 100., Some(Unit::Percent)),
            min_points: 2,
            max_points: 4,
        };
        let curve = Curve::of_kind("Fan curve", &kind).unwrap();
        let points = [(20., 20.), (50., 40.), (80., 90.)];
        Self::open(curve, points.map(|(x, y)| CurvePoint::new(x, y)).into(), cx)
    }

    /// Points in no order, with a third value from 1 to 100.
    fn free(cx: &mut TestAppContext) -> Self {
        let curve = Curve::new("Equalizer", Axis::linear(0., 100.), Axis::linear(-20., 20.));
        let curve = curve.free().third(Axis::log(1., 100.));
        let points = vec![
            CurvePoint::new(70., 0.).z(10.),
            CurvePoint::new(30., -26.).z(10.),
            CurvePoint::new(50., 5.).z(10.).fixed_y(true),
        ];
        Self::open(curve, points, cx)
    }

    fn value(&self, cx: &TestAppContext) -> serde_json::Value {
        self.curve.read_with(cx, |curve, _| curve.value())
    }

    fn point(&self, i: usize, cx: &TestAppContext) -> (f64, f64, f64) {
        self.curve.read_with(cx, |curve, _| {
            let p = &curve.points()[i];
            (p.x, p.y, p.z)
        })
    }

    /// Pixels for one unit on both axes.
    fn unit(&self, cx: &mut TestAppContext) -> (f32, f32) {
        let (a, b) = (
            self.test.bounds(("curve-point", 0usize), cx).center(),
            self.test.bounds(("curve-point", 1usize), cx).center(),
        );
        let (p, q) = (self.point(0, cx), self.point(1, cx));
        let along = |a: Pixels, b: Pixels, p: f64, q: f64| f32::from(b - a) / (q - p) as f32;
        (along(a.x, b.x, p.0, q.0), -along(a.y, b.y, p.1, q.1))
    }
}

#[gpui_kit::test]
fn a_point_is_dragged_as_far_as_its_neighbours(cx: &mut TestAppContext) {
    let t = CurveTest::fan(cx);
    let (x, y) = t.unit(cx);
    let id = ("curve-point", 1usize);
    // In small moves, none of which is a whole step.
    let step = (x * 0.4, -y * 0.4);
    let at = t.test.drag(id, &[step; 25], Modifiers::none(), cx);
    assert_eq!(t.value(cx), json!([[20, 20], [60, 50], [80, 90]]));
    assert!(t.curve.read_with(cx, |c, _| c.is_dragging()));
    // Far off the curve and out of the window: at the neighbour and the edge.
    let far = at + point(px(2000.), px(-2000.));
    t.test
        .with(cx, |w, cx| mouse_drag(w, far, Modifiers::none(), cx));
    assert_eq!(t.value(cx), json!([[20, 20], [79, 100], [80, 90]]));
    t.test.release(far, cx);
    assert!(!t.curve.read_with(cx, |c, _| c.is_dragging()));
    assert_eq!(t.events.borrow().last(), Some(&CurveEvent::Release));
    assert_eq!(t.events.borrow()[0], CurveEvent::Select(Some(1)));
    // Not held any more.
    let back = at + point(px(-50.), px(50.));
    t.test.with(cx, |w, cx| w.simulate_mouse_move(back, cx));
    assert_eq!(t.value(cx), json!([[20, 20], [79, 100], [80, 90]]));
}

#[gpui_kit::test]
fn escape_gives_up_a_drag(cx: &mut TestAppContext) {
    let t = CurveTest::fan(cx);
    let before = t.value(cx);
    let id = ("curve-point", 1usize);
    let at = t.test.drag(id, &[(40., -30.)], Modifiers::none(), cx);
    assert_ne!(t.value(cx), before);
    t.test.press("escape", cx);
    assert_eq!(t.value(cx), before);
    t.test
        .with(cx, |w, cx| mouse_drag(w, at, Modifiers::none(), cx));
    assert_eq!(t.value(cx), before);
}

#[gpui_kit::test]
fn a_curve_works_with_the_keyboard(cx: &mut TestAppContext) {
    let t = CurveTest::fan(cx);
    // The first one goes to the window, as nothing had the focus.
    t.test.press("tab tab tab", cx);
    let selected = |cx: &TestAppContext| t.curve.read_with(cx, |c, _| c.selected());
    assert_eq!(selected(cx), Some(1));
    t.test.press("up right shift-left shift-down", cx);
    assert_eq!(t.value(cx), json!([[20, 20], [54, 44], [80, 90]]));
    assert!(
        t.test
            .with(cx, |w, _| w.try_find("curve-readout").is_some())
    );
    // One more fits, after the selected one and on the line.
    t.test.press("insert", cx);
    assert_eq!(t.value(cx), json!([[20, 20], [54, 44], [67, 67], [80, 90]]));
    assert_eq!(selected(cx), Some(2));
    t.test.press("insert", cx);
    assert_eq!(t.point(3, cx).0, 80.);
    // Two must stay.
    t.test.press("delete backspace delete", cx);
    assert_eq!(t.value(cx), json!([[20, 20], [54, 44]]));
    assert_eq!(selected(cx), Some(1));
}

#[gpui_kit::test]
fn points_are_added_and_removed_with_the_mouse(cx: &mut TestAppContext) {
    let t = CurveTest::fan(cx);
    let (x, y) = t.unit(cx);
    let first = t.test.bounds(("curve-point", 0usize), cx).center();
    let plot = t.test.bounds("curve-plot", cx);
    let at = first + point(px(x * 15.), px(-y * 50.)) - plot.origin;
    t.test.with(cx, |window, cx| {
        let options = gpui_kit::test::ClickOptions::new();
        window.click_with_options("curve-plot", options.with_offset(at).with_count(2), cx);
    });
    assert_eq!(t.value(cx), json!([[20, 20], [35, 70], [50, 40], [80, 90]]));
    assert!(t.events.borrow().contains(&CurveEvent::Add(1)));
    t.test
        .with(cx, |w, cx| w.right_click(("curve-point", 0usize), cx));
    assert_eq!(t.value(cx), json!([[35, 70], [50, 40], [80, 90]]));
    t.test.with(cx, |w, cx| w.click("curve-add", cx));
    assert_eq!(t.value(cx).as_array().unwrap().len(), 4);
    t.test.with(cx, |w, cx| w.click("curve-remove", cx));
    assert_eq!(t.value(cx).as_array().unwrap().len(), 3);
}

#[gpui_kit::test]
fn a_disabled_curve_does_not_change(cx: &mut TestAppContext) {
    let t = CurveTest::fan(cx);
    let before = t.value(cx);
    t.curve.update(cx, |curve, cx| curve.set_disabled(true, cx));
    let id = ("curve-point", 1usize);
    let at = t.test.drag(id, &[(30., 30.)], Modifiers::none(), cx);
    t.test.release(at, cx);
    t.test.press("up delete", cx);
    t.test
        .with(cx, |w, cx| w.right_click(("curve-point", 0usize), cx));
    assert_eq!(t.value(cx), before);
}

#[gpui_kit::test]
fn free_points_keep_what_is_not_moved(cx: &mut TestAppContext) {
    let t = CurveTest::free(cx);
    let id = |i: usize| ("curve-point", i);
    // Below the axis, as a band that the preamp moved there: only sideways moves only x. It
    // passes another point.
    let at = t.test.drag(id(1), &[(300., 0.)], Modifiers::none(), cx);
    t.test.release(at, cx);
    let (x, y, z) = t.point(1, cx);
    assert!(x > 60. && y == -26. && z == 10., "{x} {y} {z}");
    // One without a gain does not go up.
    let at = t.test.drag(id(2), &[(10., -50.)], Modifiers::none(), cx);
    t.test.release(at, cx);
    let (x, y, _) = t.point(2, cx);
    assert!(x > 50. && y == 5.);
}

#[gpui_kit::test]
fn the_third_value_has_shift_wheel_and_keys(cx: &mut TestAppContext) {
    let t = CurveTest::free(cx);
    let id = ("curve-point", 0usize);
    let wheel = |up: f32, cx: &mut TestAppContext| {
        let delta = ScrollDelta::Lines(point(0., up));
        t.test.with(cx, |w, cx| w.scroll(id, delta, cx));
    };
    // Not selected: the wheel is the page's.
    wheel(1., cx);
    assert_eq!(t.point(0, cx).2, 10.);
    // 150 of 300 pixels are half of the range, a factor of 10.
    let shift = Modifiers::shift();
    let at = t.test.drag(id, &[(5., -75.), (0., -75.)], shift, cx);
    t.test.release(at, cx);
    let (x, y, z) = t.point(0, cx);
    assert!((z - 100.).abs() < 1e-6, "{z}");
    assert_eq!((x, y), (70., 0.));
    t.test.press("pagedown", cx);
    let after_key = t.point(0, cx).2;
    assert!(after_key < 95.);
    wheel(-1., cx);
    assert!(t.point(0, cx).2 < after_key);
    wheel(1., cx);
    assert!((t.point(0, cx).2 - after_key).abs() < 1e-6);
}

// ---- keys

struct KeysTest {
    test: Test,
    keys: Entity<KeysState>,
    events: Rc<RefCell<Vec<KeysEvent>>>,
    dropped: Rc<RefCell<Vec<(String, String)>>>,
}

#[derive(Clone)]
struct Thing(&'static str);

impl KeysTest {
    /// Three rows of four keys, "0" to "11"; "5" cannot be used, "0" can be dragged, nothing
    /// can be dropped on "2".
    fn open(selection: Selection, cx: &mut TestAppContext) -> Self {
        cx.update(ogm_ui::init);
        let keys = (0..12u8)
            .map(|n| LayoutKey::new(n.to_string(), f32::from(n % 4), f32::from(n / 4), 1., 1.));
        let layout = DeviceLayout {
            id: "pad".into(),
            width: 4.,
            height: 3.,
            keys: keys.collect(),
        };
        let keys = cx.new(|cx| KeysState::new(layout, selection, cx));
        keys.update(cx, |keys, cx| keys.set_inert(["5".to_owned()], cx));
        let events: Rc<RefCell<Vec<_>>> = Rc::default();
        let dropped: Rc<RefCell<Vec<_>>> = Rc::default();
        let sink = events.clone();
        cx.update(|cx| {
            let sent = cx.subscribe(&keys, move |_, e: &KeysEvent, _| {
                sink.borrow_mut().push(e.clone());
            });
            sent.detach();
        });
        let (shown, sink) = (keys.clone(), dropped.clone());
        let test = Test::open(cx, move |_| {
            let sink = sink.clone();
            Keys::new(&shown, "Pad")
                .face(|key, _| match key.id.as_str() {
                    "0" => KeyFace::new().title("Play / pause"),
                    _ => KeyFace::new(),
                })
                .on_drag(|key, _| (key.id == "0").then(|| (Thing("play"), "Play".into())))
                .on_drop::<Thing>(
                    |key, _, _| key != "2",
                    move |key, thing, _, _| {
                        sink.borrow_mut().push((key.to_owned(), thing.0.to_owned()));
                    },
                )
                .into_any_element()
        });
        Self {
            test,
            keys,
            events,
            dropped,
        }
    }

    fn click(&self, key: &str, modifiers: Modifiers, cx: &mut TestAppContext) {
        let id = SharedString::from(format!("key-{key}"));
        self.test
            .with(cx, |w, cx| w.click_with_modifiers(id, modifiers, cx));
    }

    fn selected(&self, cx: &TestAppContext) -> String {
        self.keys.read_with(cx, |keys, _| keys.selected().join(" "))
    }

    fn pressed(&self) -> Vec<String> {
        let events = self.events.borrow();
        let pressed = events.iter().filter_map(|e| match e {
            KeysEvent::Press(key) => Some(key.clone()),
            KeysEvent::Select => None,
        });
        pressed.collect()
    }
}

#[gpui_kit::test]
fn one_key_is_selected_and_pressed(cx: &mut TestAppContext) {
    let t = KeysTest::open(Selection::One, cx);
    let label = |key: &'static str, cx: &mut TestAppContext| {
        let found = t
            .test
            .with(cx, |w, _| w.find(key).label().map(str::to_owned));
        found.unwrap()
    };
    assert_eq!(label("key-0", cx), "0: Play / pause");
    assert_eq!(label("key-1", cx), "1");
    t.click("1", Modifiers::none(), cx);
    t.click("6", Modifiers::shift(), cx);
    assert_eq!(t.selected(cx), "6");
    t.click("5", Modifiers::none(), cx);
    assert_eq!(t.selected(cx), "6");
    // Going there does not press.
    t.test.press("left up", cx);
    assert_eq!(t.selected(cx), "6");
    t.test.press("enter", cx);
    assert_eq!(t.selected(cx), "0");
    assert_eq!(t.pressed(), ["1", "6", "0"]);
    t.test.press("escape", cx);
    assert_eq!(t.selected(cx), "");
}

#[gpui_kit::test]
fn many_keys_are_selected(cx: &mut TestAppContext) {
    let t = KeysTest::open(Selection::Many, cx);
    let ctrl = cx.update(|cx| Modifiers::secondary_key(cx));
    t.click("1", Modifiers::none(), cx);
    t.click("8", ctrl, cx);
    assert_eq!(t.selected(cx), "1 8");
    t.click("8", ctrl, cx);
    assert_eq!(t.selected(cx), "1");
    // The block between them, without the key that cannot be used; the first stays first.
    t.click("6", Modifiers::none(), cx);
    t.click("0", Modifiers::shift(), cx);
    assert_eq!(t.selected(cx), "6 0 1 2 4");
    t.test.press("escape", cx);
    assert_eq!(t.selected(cx), "");
    t.test.press("end shift-down", cx);
    assert_eq!(t.selected(cx), "3 7");
    t.test.press("home space", cx);
    assert_eq!(t.selected(cx), "3 7 4");
    let all = if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    };
    t.test.press(all, cx);
    assert_eq!(t.selected(cx).split(' ').count(), 11);
}

#[gpui_kit::test]
fn keys_give_and_take_what_is_dragged(cx: &mut TestAppContext) {
    let t = KeysTest::open(Selection::One, cx);
    let drag = |to: &'static str, cx: &mut TestAppContext| {
        t.test.with(cx, |w, cx| w.drag_to("key-0", to, cx));
    };
    drag("key-7", cx);
    let took = |key: &str| (key.to_owned(), "play".to_owned());
    assert_eq!(*t.dropped.borrow(), [took("7")]);
    // One that does not take it, and one that has nothing to give.
    drag("key-2", cx);
    t.test.with(cx, |w, cx| w.drag_to("key-1", "key-3", cx));
    assert_eq!(*t.dropped.borrow(), [took("7")]);
    // A drag is not a press.
    assert!(t.pressed().is_empty());
}

// ---- meter

#[gpui_kit::test]
fn a_meter_falls_by_itself_and_rests(cx: &mut TestAppContext) {
    cx.update(ogm_ui::init);
    let meter = cx.new(|cx| Meter::new(&["L", "R"], cx));
    let shown = meter.clone();
    let drawn = Rc::new(RefCell::new(0));
    let count = drawn.clone();
    let test = Test::open(cx, move |_| {
        *count.borrow_mut() += 1;
        let meter = shown.clone();
        div().h(px(100.)).child(meter).into_any_element()
    });
    let bars = |cx: &TestAppContext| meter.read_with(cx, |m, _| m.bars().collect::<Vec<_>>());
    // Runs the timers and draws, as a window does.
    let pass = |ms: u64, cx: &mut TestAppContext| {
        for _ in 0..ms / 10 {
            cx.executor().advance_clock(Duration::from_millis(10));
            cx.run_until_parked();
        }
    };
    meter.update(cx, |m, cx| m.set(&[1., 0.1], cx));
    cx.run_until_parked();
    test.with(cx, |_, _| ());
    assert_eq!(bars(cx)[0], (1., 1.));
    // One level is missing: silent.
    meter.update(cx, |m, cx| m.set(&[], cx));
    pass(750, cx);
    let (height, peak) = bars(cx)[0];
    // 40 of 60 dB in a second.
    assert!((height - 0.5).abs() < 0.03, "{height}");
    assert_eq!(peak, 1.);
    pass(3000, cx);
    assert_eq!(bars(cx), [(0., 0.); 2]);
    let before = *drawn.borrow();
    pass(1000, cx);
    assert_eq!(*drawn.borrow(), before, "draws at rest");
}
