// SPDX-License-Identifier: MIT
//! Which key is beside which, and which are between two.

use ogm_plugin_api::schema::LayoutKey;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// Sides of a key: left, top, right, bottom.
fn sides(k: &LayoutKey) -> [f32; 4] {
    [k.x, k.y, k.x + k.w, k.y + k.h]
}

/// The key an arrow key goes to. `usable` says which keys count.
pub fn next(
    keys: &[LayoutKey],
    from: usize,
    direction: Direction,
    usable: impl Fn(usize) -> bool,
) -> Option<usize> {
    // Turned so that the way goes to the right: near and far side along it, then the two
    // sides across it.
    let turned = |k: &LayoutKey| {
        let [left, top, right, bottom] = sides(k);
        match direction {
            Direction::Right => [left, right, top, bottom],
            Direction::Left => [-right, -left, top, bottom],
            Direction::Down => [top, bottom, left, right],
            Direction::Up => [-bottom, -top, left, right],
        }
    };
    let [near, far, low, high] = turned(&keys[from]);
    let middle = (near + far) / 2.;
    let across = (low + high) / 2.;
    let distance = |k: &LayoutKey| {
        let [k_near, k_far, k_low, k_high] = turned(k);
        // Beyond this key, not beside it.
        if (k_near + k_far) / 2. <= middle || k_near < far - 0.3 {
            return None;
        }
        // How far off the straight way it is. Sideways only keys of the same row count.
        let overlaps = k_low < high - 0.1 && k_high > low + 0.1;
        let off = (k_low - across).max(across - k_high).max(0.);
        let row = matches!(direction, Direction::Left | Direction::Right);
        (overlaps || !row).then_some((k_near - far).max(0.) + 3. * off)
    };
    let mut best: Option<(usize, f32)> = None;
    for (i, key) in keys.iter().enumerate() {
        if i == from || !usable(i) {
            continue;
        }
        if let Some(d) = distance(key)
            && best.is_none_or(|(_, least)| d < least)
        {
            best = Some((i, d));
        }
    }
    best.map(|(i, _)| i)
}

/// The first or last key of the row `from` is in.
pub fn row_end(
    keys: &[LayoutKey],
    from: usize,
    last: bool,
    usable: impl Fn(usize) -> bool,
) -> usize {
    let direction = if last {
        Direction::Right
    } else {
        Direction::Left
    };
    let mut at = from;
    while let Some(next) = next(keys, at, direction, &usable) {
        at = next;
    }
    at
}

/// All keys that touch the rectangle around two keys.
pub fn block(keys: &[LayoutKey], a: usize, b: usize) -> Vec<usize> {
    let (a, b) = (sides(&keys[a]), sides(&keys[b]));
    let (left, top) = (a[0].min(b[0]), a[1].min(b[1]));
    let (right, bottom) = (a[2].max(b[2]), a[3].max(b[3]));
    let inside = |k: &LayoutKey| {
        let [l, t, r, m] = sides(k);
        l < right - 0.1 && r > left + 0.1 && t < bottom - 0.1 && m > top + 0.1
    };
    let all = keys.iter().enumerate();
    all.filter(|(_, k)| inside(k)).map(|(i, _)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two rows of four, and a wide key below them.
    fn pad() -> Vec<LayoutKey> {
        let mut keys = Vec::new();
        for row in 0..2 {
            for column in 0..4 {
                let id = format!("{row}{column}");
                keys.push(LayoutKey::new(id, column as f32, row as f32, 1., 1.));
            }
        }
        keys.push(LayoutKey::new("wide", 1., 2., 3., 1.));
        keys
    }

    #[test]
    fn arrows_go_to_the_key_in_that_direction() {
        let keys = pad();
        let go = |from, direction| next(&keys, from, direction, |_| true);
        assert_eq!(go(0, Direction::Right), Some(1));
        assert_eq!(go(0, Direction::Left), None);
        assert_eq!(go(0, Direction::Down), Some(4));
        assert_eq!(go(7, Direction::Down), Some(8));
        assert_eq!(go(8, Direction::Up), Some(6));
        assert_eq!(go(8, Direction::Left), None);
        // Over keys that cannot be used.
        assert_eq!(next(&keys, 0, Direction::Right, |i| i != 1), Some(2));
        assert_eq!(row_end(&keys, 5, true, |_| true), 7);
        assert_eq!(row_end(&keys, 5, false, |_| true), 4);
    }

    #[test]
    fn a_block_has_what_is_between() {
        assert_eq!(block(&pad(), 1, 6), [1, 2, 5, 6]);
        assert_eq!(block(&pad(), 6, 1), [1, 2, 5, 6]);
        assert_eq!(block(&pad(), 3, 3), [3]);
    }

    /// Every key of the devices we know can be reached, from every other one.
    #[test]
    fn arrows_reach_every_key() {
        let fixture = include_str!("../../backend/mock/fixture.json");
        let fixture: serde_json::Value = serde_json::from_str(fixture).unwrap();
        let mut seen = 0;
        for device in fixture["devices"].as_array().unwrap() {
            for layout in device["descriptor"]["layouts"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let keys = layout["keys"].clone();
                let keys: Vec<LayoutKey> = serde_json::from_value(keys).unwrap();
                for start in 0..keys.len() {
                    let mut reached = vec![start];
                    let mut at = 0;
                    while let Some(from) = reached.get(at).copied() {
                        use Direction::{Down, Left, Right, Up};
                        for direction in [Left, Right, Up, Down] {
                            let to = next(&keys, from, direction, |_| true);
                            reached.extend(to.filter(|to| !reached.contains(to)));
                        }
                        at += 1;
                    }
                    let missing = (0..keys.len()).filter(|i| !reached.contains(i));
                    let missing: Vec<_> = missing.map(|i| &keys[i].id).collect();
                    assert!(missing.is_empty(), "{}: {missing:?}", layout["id"]);
                }
                seen += 1;
            }
        }
        assert!(seen > 3);
    }
}
