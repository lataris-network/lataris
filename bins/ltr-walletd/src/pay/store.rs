//! What the pay listener remembers (`<walletdir>/pay/links.json`): for each shop reference, the
//! invoice its link made and the page token that shows it. The invoice itself stays in the wallet
//! database, unchanged; this file only ties a reference and a token to its number and address.
//!
//! A record is saved before its invoice is made, without an invoice, and saved again with it: a
//! stop between the two leaves a record that the next opening of the link completes with the
//! invoice made for it, rather than make a second one.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// The directory, in the wallet directory.
pub const DIR: &str = "pay";
/// The file, in [`DIR`].
pub const FILE: &str = "links.json";
/// How long a record is kept after its link's last expiry, so the page still shows a paid or
/// expired invoice to a customer who comes back: 30 days.
pub const KEEP_AFTER_EXPIRY: u64 = 30 * 86_400;
/// At most this many records. Once full (after old ones are dropped), new links are refused.
pub const MAX_RECORDS: usize = 100_000;

/// The invoice a record's link made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Made {
    /// The invoice's number in the wallet.
    pub invoice: u64,
    /// Its address, checked each time the invoice is read: a wallet put in the directory later
    /// can have an invoice with the same number but never the same address.
    pub address: String,
}

/// One reference's invoice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// The shop's reference.
    pub reference: String,
    /// The page token (64 hex characters, random).
    pub token: String,
    /// The invoice, once made; `None` while it is being made, or after a stop while it was.
    pub made: Option<Made>,
    /// The amount the first link asked for, in units.
    pub units: u64,
    /// That link's text.
    pub text: Option<String>,
    /// The latest expiry of a valid link seen for this reference.
    pub link_expires: u64,
    /// When the invoice was made (Unix seconds).
    pub created: u64,
}

impl Record {
    fn to_json(&self) -> Value {
        json!({
            "reference": self.reference,
            "token": self.token,
            "invoice": self.made.as_ref().map(|m| m.invoice),
            "address": self.made.as_ref().map(|m| m.address.as_str()),
            "units": self.units,
            "text": self.text,
            "link_expires": self.link_expires,
            "created": self.created,
        })
    }

    fn from_json(v: &Value) -> Option<Self> {
        let text = |key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
        let number = |key: &str| v.get(key).and_then(Value::as_u64);
        let made = match (v.get("invoice")?, v.get("address")?) {
            (Value::Null, Value::Null) => None,
            (invoice, address) => Some(Made {
                invoice: invoice.as_u64()?,
                address: address.as_str()?.to_owned(),
            }),
        };
        Some(Self {
            reference: text("reference")?,
            token: text("token")?,
            made,
            units: number("units")?,
            text: text("text"),
            link_expires: number("link_expires")?,
            created: number("created")?,
        })
    }
}

/// The records, in memory and on disk.
pub struct Store {
    path: PathBuf,
    by_reference: HashMap<String, Record>,
    by_token: HashMap<String, String>,
}

impl Store {
    /// Open (or start) the file in `walletdir`.
    pub fn open(walletdir: &Path) -> Result<Self, String> {
        let dir = walletdir.join(DIR);
        ltr_wallet::perms::create_private_dir(&dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        let path = dir.join(FILE);
        let mut store = Self {
            path,
            by_reference: HashMap::new(),
            by_token: HashMap::new(),
        };
        match fs::read_to_string(&store.path) {
            Ok(text) => {
                let v: Value = serde_json::from_str(&text)
                    .map_err(|e| format!("{} is damaged: {e}", store.path.display()))?;
                if v.get("version").and_then(Value::as_u64) != Some(1) {
                    return Err(format!("{} has an unknown version", store.path.display()));
                }
                for r in v
                    .get("records")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let r = Record::from_json(r).ok_or_else(|| {
                        format!("{} holds a damaged record", store.path.display())
                    })?;
                    store.insert(r);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot read {}: {e}", store.path.display())),
        }
        Ok(store)
    }

    fn insert(&mut self, r: Record) {
        self.by_token.insert(r.token.clone(), r.reference.clone());
        self.by_reference.insert(r.reference.clone(), r);
    }

    /// The record of a reference.
    pub fn by_reference(&self, reference: &str) -> Option<&Record> {
        self.by_reference.get(reference)
    }

    /// The record of a page token.
    pub fn by_token(&self, token: &str) -> Option<&Record> {
        self.by_token
            .get(token)
            .and_then(|r| self.by_reference.get(r))
    }

    /// Every record.
    pub fn records(&self) -> impl Iterator<Item = &Record> {
        self.by_reference.values()
    }

    /// How many records there are.
    pub fn len(&self) -> usize {
        self.by_reference.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.by_reference.is_empty()
    }

    /// Note a later expiry for `reference`'s links; true if it changed.
    pub fn extend(&mut self, reference: &str, link_expires: u64) -> bool {
        match self.by_reference.get_mut(reference) {
            Some(r) if r.link_expires < link_expires => {
                r.link_expires = link_expires;
                true
            }
            _ => false,
        }
    }

    /// Add a record (and drop those past [`KEEP_AFTER_EXPIRY`]), then save. Nothing changes if
    /// the file cannot be written.
    pub fn add(&mut self, r: Record, now: u64) -> Result<(), String> {
        let before: Vec<Record> = self.by_reference.values().cloned().collect();
        self.prune(now);
        self.insert(r);
        let saved = self.save();
        if saved.is_err() {
            self.by_reference.clear();
            self.by_token.clear();
            for r in before {
                self.insert(r);
            }
        }
        saved
    }

    /// Note the invoice `reference`'s link made; true if the record was there.
    pub fn set_made(&mut self, reference: &str, made: Made) -> bool {
        self.by_reference
            .get_mut(reference)
            .map(|r| r.made = Some(made))
            .is_some()
    }

    /// Drop `reference`'s record (one whose invoice was not made).
    pub fn remove(&mut self, reference: &str) {
        if let Some(r) = self.by_reference.remove(reference) {
            self.by_token.remove(&r.token);
        }
    }

    /// Drop the records whose last link expired more than [`KEEP_AFTER_EXPIRY`] ago. A link seen
    /// for such a reference expired long before, so it can never be opened again.
    pub fn prune(&mut self, now: u64) -> usize {
        let old: Vec<String> = self
            .by_reference
            .values()
            .filter(|r| r.link_expires.saturating_add(KEEP_AFTER_EXPIRY) < now)
            .map(|r| r.reference.clone())
            .collect();
        for reference in &old {
            if let Some(r) = self.by_reference.remove(reference) {
                self.by_token.remove(&r.token);
            }
        }
        old.len()
    }

    /// Write the file whole (mode 0600).
    pub fn save(&self) -> Result<(), String> {
        let mut records: Vec<&Record> = self.by_reference.values().collect();
        records.sort_by(|a, b| (a.created, &a.reference).cmp(&(b.created, &b.reference)));
        let body = json!({
            "version": 1,
            "records": records.iter().map(|r| r.to_json()).collect::<Vec<_>>(),
        });
        crate::webhook::write_atomic(&self.path, body.to_string().as_bytes())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn record(reference: &str, token: &str, link_expires: u64) -> Record {
        Record {
            reference: reference.into(),
            token: token.into(),
            made: Some(Made {
                invoice: 1,
                address: "a".into(),
            }),
            units: 5_000,
            text: Some("t".into()),
            link_expires,
            created: 1,
        }
    }

    #[test]
    fn records_survive_a_restart_and_old_ones_go() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = Store::open(tmp.path()).unwrap();
        assert!(s.is_empty());
        s.add(record("r1", "t1", 100), 50).unwrap();
        s.add(record("r2", "t2", 200), 60).unwrap();
        assert!(s.extend("r1", 150));
        assert!(!s.extend("r1", 120), "never earlier");
        s.save().unwrap();
        let s2 = Store::open(tmp.path()).unwrap();
        assert_eq!(s2.len(), 2);
        assert_eq!(s2.by_token("t1").unwrap().link_expires, 150);
        assert_eq!(s2.by_reference("r2").unwrap().token, "t2");
        assert!(s2.by_token("t3").is_none());
        // A record whose invoice is not made yet survives a restart as such, and is completed.
        let mut s2 = s2;
        s2.add(
            Record {
                made: None,
                ..record("r4", "t4", 300)
            },
            70,
        )
        .unwrap();
        let mut s2 = Store::open(tmp.path()).unwrap();
        assert_eq!(s2.by_reference("r4").unwrap().made, None);
        let made = Made {
            invoice: 7,
            address: "b".into(),
        };
        assert!(s2.set_made("r4", made.clone()));
        s2.save().unwrap();
        let mut s2 = Store::open(tmp.path()).unwrap();
        assert_eq!(s2.by_token("t4").unwrap().made, Some(made));
        s2.remove("r4");
        assert!(s2.by_token("t4").is_none() && s2.by_reference("r4").is_none());
        // 30 days after r1's last link expired it goes; r2 stays.
        let mut s3 = s2;
        s3.add(record("r3", "t3", 10_000_000), 150 + KEEP_AFTER_EXPIRY + 1)
            .unwrap();
        assert!(s3.by_reference("r1").is_none());
        assert!(s3.by_token("t1").is_none());
        assert!(s3.by_reference("r2").is_some());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(tmp.path().join(DIR).join(FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
