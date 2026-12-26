// SPDX-License-Identifier: MIT
//! Timing for the boundary benchmarks: each case runs on a plugin linked into the program and
//! on the same plugin loaded as a library, one call after the other.

use std::time::Duration;

/// Median and mean of one case.
#[derive(Clone, Copy)]
pub struct Stats {
    pub median: Duration,
    pub mean: Duration,
}

/// Run the expression `$op` (awaited inside) `$n` times after a tenth as many to warm up,
/// and time each run: a [`Stats`].
macro_rules! measure {
    ($n:expr, $op:expr) => {{
        for _ in 0..$n / 10 {
            $op;
        }
        let mut times = Vec::with_capacity($n);
        for _ in 0..$n {
            let start = std::time::Instant::now();
            $op;
            times.push(start.elapsed());
        }
        $crate::common::Stats::of(times)
    }};
}

impl Stats {
    pub fn of(mut times: Vec<Duration>) -> Stats {
        times.sort();
        let total: Duration = times.iter().sum();
        Stats {
            median: times[times.len() / 2],
            mean: total / times.len() as u32,
        }
    }
}

fn us(d: Duration) -> String {
    format!("{:.1}", d.as_secs_f64() * 1e6)
}

/// One table row: `case | linked median / mean | library median / mean | factor`.
pub fn row(case: &str, linked: Stats, library: Stats) {
    println!(
        "| {case} | {} / {} | {} / {} | {:.0}x |",
        us(linked.median),
        us(linked.mean),
        us(library.median),
        us(library.mean),
        library.median.as_secs_f64() / linked.median.as_secs_f64().max(1e-9),
    );
}

pub fn header() {
    println!(
        "| case | linked µs (median / mean) | library µs (median / mean) | library / linked |"
    );
    println!("|---|---|---|---|");
}

/// A ~20 KB base64 PNG data URI, the size of a Stream Deck key image.
#[allow(dead_code)] // not every benchmark uses it
pub fn key_image() -> String {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let body: String = (0..20_000)
        .map(|i: usize| alphabet[(i * 7919) % 64] as char)
        .collect();
    format!("data:image/png;base64,{body}")
}
