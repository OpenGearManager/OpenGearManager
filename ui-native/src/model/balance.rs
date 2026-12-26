// SPDX-License-Identifier: MIT
//! For the mixer's settings: the two sides of the ChatMix dial (docs/MIXER.md of ogm-plugin-mixer §7.3) and the
//! screen the mixer shows itself on (§10).

use ogm_mixer_model::model::{Balance, Document};
use ogm_plugin_api::DeviceDescriptor;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Game,
    Chat,
}

pub fn side_of(d: &Document, channel: &str) -> Option<Side> {
    let has = |list: &[String]| list.iter().any(|id| id == channel);
    if has(&d.balance.game) {
        Some(Side::Game)
    } else {
        has(&d.balance.chat).then_some(Side::Chat)
    }
}

/// Puts a channel on one side, or on none. It is never on both.
pub fn set_side(d: &mut Document, channel: &str, side: Option<Side>) {
    let balance = &mut d.balance;
    for (own, list) in [
        (Side::Game, &mut balance.game),
        (Side::Chat, &mut balance.chat),
    ] {
        list.retain(|id| id != channel);
        if side == Some(own) {
            list.push(channel.to_owned());
        }
    }
}

/// A device with a ChatMix dial, as far as its description says.
pub fn has_dial(d: &DeviceDescriptor) -> bool {
    let has = |key: &str| d.state.iter().any(|f| f.key == key);
    has("chatmix_game") && has("chatmix_chat")
}

/// Where the dial stands: 0 (only game) to 1 (only chat), 0.5 in the middle.
pub fn dial_position(b: Balance) -> f64 {
    let side = |n: u8| f64::from(n.min(100));
    0.5 + (side(b.chat) - side(b.game)) / 200.0
}

/// A device the mixer can show itself on; the same test as in the plugin (`src/screen.rs`).
pub fn has_mixer_screen(d: &DeviceDescriptor) -> bool {
    let fits = d
        .controls
        .iter()
        .any(|c| (c.screen_caps()).is_some_and(|s| !s.color && (s.width, s.height) == (128, 64)));
    fits && d.action("control.show").is_some()
}

#[cfg(test)]
mod tests {
    use ogm_plugin_api::schema::{Control, Field, Kind, ScreenCaps};

    use super::*;
    use crate::backend::mock::mixer::{MockMixer, STATION, station};

    fn doc() -> Document {
        MockMixer::running().document().clone()
    }

    #[test]
    fn a_channel_is_on_one_side_at_most() {
        let mut d = doc();
        let sides = ["game", "chat", "mic"].map(|id| side_of(&d, id));
        assert_eq!(sides, [Some(Side::Game), Some(Side::Chat), None]);
        set_side(&mut d, "media", Some(Side::Chat));
        assert_eq!(d.balance.game, ["game"]);
        assert_eq!(d.balance.chat, ["chat", "media"]);
        assert_eq!(d.validate(), Ok(()));
        set_side(&mut d, "media", Some(Side::Chat));
        set_side(&mut d, "game", None);
        assert!(d.balance.enabled && d.balance.game.is_empty());
        assert_eq!(d.balance.chat, ["chat", "media"]);
    }

    #[test]
    fn a_dial_is_told_by_its_two_values() {
        let device = |keys: &[&str]| DeviceDescriptor {
            state: (keys.iter())
                .map(|key| Field::new(*key, *key, Kind::Bool))
                .collect(),
            ..DeviceDescriptor::default()
        };
        assert!(has_dial(&device(&[
            "battery",
            "chatmix_game",
            "chatmix_chat"
        ])));
        assert!(!has_dial(&device(&["chatmix_game"])));
        assert!(!has_dial(&device(&[])));
    }

    #[test]
    fn the_position_of_the_dial() {
        let at = |game, chat| dial_position(Balance { game, chat });
        assert_eq!([at(100, 100), at(100, 0)], [0.5, 0.0]);
        assert!((at(40, 100) - 0.8).abs() < 1e-9);
        assert_eq!(at(0, 255), 1.0);
    }

    #[test]
    fn only_a_small_mono_screen_that_can_be_shown_on_for_a_while() {
        let station = station().descriptor;
        assert!(has_mixer_screen(&station));
        assert!(!has_mixer_screen(&DeviceDescriptor::default()));
        // The driver cannot take the picture off again.
        let mut endless = station.clone();
        endless.actions.retain(|a| a.key != "control.show");
        assert!(!has_mixer_screen(&endless));
        let screen = |caps| DeviceDescriptor {
            controls: vec![Control::new("k", "K").press().screen(caps)],
            ..station.clone()
        };
        assert!(has_mixer_screen(&screen(ScreenCaps::new(128, 64).mono())));
        assert!(!has_mixer_screen(&screen(ScreenCaps::new(128, 64))));
        assert!(!has_mixer_screen(&screen(ScreenCaps::new(64, 64).mono())));
    }

    /// The old `setScreen` is a plain field here; what counts is how it is written.
    #[test]
    fn screen_settings_are_written_as_the_mixer_does() {
        let mut d = doc();
        let mut set = |device: &str, always| {
            d.screen.device = device.into();
            d.screen.always = always;
            serde_json::to_string(&d.screen).unwrap()
        };
        assert_eq!(set("a:b:0", false), r#"{"device":"a:b:0"}"#);
        assert_eq!(set("a:b:0", true), r#"{"device":"a:b:0","always":true}"#);
        assert_eq!(set("", true), r#"{"device":"","always":true}"#);
        assert_eq!(set("a:b:0", false), r#"{"device":"a:b:0"}"#);
    }

    #[test]
    fn the_mock_tells_whether_the_screen_is_there() {
        let mut mixer = MockMixer::running();
        let mut screen = |device: &str| {
            mixer.change(|d| d.screen.device = device.into());
            let status = mixer.call("status", serde_json::Value::Null).unwrap();
            status.get("screen").map(|s| s["ready"].clone())
        };
        assert_eq!(screen(""), None);
        assert_eq!(screen(STATION), Some(true.into()));
        assert_eq!(screen("a:b:0"), Some(false.into()));
    }
}
