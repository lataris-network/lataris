//! The words the system shows on the app's behalf: the tray menu, the payment notifications, the title
//! of the wallet window, the save dialog, the question asked before a payment link replaces a payment
//! being written, and the box that says why the app did not start.
//!
//! They are made in Rust, outside the screen, so the screen sends its translated texts when it starts and
//! again whenever the language changes (`set_native_text`: the screen's own choice). Until it does, the
//! texts are those of the system's language (`LC_ALL`, `LC_MESSAGES`, `LANGUAGE`, `LANG`; on Windows its
//! display languages), taken from
//! `native-texts.json`, a copy of the catalogues' `native.…` keys in all thirteen languages that the
//! screen's catalogue test keeps in step (`src/i18n/native-texts.test.ts`); a language not among them, and
//! a text the screen did not send right, are English. The texts are in the screen's catalogue
//! (`src/i18n/en.ts`, keys `native.…`), which is where they are translated.

use std::collections::HashMap;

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
    /// The title of the wallet window.
    pub wallet_window: String,
    /// The title of the "Save diagnostics" dialog.
    pub dialog_save_diagnostics: String,
    /// The name of the text-file filter of that dialog.
    pub dialog_text_files: String,
    /// The question before a `lataris:` link replaces the wallet window's Send page.
    pub link_replace_send: String,
    /// Its button that opens the link.
    pub link_open: String,
    /// Its button that keeps the payment being written.
    pub link_keep: String,
    /// The error box: the app could not start.
    pub start_failed: String,
    /// The error box: the running app stopped on an error.
    pub app_stopped: String,
    /// The error box: the window was not created (Windows).
    pub webview_stuck: String,
    /// The error box: where the details are. Holds `{path}`.
    pub error_log: String,
    /// The message when a file of the wallet window could not be written where the person chose.
    pub file_not_saved: String,
    /// The decimal mark of the language, for the amount in a notification.
    #[serde(default = "default_mark")]
    pub decimal_mark: String,
}

fn default_mark() -> String {
    ".".to_owned()
}

/// The texts of every language, by its code (`en`, `pt-BR`, …).
const TEXTS: &str = include_str!("../native-texts.json");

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
            wallet_window: "Lataris Wallet".to_owned(),
            dialog_save_diagnostics: "Save diagnostics".to_owned(),
            dialog_text_files: "Text".to_owned(),
            link_replace_send: "Opening this payment link replaces the payment you are writing in the wallet window."
                .to_owned(),
            link_open: "Open the link".to_owned(),
            link_keep: "Keep my payment".to_owned(),
            start_failed: "Lataris could not start.".to_owned(),
            app_stopped: "Lataris stopped because of an error.".to_owned(),
            webview_stuck:
                "WebView2, which draws the app’s window, does not answer. Restart the computer and try again.".to_owned(),
            error_log: "The details are in this file: {path}".to_owned(),
            file_not_saved: "The file was not saved. Choose another folder and try again.".to_owned(),
            decimal_mark: default_mark(),
        }
    }
}

/// The language code of a system locale (`de_AT.UTF-8`, `pt_BR`, `zh_Hans_CN`, `ar`): one of the
/// thirteen, or `None` (`C`, `POSIX`, Traditional Chinese, a language the app does not have).
pub fn locale_code(tag: &str) -> Option<&'static str> {
    let tag = tag.split(['.', '@']).next().unwrap_or("");
    let mut parts = tag.split(['_', '-']);
    let language = parts.next()?.to_ascii_lowercase();
    let rest: Vec<String> = parts.map(str::to_ascii_lowercase).collect();
    match language.as_str() {
        "en" => Some("en"),
        "es" => Some("es"),
        "pt" => Some("pt-BR"),
        "fr" => Some("fr"),
        "de" => Some("de"),
        "zh" => {
            let traditional = rest
                .iter()
                .any(|p| matches!(p.as_str(), "tw" | "hk" | "mo" | "hant"));
            (!traditional).then_some("zh-CN")
        }
        "ja" => Some("ja"),
        "it" => Some("it"),
        "tr" => Some("tr"),
        "ko" => Some("ko"),
        "ru" => Some("ru"),
        "ar" => Some("ar"),
        "sq" => Some("sq"),
        _ => None,
    }
}

/// The system's language among the thirteen: the first of the languages Windows shows its own text in
/// that is one of them.
#[cfg(windows)]
pub fn system_locale() -> Option<&'static str> {
    ltr_windows::dialog::ui_languages()
        .iter()
        .find_map(|l| locale_code(l))
}

/// The system's language among the thirteen: the first of the environment's locale variables that names
/// one of them (`LANGUAGE` may list several, in order of preference).
#[cfg(not(windows))]
pub fn system_locale() -> Option<&'static str> {
    ["LC_ALL", "LC_MESSAGES", "LANGUAGE", "LANG"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .flat_map(|v| v.split(':').map(str::to_owned).collect::<Vec<_>>())
        .filter(|v| !v.is_empty() && v != "C" && v != "POSIX")
        .find_map(|v| locale_code(&v))
}

impl NativeText {
    /// The texts of the language `code` (English when there is none for it).
    pub fn for_locale(code: &str) -> Self {
        serde_json::from_str::<HashMap<String, Self>>(TEXTS)
            .ok()
            .and_then(|mut all| all.remove(code))
            .filter(|t| t.validate().is_ok())
            .unwrap_or_default()
    }

    /// The texts of the system's language, until the screen sends its own.
    pub fn for_system() -> Self {
        system_locale().map_or_else(Self::default, Self::for_locale)
    }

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
            ("wallet_window", &self.wallet_window, None),
            (
                "dialog_save_diagnostics",
                &self.dialog_save_diagnostics,
                None,
            ),
            ("dialog_text_files", &self.dialog_text_files, None),
            ("link_replace_send", &self.link_replace_send, None),
            ("link_open", &self.link_open, None),
            ("link_keep", &self.link_keep, None),
            ("start_failed", &self.start_failed, None),
            ("app_stopped", &self.app_stopped, None),
            ("webview_stuck", &self.webview_stuck, None),
            ("error_log", &self.error_log, Some("{path}")),
            ("file_not_saved", &self.file_not_saved, None),
        ];
        if self.decimal_mark != "." && self.decimal_mark != "," {
            return Err("the decimal mark must be . or ,".to_owned());
        }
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

    /// `units` as coins with the language's decimal mark.
    fn amount(&self, units: u64) -> String {
        format_ltr(units).replace('.', &self.decimal_mark)
    }

    /// The notification for `event`: its title and its body.
    pub fn notification(&self, event: &Event) -> (String, String) {
        let body = match event {
            Event::Received { units } => self
                .payment_received
                .replace("{amount}", &self.amount(*units)),
            Event::Confirmed { units } => self
                .payment_confirmed
                .replace("{amount}", &self.amount(*units)),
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
    fn every_language_has_valid_texts_in_its_own_words() {
        let all: HashMap<String, NativeText> = serde_json::from_str(TEXTS).unwrap();
        let mut codes: Vec<_> = all.keys().cloned().collect();
        codes.sort();
        assert_eq!(
            codes,
            [
                "ar", "de", "en", "es", "fr", "it", "ja", "ko", "pt-BR", "ru", "sq", "tr", "zh-CN"
            ]
        );
        for (code, text) in &all {
            assert_eq!(text.validate(), Ok(()), "{code}");
            assert!(text.notify_title.contains("Lataris"), "{code}");
            assert!(text.payment_received.contains("LTR"), "{code}");
            if code != "en" {
                assert_ne!(text.tray_quit, NativeText::default().tray_quit, "{code}");
            }
        }
        assert_eq!(all["en"], NativeText::default());
        assert_eq!(all["de"].decimal_mark, ",");
        assert_eq!(NativeText::for_locale("xx"), NativeText::default());
        assert_eq!(NativeText::for_locale("ja"), all["ja"]);
    }

    #[test]
    fn a_notification_uses_the_languages_decimal_mark() {
        let t = NativeText::for_locale("de");
        let body = t.notification(&Event::Received { units: 50_000_000 }).1;
        assert!(body.contains("0,5"), "{body}");
    }

    #[test]
    fn system_locales_map_to_the_thirteen() {
        for (tag, code) in [
            ("de_AT.UTF-8", Some("de")),
            ("pt_PT", Some("pt-BR")),
            ("pt-BR", Some("pt-BR")),
            ("zh_CN.UTF-8", Some("zh-CN")),
            ("zh_Hans_SG", Some("zh-CN")),
            ("zh_TW", None),
            ("zh_Hant", None),
            ("ar_EG.UTF-8", Some("ar")),
            ("sq_AL@euro", Some("sq")),
            ("en_US.UTF-8", Some("en")),
            ("C", None),
            ("nb_NO", None),
            ("", None),
        ] {
            assert_eq!(locale_code(tag), code, "{tag}");
        }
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
