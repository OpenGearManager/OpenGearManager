// SPDX-License-Identifier: MIT
//! Which page is shown. In the browser a route is the address after `#`, in the form the
//! Tauri app used, so that links and bookmarks work: `#device=<id>&tab=<tab>`,
//! `#page=actions&target=<device>`, `#page=mixer&tab=<view>&target=<channel>`,
//! `#page=plugins`.
//!
//! Pages go somewhere else with [`Store::navigate`](crate::store::Store::navigate).

use std::fmt;

use ogm_plugin_api::DeviceId;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Route {
    /// The list of all devices.
    #[default]
    Devices,
    Device {
        id: DeviceId,
        /// A settings group, or [`Route::STATUS_TAB`]; `None`: the first.
        tab: Option<String>,
    },
    Actions {
        /// The device on the board; `None`: the first with controls.
        device: Option<DeviceId>,
    },
    Mixer {
        view: MixerView,
        /// The channel whose panel is open.
        channel: Option<String>,
    },
    Plugins,
    Status,
    /// The widgets with made-up values; nothing links to it (`pages/gallery.rs`).
    Gallery {
        section: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MixerView {
    #[default]
    Strips,
    Programs,
    Settings,
}

impl MixerView {
    pub const ALL: [Self; 3] = [Self::Strips, Self::Programs, Self::Settings];

    pub fn label(self) -> &'static str {
        match self {
            Self::Strips => "Mixer",
            Self::Programs => "Programs",
            Self::Settings => "Settings",
        }
    }

    fn key(self) -> Option<&'static str> {
        match self {
            Self::Strips => None,
            Self::Programs => Some("programs"),
            Self::Settings => Some("settings"),
        }
    }
}

impl Route {
    /// The tab of a device page with its state and actions instead of settings.
    pub const STATUS_TAB: &str = "__info";

    pub fn device(id: DeviceId) -> Self {
        Self::Device { id, tab: None }
    }

    pub fn actions() -> Self {
        Self::Actions { device: None }
    }

    pub fn mixer() -> Self {
        Self::Mixer {
            view: MixerView::Strips,
            channel: None,
        }
    }

    /// Both show the same page, maybe with another tab or selection.
    pub fn same_page(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Device { id: a, .. }, Self::Device { id: b, .. }) => a == b,
            _ => std::mem::discriminant(self) == std::mem::discriminant(other),
        }
    }

    /// Reads the part of an address after `#` (with or without it). `None`: names no page.
    pub fn parse(hash: &str) -> Option<Self> {
        let hash = hash.strip_prefix('#').unwrap_or(hash);
        let get = |key: &str| {
            hash.split('&')
                .filter_map(|pair| pair.split_once('='))
                .find(|(k, v)| *k == key && !v.is_empty())
                .map(|(_, v)| decode(v))
        };
        if let Some(id) = get("device") {
            return Some(Self::Device {
                id: DeviceId::from_raw(id),
                tab: get("tab"),
            });
        }
        Some(match get("page")?.as_str() {
            "devices" => Self::Devices,
            "actions" => Self::Actions {
                device: get("target").map(DeviceId::from_raw),
            },
            "mixer" => {
                let tab = get("tab");
                let mut views = MixerView::ALL.into_iter();
                Self::Mixer {
                    view: views
                        .find(|v| v.key() == tab.as_deref())
                        .unwrap_or_default(),
                    channel: get("target"),
                }
            }
            "plugins" => Self::Plugins,
            "status" => Self::Status,
            "gallery" => Self::Gallery {
                section: get("tab"),
            },
            _ => return None,
        })
    }
}

/// The address, with `#`.
impl fmt::Display for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (page, extra) = match self {
            Self::Devices => ("page=devices", [None, None]),
            Self::Device { id, tab } => {
                write!(f, "#device={}", Encoded(id.as_str()))?;
                return match tab {
                    Some(tab) => write!(f, "&tab={}", Encoded(tab)),
                    None => Ok(()),
                };
            }
            Self::Actions { device } => (
                "page=actions",
                [None, device.as_ref().map(DeviceId::as_str)],
            ),
            Self::Mixer { view, channel } => ("page=mixer", [view.key(), channel.as_deref()]),
            Self::Plugins => ("page=plugins", [None, None]),
            Self::Status => ("page=status", [None, None]),
            Self::Gallery { section } => ("page=gallery", [section.as_deref(), None]),
        };
        write!(f, "#{page}")?;
        for (key, value) in ["tab", "target"].into_iter().zip(extra) {
            if let Some(value) = value {
                write!(f, "&{key}={}", Encoded(value))?;
            }
        }
        Ok(())
    }
}

/// Escapes what has a meaning in an address, and everything not ASCII.
struct Encoded<'a>(&'a str);

impl fmt::Display for Encoded<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for b in self.0.bytes() {
            match b {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b':' => {
                    write!(f, "{}", b as char)?;
                }
                _ => write!(f, "%{b:02X}")?,
            }
        }
        Ok(())
    }
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: Option<&u8>| b.and_then(|b| (*b as char).to_digit(16));
        match (bytes[i], hex(bytes.get(i + 1)), hex(bytes.get(i + 2))) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                i += 3;
                continue;
            }
            (b'+', ..) => out.push(b' '),
            (b, ..) => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_come_back() {
        let id = |id: &str| DeviceId::from_raw(id);
        for (route, address) in [
            (Route::Devices, "#page=devices"),
            (
                Route::device(id("dummy:virtual:0")),
                "#device=dummy:virtual:0",
            ),
            (
                Route::Device {
                    id: id("a:b:c&d=é %"),
                    tab: Some(Route::STATUS_TAB.into()),
                },
                "#device=a:b:c%26d%3D%C3%A9%20%25&tab=__info",
            ),
            (Route::actions(), "#page=actions"),
            (
                Route::Actions {
                    device: Some(id("streamdeck:plus-xl:DEMO")),
                },
                "#page=actions&target=streamdeck:plus-xl:DEMO",
            ),
            (Route::mixer(), "#page=mixer"),
            (
                Route::Mixer {
                    view: MixerView::Programs,
                    channel: Some("game".into()),
                },
                "#page=mixer&tab=programs&target=game",
            ),
            (Route::Plugins, "#page=plugins"),
            (Route::Status, "#page=status"),
        ] {
            assert_eq!(route.to_string(), address);
            assert_eq!(Route::parse(address), Some(route));
        }
    }

    #[test]
    fn reads_what_the_tauri_app_wrote() {
        // `URLSearchParams` escapes the colon and writes a space as `+`.
        let route = Route::parse("#device=dummy%3Avirtual%3A0&tab=my+tab");
        let id = DeviceId::from_raw("dummy:virtual:0");
        let tab = Some("my tab".into());
        assert_eq!(route, Some(Route::Device { id, tab }));
    }

    #[test]
    fn other_addresses_name_no_page() {
        for bad in ["", "#", "#page=nope", "#device=", "#x", "#%zz"] {
            assert_eq!(Route::parse(bad), None, "{bad}");
        }
    }
}
