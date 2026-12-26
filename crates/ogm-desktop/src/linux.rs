// SPDX-License-Identifier: MIT
//! Virtual keyboard through `/dev/uinput`.

use std::thread::sleep;
use std::time::Duration;

use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, EventType, InputEvent, KeyCode};

use crate::keys::{KEYS, Key, parse_combo, us_char};
use crate::{DesktopAction, media_key_name};

pub struct Keyboard {
    dev: VirtualDevice,
}

impl Keyboard {
    pub fn new() -> Result<Self, String> {
        let mut keys = AttributeSet::<KeyCode>::new();
        for k in KEYS {
            keys.insert(KeyCode::new(k.evdev));
        }
        let dev = VirtualDevice::builder()
            .and_then(|b| b.name("OpenGearManager virtual keyboard").with_keys(&keys))
            .and_then(|b| b.build())
            .map_err(|e| {
                format!(
                    "cannot create a virtual keyboard ({e}); install the udev rules \
                     (`ogm udev-rules`) and make sure the uinput module is loaded"
                )
            })?;
        // Give the compositor a moment to pick up the new device.
        sleep(Duration::from_millis(150));
        Ok(Self { dev })
    }

    fn emit(&mut self, key: Key, down: bool) -> Result<(), String> {
        let ev = InputEvent::new(EventType::KEY.0, key.evdev, i32::from(down));
        self.dev.emit(&[ev]).map_err(|e| e.to_string())
    }

    fn combo(&mut self, keys: &[Key]) -> Result<(), String> {
        for k in keys {
            self.emit(*k, true)?;
        }
        sleep(Duration::from_millis(8));
        for k in keys.iter().rev() {
            self.emit(*k, false)?;
        }
        sleep(Duration::from_millis(8));
        Ok(())
    }
}

pub fn perform(kb: &mut Keyboard, action: &DesktopAction) -> Result<(), String> {
    match action {
        DesktopAction::Keys(s) => {
            for combo in s.split_whitespace() {
                kb.combo(&parse_combo(combo)?)?;
            }
            Ok(())
        }
        DesktopAction::Media(m) => kb.combo(&parse_combo(&media_key_name(m)?)?),
        DesktopAction::Text(t) => {
            let shift = crate::key("shift")?;
            for c in t.chars() {
                let (k, shifted) = us_char(c)
                    .ok_or_else(|| format!("cannot type `{c}` (US layout, ASCII only)"))?;
                if shifted {
                    kb.combo(&[shift, k])?;
                } else {
                    kb.combo(&[k])?;
                }
            }
            Ok(())
        }
        DesktopAction::Command(_)
        | DesktopAction::Url(_)
        | DesktopAction::Spawn(_)
        | DesktopAction::Kill(_)
        | DesktopAction::OpenApp(_)
        | DesktopAction::CloseApp(_)
        | DesktopAction::Player(_)
        | DesktopAction::Session(_) => unreachable!("handled by caller"),
    }
}
