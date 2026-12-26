// SPDX-License-Identifier: MIT
//! Pictures: chosen from a file and kept in the value as a `data:` URL.

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Image, ImageFormat, ObjectFit, SharedString, Task, TestSupportExt as _,
    div, img, px,
};
use ogm_plugin_api::schema::Kind;
use serde_json::{Value, json};

use super::{Body, ValueEditor};
use crate::platform::{self, FileFilter, PickedFile};
use crate::ui::muted;

/// The daemon drops pictures over 12 MB as text, which is a third longer than the file.
const MAX_PICTURE: usize = 8 << 20;

pub(super) struct Picture {
    shown: Option<Arc<Image>>,
    /// Why the last file was not taken.
    failed: Option<SharedString>,
    picking: Option<Task<()>>,
}

impl Picture {
    pub fn new(value: &Value) -> Self {
        Self {
            shown: value.as_str().and_then(image_of_data_url),
            failed: None,
            picking: None,
        }
    }

    pub fn show(&mut self, value: &Value) {
        self.shown = value.as_str().and_then(image_of_data_url);
        self.failed = None;
    }

    pub fn render(&self, editor: &ValueEditor, cx: &mut Context<ValueEditor>) -> AnyElement {
        let Kind::Image { width, height } = editor.field.kind else {
            unreachable!("made for pictures");
        };
        let source = editor.value.as_str().unwrap_or_default();
        let missing = |cx: &Context<ValueEditor>| {
            let icon = Icon::new(IconName::Image).small();
            icon.text_color(cx.theme().muted_foreground)
        };
        // As the device shows it: its shape, at most 72 px.
        let scale = 72. / width.max(height).max(1) as f32;
        let side = |n: u32| px((n as f32 * scale).max(24.));
        let frame = h_flex()
            .w(side(width))
            .h(side(height))
            .flex_shrink_0()
            .justify_center()
            .overflow_hidden()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().muted);
        let broken = cx.theme().danger;
        let frame = match &self.shown {
            Some(image) => frame.child(
                img(image.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain)
                    .with_fallback(move || {
                        let icon = Icon::new(IconName::TriangleAlert).small();
                        icon.text_color(broken).into_any_element()
                    }),
            ),
            None => frame.child(missing(cx)),
        };

        let label = editor.label();
        let verb = if source.is_empty() {
            "Choose…"
        } else {
            "Replace…"
        };
        let choose = Button::new("choose")
            .outline()
            .small()
            .label(verb)
            .loading(self.picking.is_some())
            .disabled(editor.disabled || self.picking.is_some())
            .accessibility_label(SharedString::from(format!("{label}: {verb}")))
            .on_click(cx.listener(|editor, _, _, cx| editor.pick_picture(cx)));
        let remove = (!source.is_empty()).then(|| {
            Button::new("remove")
                .ghost()
                .small()
                .label("Remove")
                .disabled(editor.disabled)
                .accessibility_label(SharedString::from(format!("{label}: remove")))
                .on_click(cx.listener(|editor, _, _, cx| editor.put_picture(String::new(), cx)))
        });
        // A path is one on the daemon's machine, which this app may not see.
        let path = (!source.is_empty() && !source.starts_with("data:"))
            .then(|| muted(source.to_owned(), cx).text_xs().truncate());
        let failed = self.failed.clone().map(|message| {
            div()
                .id("picture-problem")
                .test_support()
                .aria_label(message.clone())
                .text_sm()
                .text_color(cx.theme().danger)
                .child(message)
        });
        let size = muted(format!("{width} × {height} pixels"), cx).text_xs();
        h_flex()
            .gap_3()
            .child(frame)
            .child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .child(h_flex().gap_2().child(choose).children(remove))
                    .child(size)
                    .children(path)
                    .children(failed),
            )
            .into_any_element()
    }
}

impl ValueEditor {
    fn pick_picture(&mut self, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |this, cx| {
            let filter = FileFilter::new("Choose a picture", FileFilter::IMAGES);
            let picked = platform::pick_file(filter, cx).await;
            // Gone with its page: nobody waits for the picture.
            _ = this.update(cx, |this, cx| {
                let url = picked.and_then(|file| file.map(|f| data_url(&f)).transpose());
                if let Body::Picture(picture) = &mut this.body {
                    picture.picking = None;
                    picture.failed = url.as_ref().err().map(|e| e.clone().into());
                }
                if let Ok(Some(url)) = url {
                    this.put_picture(url, cx);
                }
                cx.notify();
            });
        });
        if let Body::Picture(picture) = &mut self.body {
            picture.picking = Some(task);
        }
        cx.notify();
    }

    fn put_picture(&mut self, url: String, cx: &mut Context<Self>) {
        let value = json!(url);
        if let Body::Picture(picture) = &mut self.body {
            picture.show(&value);
        }
        self.edit(value, cx);
    }
}

fn data_url(file: &PickedFile) -> Result<String, String> {
    let PickedFile { name, bytes } = file;
    let Some(format) = format_of(bytes) else {
        return Err(format!("“{name}” is not a picture this app knows."));
    };
    if bytes.len() > MAX_PICTURE {
        let (size, max) = (bytes.len() >> 20, MAX_PICTURE >> 20);
        return Err(format!(
            "“{name}” has {size} MB; use a smaller picture, at most {max} MB."
        ));
    }
    let data = STANDARD.encode(bytes);
    Ok(format!("data:{};base64,{data}", format.mime_type()))
}

/// From its first bytes: names of files can be wrong.
fn format_of(bytes: &[u8]) -> Option<ImageFormat> {
    Some(match bytes {
        [0x89, b'P', b'N', b'G', ..] => ImageFormat::Png,
        [0xff, 0xd8, 0xff, ..] => ImageFormat::Jpeg,
        [b'G', b'I', b'F', b'8', ..] => ImageFormat::Gif,
        [b'B', b'M', ..] => ImageFormat::Bmp,
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => ImageFormat::Webp,
        _ => return None,
    })
}

/// The picture in a `data:` URL with base64. Not for every render: keep it.
pub fn image_of_data_url(url: &str) -> Option<Arc<Image>> {
    let (head, data) = url.strip_prefix("data:")?.split_once(',')?;
    let mime = head.strip_suffix(";base64")?;
    let mime = mime.split(';').next().unwrap_or_default();
    let format = ImageFormat::from_mime_type(&mime.to_lowercase())?;
    let bytes = STANDARD.decode(data.trim()).ok()?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(bytes: &[u8]) -> PickedFile {
        PickedFile {
            name: "x.png".into(),
            bytes: bytes.to_vec(),
        }
    }

    #[test]
    fn a_file_becomes_a_url_and_a_picture_again() {
        let bytes = [0xff, 0xd8, 0xff, 1, 2];
        let url = data_url(&file(&bytes)).unwrap();
        assert!(url.starts_with("data:image/jpeg;base64,"), "{url}");
        assert_eq!(image_of_data_url(&url).unwrap().bytes(), bytes);
        for bad in ["", "/tmp/a.png", "data:image/png,x", "data:text/x;base64,"] {
            assert!(image_of_data_url(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn refuses_what_the_daemon_could_not_take() {
        assert!(data_url(&file(b"hello")).is_err());
        let mut large = vec![0; MAX_PICTURE + 1];
        large[..3].copy_from_slice(&[0xff, 0xd8, 0xff]);
        assert!(data_url(&file(&large)).unwrap_err().contains("8 MB"));
    }
}
