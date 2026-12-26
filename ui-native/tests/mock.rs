// SPDX-License-Identifier: MIT
//! The mock answers as the daemon does, through the typed client: also a test that every
//! method of the client sends and reads what `ogm_protocol` says.

use std::rc::Rc;

use futures::executor::block_on;
use futures::{FutureExt as _, StreamExt as _};
use gpui_kit::AssetSource as _;
use ogm_plugin_api::{DeviceId, Event, Management, Values};
use ogm_protocol::actions::AutolinkRequest;
use ogm_protocol::rpc::RpcError;
use ogm_ui::assets::{Assets, named_icon};
use ogm_ui::backend::mock::MockBackend;
use ogm_ui::backend::{Client, Update, errors_by_path};
use serde_json::{Value, json};

const DUMMY: &str = "dummy:virtual:DUMMY0000";
const GPU: &str = "nvidia:nvidia-geforce-rtx-3080-ti:GPU-DEMO";
const DECK: &str = "streamdeck:plus-xl:DEMO";

fn id(id: &str) -> DeviceId {
    DeviceId::from_raw(id)
}

fn demo() -> (Rc<MockBackend>, Client) {
    let mock = Rc::new(MockBackend::demo());
    (mock.clone(), Client::new(mock))
}

/// The events sent since the last call.
fn events(updates: &mut futures::channel::mpsc::UnboundedReceiver<Update>) -> Vec<Event> {
    let mut events = Vec::new();
    while let Some(Some(update)) = updates.next().now_or_never() {
        if let Update::Event(event) = update {
            events.push(event);
        }
    }
    events
}

#[test]
fn every_page_has_content() {
    let (_, client) = demo();
    assert!(
        block_on(client.status())
            .unwrap()
            .version
            .ends_with("-mock")
    );
    let plugins = block_on(client.plugins()).unwrap();
    assert!(plugins.iter().any(|p| p.manifest.id == "mixer"));
    let devices = block_on(client.devices()).unwrap();
    assert_eq!(block_on(client.rescan()).unwrap(), devices);
    assert_eq!(devices.len(), 8);
    for d in &devices {
        let device = d.info.id.clone();
        if d.management != Management::Managed {
            let e = block_on(client.describe(device)).unwrap_err();
            assert_eq!(e.code, RpcError::NOT_MANAGED);
            continue;
        }
        let descriptor = block_on(client.describe(device.clone())).unwrap();
        assert_eq!(descriptor.check(), [], "{device}");
        let values = block_on(client.get(device.clone())).unwrap();
        assert_eq!(descriptor.validate_values(&values), Ok(()), "{device}");
        // The readings move, and stay in their ranges.
        for _ in 0..50 {
            let state = block_on(client.state(device.clone())).unwrap();
            assert_eq!(descriptor.validate_state(&state), Ok(()), "{device}");
        }
    }
    assert!(block_on(client.reload_config()).unwrap().is_empty());
    assert_eq!(block_on(client.actions_types()).unwrap().len(), 2);
    assert!(!block_on(client.actions_get()).unwrap().links.is_empty());
}

#[test]
fn the_fixture_uses_known_icons() {
    fn visit(value: &Value) {
        match value {
            Value::Object(map) => {
                if let Some(Value::String(name)) = map.get("icon")
                    && !name.starts_with("data:")
                {
                    let icon = named_icon(name).unwrap_or_else(|| panic!("{name}"));
                    assert!(Assets.load(&icon.path()).unwrap().is_some(), "{name}");
                }
                map.values().for_each(visit);
            }
            Value::Array(list) => list.iter().for_each(visit),
            _ => {}
        }
    }
    visit(&serde_json::from_str(include_str!("../src/backend/mock/fixture.json")).unwrap());
}

#[test]
fn settings_are_checked_and_announced() {
    let (_, client) = demo();
    let mut updates = client.updates();
    let set = |device: &str, path: &str, value: Value| {
        block_on(client.set(id(device), Values::from([(path.into(), value)])))
    };
    let report = set(DUMMY, "pointer.dpi", json!(1600)).unwrap();
    assert_eq!(report.applied, ["pointer.dpi"]);
    let some = client.get_paths(id(DUMMY), vec!["pointer.dpi".into()]);
    assert_eq!(block_on(some).unwrap()["pointer.dpi"], 1600);
    assert!(matches!(
        &events(&mut updates)[..],
        [Event::SettingsChanged {
            by_device: false,
            ..
        }]
    ));

    let e = set(DUMMY, "pointer.dpi", json!("fast")).unwrap_err();
    assert_eq!(e.code, RpcError::VALIDATION);
    assert!(errors_by_path(&e).contains_key("pointer.dpi"), "{e:?}");
    assert!(set(DUMMY, "no.such", json!(1)).is_err());
    assert!(events(&mut updates).is_empty());
}

#[test]
fn tuning_is_on_probation() {
    let (_, client) = demo();
    let all = block_on(client.get(id(GPU))).unwrap();
    let descriptor = block_on(client.describe(id(GPU))).unwrap();
    // Any tuning setting, with a value that is not the one it has.
    let (path, value) = (all.keys().filter(|k| k.starts_with("tuning.")))
        .find_map(|k| {
            let other = descriptor.setting(k)?.field.default.clone()?;
            let candidates = [other, json!(1), json!(10), json!(true), json!(false)];
            let fits = |v: &Value| *v != all[k] && descriptor.validate_value(k, v).is_ok();
            Some((k.clone(), candidates.into_iter().find(fits)?))
        })
        .expect("a tuning setting");
    let values = Values::from([(path.clone(), value)]);
    let report = block_on(client.set(id(GPU), values)).unwrap();
    let confirm = report.confirm.expect("asks to keep it");
    let revert = client.action(id(GPU), &confirm.revert_action, Value::Null);
    block_on(revert).unwrap();
    assert_eq!(block_on(client.get(id(GPU))).unwrap()[&path], all[&path]);
}

#[test]
fn device_actions_answer() {
    let (_, client) = demo();
    let mut updates = client.updates();
    let act = |action, args| block_on(client.action(id(DUMMY), action, args));
    assert_eq!(act("echo", json!({"a": 1})), Ok(json!({"a": 1})));
    assert_eq!(
        act("nope", Value::Null).unwrap_err().code,
        RpcError::UNKNOWN_ACTION
    );
    act("sim.press", json!({"control": "k1"})).unwrap();
    act("sim.turn", json!({"control": "d1", "steps": -3})).unwrap();
    let payloads = events(&mut updates).into_iter().map(|e| match e {
        Event::Input { payload, .. } => payload,
        other => panic!("{other:?}"),
    });
    let payloads: Vec<_> = payloads.collect();
    assert_eq!(payloads.len(), 3);
    assert_eq!(payloads[2]["gesture"], "dial:left");
    assert_eq!(payloads[2]["count"], 3);
}

#[test]
fn actions_are_edited() {
    let (mock, client) = demo();
    let mut updates = client.updates();
    let deck = block_on(client.describe(id(DECK))).unwrap();
    let key = deck
        .controls
        .iter()
        .find(|c| c.screen_caps().is_some())
        .unwrap();
    let proposal = block_on(client.actions_autolink(AutolinkRequest {
        action: "actions/media".into(),
        device: id(DECK),
        control: key.id.clone(),
        instance: None,
        slot: None,
        page: None,
    }))
    .unwrap();
    assert!(proposal.new);
    let mut document = block_on(client.actions_get()).unwrap();
    let before = document.clone();
    document.links.retain(|l| !proposal.displaced.contains(l));
    document.links.extend(proposal.links);
    document.instances.push(proposal.instance);
    block_on(client.actions_set(document.clone())).unwrap();
    assert_eq!(block_on(client.actions_get()).unwrap(), document);
    assert_eq!(events(&mut updates), [Event::ActionsChanged]);

    // An id twice.
    document.instances.push(before.instances[0].clone());
    let e = block_on(client.actions_set(document)).unwrap_err();
    assert!(!errors_by_path(&e).is_empty(), "{e:?}");
    mock.change_actions(|d| *d = before);

    let pages = block_on(client.actions_get()).unwrap().pages[&id(DECK)].clone();
    assert!(pages.pages.len() > 1);
    let shown = || {
        let document = block_on(client.actions_get()).unwrap();
        document.current_page(&id(DECK)).unwrap().to_owned()
    };
    for (page, expected) in [
        ("1", 0),
        ("next", 1),
        ("previous", 0),
        ("previous", pages.pages.len() - 1),
    ] {
        block_on(client.actions_page(id(DECK), page)).unwrap();
        assert_eq!(shown(), pages.pages[expected], "{page}");
    }
    assert!(block_on(client.actions_page(id(DECK), "99")).is_err());
}

#[test]
fn a_plugin_without_a_settings_page_says_so() {
    let (_, client) = demo();
    let page = block_on(client.component("example/page", json!({}))).unwrap();
    assert!(page.message.is_some());
    assert!(block_on(client.component("example/other", json!({}))).is_err());
    assert!(block_on(client.component("nonsense", Value::Null)).is_err());
}

#[test]
fn an_unprivileged_browser_is_refused() {
    let mut mock = MockBackend::demo();
    mock.read_only = true;
    let client = Client::new(Rc::new(mock));
    let code = |e: RpcError| e.code;
    let manage = client.set_management(id(DUMMY), Management::Paused);
    assert_eq!(
        block_on(manage).map_err(code),
        Err(RpcError::PERMISSION_DENIED)
    );
    let mixer = block_on(client.mixer().status()).map_err(code);
    assert_eq!(mixer, Err(RpcError::PERMISSION_DENIED));
    assert!(block_on(client.actions_get()).is_ok());
}
