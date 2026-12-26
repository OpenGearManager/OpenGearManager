// SPDX-License-Identifier: MIT
//! What a screen attachment shows, and drawing it at the attachment's size.

use std::hash::{DefaultHasher, Hash, Hasher};

use ogm_plugin_api::Value;
use ogm_plugin_sdk::actions::{ImageFormat, ScreenCaps};
use ogm_plugin_sdk::schema::Rgba;
use ogm_render as render;

use crate::str_of;

/// What a program (or media player) does, shown at the bottom of its face.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Mark {
    Running,
    Focused,
}

/// Label, background and picture (a `data:` URI).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub(crate) struct Face {
    pub label: String,
    pub color: String,
    pub image: String,
    /// An animated picture is sent as it is to screens that play it (without the label).
    pub animate: bool,
    /// A large line instead of the picture; the label's lines go under it.
    pub headline: String,
    pub mark: Option<Mark>,
    /// Behind the headline: percentages from left to right.
    pub graph: Vec<u8>,
    /// A bar at the bottom, in percent.
    pub bar: Option<u8>,
}

impl Face {
    pub fn from_settings(s: &Value) -> Face {
        let color = match str_of(s, "color") {
            "" => "#000000",
            c => c,
        };
        Face {
            label: str_of(s, "label").to_owned(),
            color: color.to_owned(),
            image: str_of(s, "image").to_owned(),
            ..Face::default()
        }
    }

    /// Identifies what is drawn on a screen with `caps`.
    pub fn hash(&self, caps: &ScreenCaps) -> u64 {
        let mut h = DefaultHasher::new();
        self.hash_into(&mut h);
        (caps.width, caps.height, caps.color, caps.animated).hash(&mut h);
        format!("{:?}", caps.formats).hash(&mut h);
        h.finish()
    }

    fn hash_into(&self, h: &mut DefaultHasher) {
        Hash::hash(self, h);
    }

    /// The image to draw (blocking: decodes and encodes). An animated picture the screen
    /// plays is passed through untouched; everything else is drawn still at exactly the
    /// screen's size.
    pub fn render(&self, caps: &ScreenCaps) -> String {
        if self.animate && caps.animated && passes_through(&self.image, &caps.formats) {
            return self.image.clone();
        }
        // A mark gets a strip of its own, so it never covers the label.
        let strip = self.mark.map_or(0, |_| render::mark_height(caps.height));
        let (w, h) = (caps.width, caps.height - strip);
        let mut img = if self.headline.is_empty() {
            render::key(w, h, &self.color, &self.image, &self.label)
        } else {
            let small: Vec<String> = self.label.lines().map(str::to_owned).collect();
            render::headline_graph(w, h, &self.color, &self.headline, &small, &self.graph)
        };
        if let Some(percent) = self.bar {
            render::progress_bar(&mut img, percent);
        }
        if let Some(mark) = self.mark {
            img = render::with_mark(&img, strip, mark == Mark::Focused);
        }
        render::to_data_uri(&img, encoding(caps))
    }
}

/// Whether `image` is an animation in one of `formats`.
fn passes_through(image: &str, formats: &[ImageFormat]) -> bool {
    let Some((_, bytes)) = render::data_uri_bytes(image) else {
        return false;
    };
    let format = match render::sniff(&bytes) {
        Some("gif") => ImageFormat::Gif,
        Some("apng") => ImageFormat::Apng,
        Some("webp") => ImageFormat::Webp,
        _ => return false,
    };
    formats.contains(&format) && render::is_animated(&bytes)
}

/// PNG unless the screen takes only JPEG; grey on monochrome screens.
pub(crate) fn encoding(caps: &ScreenCaps) -> render::Encoding {
    render::Encoding {
        jpeg: !caps.formats.contains(&ImageFormat::Png)
            && caps.formats.contains(&ImageFormat::Jpeg),
        grey: !caps.color,
    }
}

/// `#rrggbb`.
pub(crate) fn parse_rgb(s: &str) -> Option<Rgba> {
    s.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marked_faces_keep_the_screens_size() {
        for (w, h) in [(112, 112), (200, 100), (1, 1), (8, 4)] {
            let mut faces = Vec::new();
            for mark in [None, Some(Mark::Running), Some(Mark::Focused)] {
                let face = Face {
                    color: "#000000".into(),
                    mark,
                    ..Face::default()
                };
                let uri = face.render(&ScreenCaps::new(w, h));
                let img = render::decode(&uri, 500).expect("an image");
                assert_eq!((img.width(), img.height()), (w, h), "{mark:?}");
                faces.push(uri);
            }
            if w > 1 {
                assert!(faces[0] != faces[1] && faces[1] != faces[2]);
            }
        }
    }
}
