// SPDX-License-Identifier: MIT
//! Write sample key and strip images: `cargo run -p ogm-plugin-actions --example render <dir>`.

use base64::Engine;
use ogm_render::{
    Encoding, headline, headline_graph, key, mark_height, progress_bar, to_data_uri, with_mark,
};

const PNG: Encoding = Encoding {
    jpeg: false,
    grey: false,
};

fn save(dir: &std::path::Path, name: &str, img: &image::RgbaImage) {
    let uri = to_data_uri(img, PNG);
    let data = uri.split_once(',').map(|(_, d)| d).unwrap_or_default();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .expect("png");
    std::fs::write(dir.join(name), bytes).expect("write");
}

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| ".".into()));
    save(&dir, "key-label.png", &key(112, 112, "#2050ff", "", "Copy"));
    save(
        &dir,
        "key-long.png",
        &key(112, 112, "#ffd23f", "", "Toggle noise cancelling"),
    );
    let pic = to_data_uri(&key(60, 60, "#e63946", "", ""), PNG);
    save(
        &dir,
        "key-image.png",
        &key(112, 112, "#1d1d1f", &pic, "Record"),
    );
    save(
        &dir,
        "strip-key.png",
        &key(200, 100, "#1d1d1f", &pic, "Record"),
    );
    let lines = ["Thu 24 Dec".to_owned(), "Tokyo".to_owned()];
    for (name, w, h, big, small) in [
        ("clock-time.png", 112, 112, "18:05", &lines[..0]),
        ("clock-date.png", 112, 112, "18:05", &lines[..1]),
        ("clock-zone.png", 112, 112, "6:05:09 PM", &lines[..]),
        ("clock-strip.png", 200, 100, "18:05:09", &lines[..]),
    ] {
        save(&dir, name, &headline(w, h, "#000000", big, small));
    }
    for (name, focused) in [("app-running.png", false), ("app-focused.png", true)] {
        let strip = mark_height(112);
        let face = key(112, 112 - strip, "#000000", &pic, "Firefox");
        save(&dir, name, &with_mark(&face, strip, focused));
    }
    let mut left = headline(112, 112, "#000000", "3:12", &["Tea".to_owned()]);
    progress_bar(&mut left, 80);
    save(&dir, "timer.png", &left);
    let points: Vec<u8> = (0..30u8).map(|i| 20 + (i * 7) % 60).collect();
    for (name, w) in [("monitor.png", 112), ("monitor-strip.png", 200)] {
        let small = ["CPU".to_owned()];
        save(
            &dir,
            name,
            &headline_graph(w, 100, "#000000", "42%", &small, &points),
        );
    }
}
