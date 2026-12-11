//! `GET /api/region`: a language hint from the visitor's address, for the language offer on the
//! website and the web wallet (`docs/EXPLORER.md`, "The region hint").
//!
//! The lookup uses a local DB-IP Lite country file (`--region-db`, CC BY 4.0, refreshed monthly
//! by `lataris-region-refresh.timer`): no outside service is asked. The address is used for the
//! lookup and dropped: it is never logged and never stored. The hint is only that: a client asks
//! it only when the browser's own languages say nothing, shows one line the visitor can ignore,
//! and never rewrites a link.
//!
//! Serbia, Montenegro and North Macedonia are neutral: their addresses never choose a language,
//! because networks in Kosovo are often filed under Serbia and an Albanian reader must not be
//! greeted in Serbian. For them (and for an address the file does not place) the answer is
//! `null`. The same rule as the project's other sites (`geo-neutral`).

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use maxminddb::{Reader, path};

/// Countries whose address never chooses a language.
pub const NEUTRAL: [&str; 3] = ["RS", "ME", "MK"];

/// The languages of the apps, as their catalogue codes.
pub const LANGUAGES: [&str; 13] = [
    "en", "es", "pt-BR", "fr", "de", "zh-CN", "ja", "it", "tr", "ko", "ru", "ar", "sq",
];

/// Countries where each language is official or the one most people read, for the languages of
/// the apps. English is the default and not listed: a visitor with no hint reads English.
const COUNTRIES: [(&str, &[&str]); 12] = [
    (
        "es",
        &[
            "ES", "MX", "AR", "CO", "CL", "PE", "VE", "EC", "GT", "CU", "BO", "DO", "HN", "PY",
            "SV", "NI", "CR", "PA", "UY", "PR", "GQ",
        ],
    ),
    ("pt-BR", &["BR", "PT", "AO", "MZ", "CV", "GW", "ST"]),
    (
        "fr",
        &[
            "FR", "BE", "CH", "LU", "MC", "SN", "CI", "CM", "ML", "BF", "NE", "TG", "BJ", "GN",
            "MG", "CD", "CG", "GA", "HT", "DJ",
        ],
    ),
    ("de", &["DE", "AT", "LI"]),
    ("zh-CN", &["CN"]),
    ("ja", &["JP"]),
    ("it", &["IT", "SM", "VA"]),
    ("tr", &["TR"]),
    ("ko", &["KR", "KP"]),
    ("ru", &["RU", "BY", "KZ", "KG", "TJ", "UZ", "TM", "MD"]),
    (
        "ar",
        &[
            "SA", "AE", "EG", "KW", "QA", "BH", "OM", "JO", "LB", "SY", "IQ", "YE", "LY", "TN",
            "DZ", "MA", "EH", "SD", "PS", "MR", "KM",
        ],
    ),
    ("sq", &["AL", "XK"]),
];

/// The language to offer a visitor in `country` (ISO 3166-1 alpha-2, any case), or `None`: a
/// neutral country, English, or a country none of the apps' languages belongs to.
pub fn language_for_country(country: &str) -> Option<&'static str> {
    let c = country.to_ascii_uppercase();
    if NEUTRAL.contains(&c.as_str()) {
        return None;
    }
    COUNTRIES
        .iter()
        .find(|(_, list)| list.contains(&c.as_str()))
        .map(|(lang, _)| *lang)
}

/// How often the file's modification time is looked at (a refreshed file is picked up without a
/// restart).
const RELOAD_CHECK: Duration = Duration::from_secs(3600);
/// How often a file that is not there yet is looked for (the monthly refresh has not run yet).
const MISSING_CHECK: Duration = Duration::from_secs(60);

struct Loaded {
    reader: Option<Arc<Reader<Vec<u8>>>>,
    modified: Option<SystemTime>,
    checked: Instant,
}

/// The DB-IP country file.
pub struct Region {
    path: PathBuf,
    loaded: Mutex<Loaded>,
}

fn read(path: &Path) -> Result<(Reader<Vec<u8>>, Option<SystemTime>), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let reader = Reader::from_source(bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((reader, modified))
}

impl Region {
    /// Open the country file at `path` (the whole file is read: a few megabytes). A file that is
    /// not there yet is not an error (the refresh that fetches it has not run): there is no hint
    /// until it appears, which is noticed within a minute. A file that is there and is not a
    /// country file is refused.
    pub fn open(path: &Path) -> Result<Self, String> {
        let loaded = match read(path) {
            Ok((reader, modified)) => Loaded {
                reader: Some(Arc::new(reader)),
                modified,
                checked: Instant::now(),
            },
            Err(_) if !path.exists() => Loaded {
                reader: None,
                modified: None,
                checked: Instant::now(),
            },
            Err(e) => return Err(e),
        };
        Ok(Self {
            path: path.to_owned(),
            loaded: Mutex::new(loaded),
        })
    }

    /// Whether a country file is loaded.
    pub fn is_loaded(&self) -> bool {
        self.reader().is_some()
    }

    /// The reader, reloaded when the file changed (checked at most hourly, and every minute
    /// while there is none; a file that fails to load leaves the old one in use).
    fn reader(&self) -> Option<Arc<Reader<Vec<u8>>>> {
        let mut l = self.loaded.lock().unwrap_or_else(PoisonError::into_inner);
        let every = if l.reader.is_some() {
            RELOAD_CHECK
        } else {
            MISSING_CHECK
        };
        if l.checked.elapsed() >= every {
            l.checked = Instant::now();
            let modified = std::fs::metadata(&self.path)
                .and_then(|m| m.modified())
                .ok();
            if modified != l.modified
                && let Ok((reader, modified)) = read(&self.path)
            {
                l.reader = Some(Arc::new(reader));
                l.modified = modified;
            }
        }
        l.reader.clone()
    }

    /// The country the file places `ip` in.
    fn country(&self, ip: IpAddr) -> Option<String> {
        let reader = self.reader()?;
        let found = reader.lookup(ip).ok()?;
        found
            .decode_path(&path!["country", "iso_code"])
            .ok()
            .flatten()
    }

    /// The language to offer a visitor at `ip`: see [`language_for_country`].
    pub fn language(&self, ip: IpAddr) -> Option<&'static str> {
        let ip = ip.to_canonical();
        if is_local(ip) {
            return None;
        }
        language_for_country(&self.country(ip)?)
    }
}

/// An address no country file places: loopback, private, link-local and the like.
fn is_local(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            v4.is_loopback() || v4.is_private() || v4.is_link_local() || v4.is_unspecified()
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countries_map_to_the_apps_languages() {
        for (country, lang) in [
            ("ES", Some("es")),
            ("mx", Some("es")),
            ("BR", Some("pt-BR")),
            ("FR", Some("fr")),
            ("CH", Some("fr")),
            ("DE", Some("de")),
            ("CN", Some("zh-CN")),
            ("JP", Some("ja")),
            ("IT", Some("it")),
            ("TR", Some("tr")),
            ("KR", Some("ko")),
            ("RU", Some("ru")),
            ("EG", Some("ar")),
            ("AL", Some("sq")),
            ("XK", Some("sq")),
            // English-speaking, unlisted and unplaced: no hint.
            ("US", None),
            ("GB", None),
            ("ZZ", None),
            ("", None),
        ] {
            assert_eq!(language_for_country(country), lang, "{country}");
        }
    }

    #[test]
    fn serbia_montenegro_and_north_macedonia_never_choose_a_language() {
        for c in ["RS", "ME", "MK", "rs"] {
            assert_eq!(language_for_country(c), None, "{c}");
        }
    }

    #[test]
    fn every_language_listed_is_one_the_apps_have_and_no_country_is_in_two() {
        let mut seen = std::collections::HashSet::new();
        for (lang, list) in COUNTRIES {
            assert!(LANGUAGES.contains(&lang), "{lang}");
            for c in list {
                assert!(seen.insert(*c), "{c} is listed twice");
                assert!(!NEUTRAL.contains(c), "{c} is neutral");
            }
        }
    }

    #[test]
    fn local_addresses_are_not_looked_up() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.0.9",
            "::1",
            "fd00::1",
            "fe80::1",
        ] {
            assert!(is_local(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "2001:4860::1"] {
            assert!(!is_local(ip.parse().unwrap()), "{ip}");
        }
    }
}
