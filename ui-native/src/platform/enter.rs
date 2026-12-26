// SPDX-License-Identifier: MIT
//! One press of Enter in the browser is one Enter here.
//!
//! GPUI's web platform gives an Enter to the app as a key. If nothing stopped it there, the
//! browser goes on and sends `beforeinput` for a new line in the hidden text field, which GPUI
//! takes for the Enter of a phone's keyboard and gives to the app as another key: to whatever
//! has the focus by then. [`Enter`] knows whether the key itself has arrived; if so, the
//! browser's event is stopped before GPUI sees it.

use std::cell::Cell;

/// What became of the press that is being handled.
#[derive(Debug, Default)]
pub struct Enter {
    arrived: Cell<bool>,
}

impl Enter {
    /// The browser reports a key; the app has not been given it yet.
    pub fn pressed(&self) {
        self.arrived.set(false);
    }

    /// The app was given an Enter.
    pub fn arrived(&self) {
        self.arrived.set(true);
    }

    /// Whether a `beforeinput` event would be a second Enter for the same press. On a phone
    /// GPUI leaves the key to this event, so it is the first there.
    pub fn is_second(&self, input_type: &str) -> bool {
        matches!(input_type, "insertLineBreak" | "insertParagraph") && self.arrived.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_counts_once() {
        let enter = Enter::default();
        for _ in 0..2 {
            enter.pressed();
            enter.arrived();
            assert!(enter.is_second("insertLineBreak"));
            assert!(enter.is_second("insertParagraph"));
            // Text is not what this is about.
            assert!(!enter.is_second("insertText"));
        }
    }

    #[test]
    fn an_enter_that_only_the_browser_sends_is_kept() {
        let enter = Enter::default();
        // A phone: GPUI does not pass the key on.
        enter.pressed();
        assert!(!enter.is_second("insertLineBreak"));
        // GPUI makes it an Enter, which arrives; the next one counts again.
        enter.arrived();
        enter.pressed();
        assert!(!enter.is_second("insertLineBreak"));
    }
}
