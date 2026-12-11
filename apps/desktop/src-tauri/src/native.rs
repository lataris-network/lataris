//! The words the system shows on the app's behalf: the tray menu and the payment notifications.
//!
//! They are made in Rust, outside the screen, so the screen sends its translated texts once
//! (`set_native_text`) and again when the language changes; until then, and for a text the screen
//! did not send right, these English ones stand. The texts are in the screen's catalogue
//! (`src/i18n/en.ts`, keys `native.…`), which is where they are translated.

use serde::Deserialize;

use crate::payments::{Event, format_ltr};

/// The longest text accepted for any of them, in characters.
const MAX_CHARS: usize = 120;

/// The texts, with `{amount}` and `{count}` where a value goes.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeText {
    /// The tray menu: bring the app's window forward.
    pub tray_show: String,
    /// The tray menu: open the wallet window.
    pub tray_wallet: String,
    /// The tray menu: quit.
    pub tray_quit: String,
    /// The tray icon's tooltip.
    pub tray_tooltip: String,
    /// The notification's title.
    pub notify_title: String,
    /// A payment arrived. Holds `{amount}`.
    pub payment_received: String,
    /// A payment reached a block. Holds `{amount}`.
    pub payment_confirmed: String,
    /// Several payments at once. Holds `{count}`.
    pub payments_several: String,
}

impl Default for NativeText {
    fn default() -> Self {
        Self {
            tray_show: "Show Lataris".to_owned(),
            tray_wallet: "Open the wallet".to_owned(),
            tray_quit: "Quit".to_owned(),
            tray_tooltip: "Lataris".to_owned(),
            notify_title: "Lataris".to_owned(),
            payment_received: "Payment received: {amount} LTR".to_owned(),
            payment_confirmed: "Payment confirmed: {amount} LTR".to_owned(),
            payments_several: "{count} new payments".to_owned(),
        }
    }
}

impl NativeText {
    /// Refuse texts that are empty, long, hold control characters, or lack their placeholder.
    pub fn validate(&self) -> Result<(), String> {
        let all = [
            ("tray_show", &self.tray_show, None),
            ("tray_wallet", &self.tray_wallet, None),
            ("tray_quit", &self.tray_quit, None),
            ("tray_tooltip", &self.tray_tooltip, None),
            ("notify_title", &self.notify_title, None),
            ("payment_received", &self.payment_received, Some("{amount}")),
            (
                "payment_confirmed",
                &self.payment_confirmed,
                Some("{amount}"),
            ),
            ("payments_several", &self.payments_several, Some("{count}")),
        ];
        for (name, text, placeholder) in all {
            if text.trim().is_empty()
                || text.chars().count() > MAX_CHARS
                || text.chars().any(char::is_control)
            {
                return Err(format!(
                    "the text {name} is empty, too long or holds control characters"
                ));
            }
            if let Some(p) = placeholder
                && !text.contains(p)
            {
                return Err(format!("the text {name} must hold {p}"));
            }
        }
        Ok(())
    }

    /// The notification for `event`: its title and its body.
    pub fn notification(&self, event: &Event) -> (String, String) {
        let body = match event {
            Event::Received { units } => self
                .payment_received
                .replace("{amount}", &format_ltr(*units)),
            Event::Confirmed { units } => self
                .payment_confirmed
                .replace("{amount}", &format_ltr(*units)),
            Event::Several { count } => {
                self.payments_several.replace("{count}", &count.to_string())
            }
        };
        (self.notify_title.clone(), body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_english_texts_are_valid() {
        assert_eq!(NativeText::default().validate(), Ok(()));
    }

    #[test]
    fn a_notification_names_the_amount_with_thin_spaces() {
        let t = NativeText::default();
        assert_eq!(
            t.notification(&Event::Received {
                units: 150_000_000_000
            }),
            (
                "Lataris".to_owned(),
                "Payment received: 1\u{2009}500 LTR".to_owned()
            )
        );
        assert_eq!(
            t.notification(&Event::Confirmed { units: 50_000_000 }).1,
            "Payment confirmed: 0.5 LTR"
        );
        assert_eq!(
            t.notification(&Event::Several { count: 5 }).1,
            "5 new payments"
        );
    }

    #[test]
    fn a_translation_may_move_its_placeholder() {
        let t = NativeText {
            payment_received: "{amount} LTR erhalten".to_owned(),
            ..NativeText::default()
        };
        assert_eq!(t.validate(), Ok(()));
        assert_eq!(
            t.notification(&Event::Received { units: 100_000_000 }).1,
            "1 LTR erhalten"
        );
    }

    #[test]
    fn bad_texts_are_refused() {
        let ok = NativeText::default();
        for bad in [
            NativeText {
                tray_quit: String::new(),
                ..ok.clone()
            },
            NativeText {
                tray_show: "  ".into(),
                ..ok.clone()
            },
            NativeText {
                tray_show: "x".repeat(121),
                ..ok.clone()
            },
            NativeText {
                tray_wallet: "a\nb".into(),
                ..ok.clone()
            },
            NativeText {
                payment_received: "no placeholder".into(),
                ..ok.clone()
            },
            NativeText {
                payment_confirmed: "{count} wrong one".into(),
                ..ok.clone()
            },
            NativeText {
                payments_several: "{amount}".into(),
                ..ok.clone()
            },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
    }
}
