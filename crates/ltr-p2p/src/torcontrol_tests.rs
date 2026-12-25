//! Tests of [`super`] against a stand-in for Tor's control port: a loopback listener that speaks
//! the commands of the module's documentation and records every line it is sent. No Tor runs.

use std::collections::HashMap;
use std::sync::Mutex;

use tokio::net::TcpListener;

use super::*;

/// How the stand-in behaves.
#[derive(Clone, Default)]
struct Behave {
    /// The whole answer to `PROTOCOLINFO 1`.
    protocolinfo: String,
    /// The cookie it checks `SAFECOOKIE` against.
    cookie: Option<[u8; 32]>,
    /// The password it accepts.
    password: Option<String>,
    /// `AUTHENTICATE` with nothing after it is accepted.
    null_ok: bool,
    /// Its `SAFECOOKIE` server hash is wrong (it does not know the cookie).
    wrong_server_hash: bool,
    /// The value of `net/listeners/socks`.
    socks: String,
    /// The first this many connections close right after `ADD_ONION` (Tor restarting).
    close_after_add: usize,
    /// Sent instead of the answer to `PROTOCOLINFO` (a hostile or broken port), then nothing.
    raw: Option<Vec<u8>>,
    /// Sent instead of the answer to `ADD_ONION`.
    add_onion_reply: Option<String>,
    /// Sent instead of the answer to `AUTHENTICATE` when it refuses.
    refusal: Option<String>,
    /// This connection, counted from 1, ends this long after `ADD_ONION`.
    close_after: Option<(usize, Duration)>,
    /// After `ADD_ONION` it answers nothing more and closes nothing (a computer that went away).
    vanish: bool,
}

#[derive(Default)]
struct Seen {
    /// Every line received, in order, on every connection.
    lines: Vec<String>,
    connections: usize,
    /// When each came.
    at: Vec<std::time::Instant>,
    /// Key blob → service id, as Tor keeps the services it made.
    keys: HashMap<String, String>,
    made: u8,
}

fn lines(seen: &Arc<Mutex<Seen>>) -> Vec<String> {
    seen.lock().unwrap().lines.clone()
}

/// A key blob, as Tor writes one: `ED25519-V3:` and 64 bytes in base64.
fn blob(n: u8) -> String {
    let c = char::from(b'A' + n % 26);
    format!("{KEY_PREFIX}{}==", c.to_string().repeat(86))
}

fn onion_id(n: u8) -> String {
    Overlay {
        net: Net::Tor,
        key: [n; 32],
    }
    .name()
    .trim_end_matches(".onion")
    .to_owned()
}

/// `PROTOCOLINFO`'s answer offering `methods`, naming `cookie` as the cookie file if given.
fn protocolinfo(methods: &str, cookie: Option<&Path>) -> String {
    let file = cookie.map_or_else(String::new, |p| {
        format!(
            " COOKIEFILE={}",
            quote(p.to_str().unwrap()).unwrap().as_str()
        )
    });
    format!(
        "250-PROTOCOLINFO 1\r\n250-AUTH METHODS={methods}{file}\r\n250-VERSION Tor=\"0.4.8.13\"\r\n250 OK\r\n"
    )
}

async fn tor(b: Behave) -> (SocketAddr, Arc<Mutex<Seen>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let Ok((c, _)) = listener.accept().await else {
                return;
            };
            let index = {
                let mut s = log.lock().unwrap();
                s.connections += 1;
                s.at.push(std::time::Instant::now());
                s.connections
            };
            tokio::spawn(serve(c, b.clone(), Arc::clone(&log), index));
        }
    });
    (addr, seen)
}

async fn serve(c: TcpStream, b: Behave, log: Arc<Mutex<Seen>>, index: usize) -> Option<()> {
    let (rd, mut wr) = c.into_split();
    let mut rd = BufReader::new(rd);
    let mut client_nonce = Vec::new();
    let server_nonce = [7u8; 32];
    loop {
        let mut line = String::new();
        if rd.read_line(&mut line).await.ok()? == 0 {
            return Some(());
        }
        let line = line.trim_end().to_owned();
        log.lock().unwrap().lines.push(line.clone());
        let mut close = false;
        let answer = if line == "PROTOCOLINFO 1" {
            if let Some(raw) = &b.raw {
                wr.write_all(raw).await.ok()?;
                // Then silence, without closing.
                tokio::time::sleep(Duration::from_secs(30)).await;
                return Some(());
            }
            b.protocolinfo.clone()
        } else if let Some(n) = line.strip_prefix("AUTHCHALLENGE SAFECOOKIE ") {
            client_nonce = hex::decode(n).ok()?;
            let cookie = b.cookie.unwrap_or([0; 32]);
            let mut h = hmac(SERVER_KEY, &[&cookie, &client_nonce, &server_nonce]);
            if b.wrong_server_hash {
                h[0] ^= 1;
            }
            format!(
                "250 AUTHCHALLENGE SERVERHASH={} SERVERNONCE={}\r\n",
                hex::encode(h),
                hex::encode(server_nonce)
            )
        } else if let Some(arg) = line.strip_prefix("AUTHENTICATE") {
            let arg = arg.trim();
            let ok = if arg.is_empty() {
                b.null_ok
            } else if arg.starts_with('"') {
                unquote(arg).map(|x| x.0) == b.password.clone().map(String::into_bytes)
            } else {
                b.cookie.is_some_and(|c| {
                    arg == hex::encode(hmac(CLIENT_KEY, &[&c, &client_nonce, &server_nonce]))
                })
            };
            if ok {
                "250 OK\r\n".into()
            } else if let Some(r) = &b.refusal {
                r.clone()
            } else {
                "515 Authentication failed: Password did not match HashedControlPassword value from configuration\r\n".into()
            }
        } else if line == "GETINFO net/listeners/socks" {
            format!("250-net/listeners/socks={}\r\n250 OK\r\n", b.socks)
        } else if b.vanish && line.starts_with("GETINFO version") {
            continue;
        } else if let Some(rest) = line.strip_prefix("ADD_ONION ") {
            close = index <= b.close_after_add;
            if let Some(r) = &b.add_onion_reply {
                r.clone()
            } else {
                let key = rest.split(' ').next().unwrap_or_default().to_owned();
                let mut s = log.lock().unwrap();
                if key == "NEW:ED25519-V3" {
                    s.made += 1;
                    let (k, id) = (blob(s.made), onion_id(s.made));
                    s.keys.insert(k.clone(), id.clone());
                    format!("250-ServiceID={id}\r\n250-PrivateKey={k}\r\n250 OK\r\n")
                } else if let Some(id) = s.keys.get(&key) {
                    format!("250-ServiceID={id}\r\n250 OK\r\n")
                } else {
                    "512 Failed to decode ED25519-V3 key\r\n".into()
                }
            }
        } else {
            format!("510 Unrecognized command \"{line}\"\r\n")
        };
        wr.write_all(answer.as_bytes()).await.ok()?;
        if close {
            return Some(());
        }
        if let Some((n, stays)) = b.close_after
            && n == index
            && line.starts_with("ADD_ONION")
        {
            tokio::time::sleep(stays).await;
            return Some(());
        }
    }
}

fn config(control: SocketAddr, dir: &Path) -> Config {
    let mut c = Config::new(control, dir.join(KEY_FILE), 47_333);
    c.target = "127.0.0.1:47334".parse().unwrap();
    c.timing = Timing {
        reply: Duration::from_secs(2),
        backoff_min: Duration::from_millis(50),
        backoff_max: Duration::from_millis(200),
        keepalive: Duration::from_millis(100),
    };
    c
}

fn cookie_in(dir: &Path, cookie: &[u8]) -> PathBuf {
    let p = dir.join("control_auth_cookie");
    std::fs::write(&p, cookie).unwrap();
    p
}

#[tokio::test]
async fn safecookie_checks_tor_first_and_never_sends_the_cookie() {
    // covers: [P2P-31]
    let dir = tempfile::tempdir().unwrap();
    let cookie = [0x5A; 32];
    let path = cookie_in(dir.path(), &cookie);
    let (addr, seen) = tor(Behave {
        protocolinfo: protocolinfo("COOKIE,SAFECOOKIE,HASHEDPASSWORD", Some(&path)),
        cookie: Some(cookie),
        ..Behave::default()
    })
    .await;
    Session::connect(&config(addr, dir.path())).await.unwrap();
    let got = lines(&seen);
    assert_eq!(got[0], "PROTOCOLINFO 1");
    assert!(got[1].starts_with("AUTHCHALLENGE SAFECOOKIE "), "{got:?}");
    assert!(
        got[2].starts_with("AUTHENTICATE ") && got[2].len() == 13 + 64,
        "{got:?}"
    );
    let cookie_hex = hex::encode(cookie);
    assert!(got.iter().all(|l| !l.contains(&cookie_hex)), "{got:?}");
}

#[tokio::test]
async fn a_wrong_server_hash_is_refused_before_anything_derived_from_the_cookie_is_sent() {
    // covers: [P2P-31]
    let dir = tempfile::tempdir().unwrap();
    let path = cookie_in(dir.path(), &[1; 32]);
    let (addr, seen) = tor(Behave {
        protocolinfo: protocolinfo("SAFECOOKIE", Some(&path)),
        cookie: Some([1; 32]),
        wrong_server_hash: true,
        ..Behave::default()
    })
    .await;
    let e = Session::connect(&config(addr, dir.path()))
        .await
        .unwrap_err();
    assert!(matches!(e, TorError::Auth(_)), "{e}");
    assert!(e.to_string().contains("server hash"), "{e}");
    assert!(
        lines(&seen).iter().all(|l| !l.starts_with("AUTHENTICATE")),
        "{:?}",
        lines(&seen)
    );
}

#[tokio::test]
async fn the_cookie_file_can_be_given_and_must_hold_32_bytes() {
    // covers: [P2P-31]
    let dir = tempfile::tempdir().unwrap();
    let cookie = [9; 32];
    // Tor names no file (or one this node cannot see, as from another container): --torcookiefile.
    let (addr, _) = tor(Behave {
        protocolinfo: protocolinfo("SAFECOOKIE", None),
        cookie: Some(cookie),
        ..Behave::default()
    })
    .await;
    let mut c = config(addr, dir.path());
    let e = Session::connect(&c).await.unwrap_err();
    assert!(e.to_string().contains("--torcookiefile"), "{e}");
    c.cookie_file = Some(cookie_in(dir.path(), &cookie));
    Session::connect(&c).await.unwrap();
    // A file that is not a cookie (a hostile port naming some other file) is not used.
    for len in [0, 31, 33, 4_096] {
        c.cookie_file = Some(cookie_in(dir.path(), &vec![9; len]));
        let e = Session::connect(&c).await.unwrap_err();
        assert!(e.to_string().contains("exactly 32 bytes"), "{len}: {e}");
    }
}

#[tokio::test]
async fn a_hashed_password_is_sent_quoted_and_a_wrong_one_is_refused() {
    // covers: [P2P-31]
    let dir = tempfile::tempdir().unwrap();
    let password = r#"correct "horse" \ battery"#;
    let (addr, seen) = tor(Behave {
        protocolinfo: protocolinfo("HASHEDPASSWORD", None),
        password: Some(password.into()),
        ..Behave::default()
    })
    .await;
    let mut c = config(addr, dir.path());
    c.password = Some(Zeroizing::new(password.into()));
    Session::connect(&c).await.unwrap();
    assert!(
        lines(&seen).contains(&r#"AUTHENTICATE "correct \"horse\" \\ battery""#.to_owned()),
        "{:?}",
        lines(&seen)
    );
    c.password = Some(Zeroizing::new("wrong".into()));
    let e = Session::connect(&c).await.unwrap_err();
    assert!(e.to_string().contains("Tor refused it"), "{e}");
    assert!(e.to_string().contains("515"), "{e}");
    // No password given: nothing this node can do.
    c.password = None;
    let e = Session::connect(&c).await.unwrap_err();
    assert!(e.to_string().contains("--torpassword"), "{e}");
    // A password with a line break would be a second command.
    c.password = Some(Zeroizing::new("a\r\nSIGNAL HALT".into()));
    let e = Session::connect(&c).await.unwrap_err();
    assert!(e.to_string().contains("line break"), "{e}");
    assert!(lines(&seen).iter().all(|l| !l.contains("SIGNAL")));
}

#[tokio::test]
async fn null_authentication_only_when_tor_offers_nothing_else_on_loopback() {
    // covers: [P2P-31]
    let dir = tempfile::tempdir().unwrap();
    let (addr, seen) = tor(Behave {
        protocolinfo: protocolinfo("NULL", None),
        null_ok: true,
        ..Behave::default()
    })
    .await;
    Session::connect(&config(addr, dir.path())).await.unwrap();
    assert!(lines(&seen).contains(&"AUTHENTICATE".to_owned()));
    // Decisions without a socket: not on another machine, not beside another method, and never
    // plain COOKIE.
    let cookie = dir.path().join("control.authcookie");
    let info = |m: &[&str]| ProtocolInfo {
        methods: m.iter().map(|s| (*s).to_owned()).collect(),
        cookie_file: Some(cookie.clone()),
    };
    let here = config(addr, dir.path());
    let remote = config("192.0.2.1:9051".parse().unwrap(), dir.path());
    assert_eq!(
        choose_method(&info(&["NULL"]), &here).unwrap(),
        Method::Null
    );
    assert!(choose_method(&info(&["NULL"]), &remote).is_err());
    assert!(choose_method(&info(&["NULL", "HASHEDPASSWORD"]), &here).is_err());
    let e = choose_method(&info(&["COOKIE"]), &here).unwrap_err();
    assert!(e.to_string().contains("SAFECOOKIE"), "{e}");
    assert_eq!(
        choose_method(&info(&["COOKIE", "SAFECOOKIE"]), &here).unwrap(),
        Method::SafeCookie(cookie.clone())
    );
    let mut with_pw = here.clone();
    with_pw.password = Some(Zeroizing::new("pw".into()));
    assert_eq!(
        choose_method(&info(&["SAFECOOKIE", "HASHEDPASSWORD"]), &with_pw).unwrap(),
        Method::Password
    );
    assert!(choose_method(&info(&["NULL"]), &with_pw).is_err());
    // A plain-COOKIE-only port is never sent anything after PROTOCOLINFO.
    let (addr, seen) = tor(Behave {
        protocolinfo: protocolinfo("COOKIE", Some(Path::new("/etc/hostname"))),
        ..Behave::default()
    })
    .await;
    assert!(Session::connect(&config(addr, dir.path())).await.is_err());
    assert_eq!(lines(&seen), ["PROTOCOLINFO 1"]);
}

#[tokio::test]
async fn the_key_is_created_once_kept_private_and_reused_for_the_same_address() {
    // covers: [P2P-31]
    let dir = tempfile::tempdir().unwrap();
    let (addr, seen) = tor(Behave {
        protocolinfo: protocolinfo("NULL", None),
        null_ok: true,
        ..Behave::default()
    })
    .await;
    let c = config(addr, dir.path());
    let mut s = Session::connect(&c).await.unwrap();
    let first = s.add_onion(&c, None).await.unwrap();
    assert_eq!(first.name(), format!("{}.onion", onion_id(1)));
    let file = dir.path().join(KEY_FILE);
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        format!("{}\n", blob(1))
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    #[cfg(windows)]
    assert!(ltr_windows::private::is_owner_only(&file).unwrap());
    assert!(
        lines(&seen).contains(&"ADD_ONION NEW:ED25519-V3 Port=47333,127.0.0.1:47334".to_owned()),
        "{:?}",
        lines(&seen)
    );
    drop(s);
    // The next connection (another start) sends the saved key and gets the same address.
    let mut s = Session::connect(&c).await.unwrap();
    assert_eq!(s.add_onion(&c, Some(first)).await.unwrap(), first);
    let add: Vec<String> = lines(&seen)
        .into_iter()
        .filter(|l| l.starts_with("ADD_ONION"))
        .collect();
    assert_eq!(add.len(), 2);
    assert_eq!(
        add[1],
        format!("ADD_ONION {} Port=47333,127.0.0.1:47334", blob(1))
    );
    assert_eq!(seen.lock().unwrap().made, 1, "no second key was made");

    // A copy readable by others is made private when it is read.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(load_key(&file).unwrap().is_some());
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    // A file that is not a key is never overwritten, and nothing is published.
    std::fs::write(&file, "not a key\n").unwrap();
    let before = lines(&seen).len();
    let e = s.add_onion(&c, None).await.unwrap_err();
    assert!(matches!(e, TorError::KeyFile { .. }), "{e}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "not a key\n");
    assert_eq!(lines(&seen).len(), before, "no ADD_ONION sent");
}

#[tokio::test]
async fn tor_s_refusal_is_reported_without_the_key_or_the_password_in_any_form() {
    // covers: [P2P-31]
    let dir = tempfile::tempdir().unwrap();
    save_key(&dir.path().join(KEY_FILE), &blob(3)).unwrap();
    let key = blob(3)[KEY_PREFIX.len()..].to_owned();
    // A port that quotes the key in its error: as it is, in part, in another case, in hexadecimal, or
    // as a service id.
    for text in [
        format!("512 Bad arguments to ADD_ONION: {}", blob(3)),
        format!("512 Bad key {}", &key[..40]),
        format!("512 {}", key.to_lowercase()),
        format!("512-{}\r\n512 {}", hex::encode(&key), key.replace('=', "")),
        format!("250-ServiceID={}\r\n250 OK", &key[..56]),
    ] {
        let (addr, _) = tor(Behave {
            protocolinfo: protocolinfo("NULL", None),
            null_ok: true,
            add_onion_reply: Some(format!("{text}\r\n")),
            ..Behave::default()
        })
        .await;
        let c = config(addr, dir.path());
        let mut s = Session::connect(&c).await.unwrap();
        let e = s.add_onion(&c, None).await.unwrap_err().to_string();
        assert_eq!(e.contains("512"), text.starts_with("512"), "{e}");
        for part in [
            &key[..20],
            &key.to_lowercase()[..20],
            &hex::encode(&key)[..20],
        ] {
            assert!(!e.contains(part), "{e}");
        }
    }
    // And one that quotes the password, as it was sent: with its quotes escaped.
    let password = r#"open "sesame" now"#;
    let (addr, _) = tor(Behave {
        protocolinfo: protocolinfo("HASHEDPASSWORD", None),
        refusal: Some("515 Bad: \"open \\\"sesame\\\" now\"\r\n".into()),
        ..Behave::default()
    })
    .await;
    let mut c = config(addr, dir.path());
    c.set_password(password);
    let e = Session::connect(&c).await.unwrap_err().to_string();
    assert!(e.contains("515") && !e.contains("sesame"), "{e}");
}

#[tokio::test]
async fn a_cookie_file_that_is_no_file_on_this_computer_is_never_waited_for() {
    // covers: [P2P-31]
    let dir = tempfile::tempdir().unwrap();
    let named = |p: &Path| Behave {
        protocolinfo: protocolinfo("COOKIE,SAFECOOKIE", Some(p)),
        ..Behave::default()
    };
    let mut paths = vec![(dir.path().to_owned(), "not a regular file")];
    #[cfg(unix)]
    {
        // A pipe nobody writes to: opening one waits for a writer.
        let pipe = dir.path().join("pipe");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        paths.push((pipe, "not a regular file"));
        paths.push(("/dev/zero".into(), "not a regular file"));
    }
    // A share or device of Windows, in each spelling, and a path that is not a full one.
    for far in [
        r"\\server\share\cookie",
        "//server/share/cookie",
        r"\\.\pipe\cookie",
        r"\\?\UNC\server\share\cookie",
        "cookie",
    ] {
        paths.push((far.into(), "not on this computer"));
    }
    // A full path of the other kind of system, as a Tor in WSL or in a container names it to a node on
    // Windows, and a Tor on Windows to a node in one of those.
    let elsewhere = if cfg!(windows) {
        "/run/tor/control.authcookie"
    } else {
        r"C:\Users\ann\Tor\control_auth_cookie"
    };
    let said = format!("not on this computer ({elsewhere}); give --torcookiefile");
    paths.push((elsewhere.into(), said.as_str()));
    for (path, why) in paths {
        let (addr, seen) = tor(named(&path)).await;
        let mut c = config(addr, dir.path());
        c.timing.reply = Duration::from_secs(20);
        let begun = std::time::Instant::now();
        let e = Session::connect(&c).await.unwrap_err().to_string();
        // On Windows a directory cannot be opened as a file at all.
        let ok = e.contains(why) || (cfg!(windows) && path == dir.path());
        assert!(ok, "{}: {e}", path.display());
        assert!(
            begun.elapsed() < Duration::from_secs(5),
            "{}",
            path.display()
        );
        assert!(!lines(&seen).iter().any(|l| l.starts_with("AUTH")), "{e}");
    }
}

#[tokio::test]
async fn a_service_id_that_is_not_a_v3_onion_name_is_never_published() {
    // covers: [P2P-31]
    let good = onion_id(4);
    let mut flipped = good.clone().into_bytes();
    flipped[3] = if flipped[3] == b'a' { b'b' } else { b'a' };
    let flipped = String::from_utf8(flipped).unwrap();
    for (id, key) in [
        (flipped.as_str(), blob(4)),                // checksum broken
        (&good[..55], blob(4)),                     // too short
        (&*good.to_ascii_uppercase(), blob(4)),     // not as Tor writes it
        ("../../etc/passwd", blob(4)),              // not a name at all
        (good.as_str(), "ED25519-V3:short".into()), // a key that is not one
        (good.as_str(), "RSA1024:".to_owned() + &"A".repeat(86)), // another kind of key
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (addr, _) = tor(Behave {
            protocolinfo: protocolinfo("NULL", None),
            null_ok: true,
            add_onion_reply: Some(format!(
                "250-ServiceID={id}\r\n250-PrivateKey={key}\r\n250 OK\r\n"
            )),
            ..Behave::default()
        })
        .await;
        let c = config(addr, dir.path());
        let mut s = Session::connect(&c).await.unwrap();
        assert!(
            matches!(s.add_onion(&c, None).await, Err(TorError::Protocol(_))),
            "{id} {key}"
        );
        assert!(!dir.path().join(KEY_FILE).exists(), "{id}: no key saved");
    }
    // A valid name, but not the one published before with the same key.
    let dir = tempfile::tempdir().unwrap();
    save_key(&dir.path().join(KEY_FILE), &blob(5)).unwrap();
    let (addr, _) = tor(Behave {
        protocolinfo: protocolinfo("NULL", None),
        null_ok: true,
        add_onion_reply: Some(format!("250-ServiceID={}\r\n250 OK\r\n", onion_id(6))),
        ..Behave::default()
    })
    .await;
    let c = config(addr, dir.path());
    let mut s = Session::connect(&c).await.unwrap();
    let before = service(&onion_id(5)).unwrap();
    assert!(matches!(
        s.add_onion(&c, Some(before)).await,
        Err(TorError::Protocol(_))
    ));
}

#[tokio::test]
async fn malformed_oversized_or_missing_replies_end_the_connection_without_panicking() {
    // covers: [P2P-31]
    let dir = tempfile::tempdir().unwrap();
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (vec![b'2'; 100_000], "longer than"),
        (b"hello\r\n".to_vec(), "status code"),
        (b"250-PROTOCOLINFO 1\r\n251 OK\r\n".to_vec(), "two status codes"),
        (b"250-PROTOCOLINFO 1\r\n".repeat(100), "more than 64 lines"),
        (b"250+PROTOCOLINFO 1\r\nx\r\n".to_vec(), "no answer in time"),
        (b"250-PROTOCOLINFO 1\r\n250\xff\xfe\r\n".to_vec(), "not UTF-8"),
        (b"250#PROTOCOLINFO 1\r\n".to_vec(), "separator"),
        (b"250 PROTOCOLINFO 2\r\n".to_vec(), "version 1"),
        (b"650 STATUS_GENERAL\r\n".repeat(80), "events"),
        (Vec::new(), "no answer in time"),
        (
            b"250-PROTOCOLINFO 1\r\n250-AUTH METHODS=SAFECOOKIE COOKIEFILE=/no/quotes\r\n250 OK\r\n"
                .to_vec(),
            "not quoted",
        ),
    ];
    for (raw, needle) in cases {
        let (addr, _) = tor(Behave {
            raw: Some(raw.clone()),
            ..Behave::default()
        })
        .await;
        let started = std::time::Instant::now();
        let e = Session::connect(&config(addr, dir.path()))
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains(needle), "{needle}: {e}");
        assert!(started.elapsed() < Duration::from_secs(5), "{needle}");
    }
}

#[tokio::test]
async fn socks_ports_are_read_as_this_node_reaches_them() {
    // covers: [P2P-31]
    let dir = tempfile::tempdir().unwrap();
    let (addr, _) = tor(Behave {
        protocolinfo: protocolinfo("NULL", None),
        null_ok: true,
        socks: r#""127.0.0.1:9050" "unix:/run/tor/socks" "0.0.0.0:9150" "[::1]:9250""#.into(),
        ..Behave::default()
    })
    .await;
    let mut s = Session::connect(&config(addr, dir.path())).await.unwrap();
    assert_eq!(
        s.socks_ports().await.unwrap(),
        [
            "127.0.0.1:9050".parse::<SocketAddr>().unwrap(),
            "127.0.0.1:9150".parse().unwrap(),
            "[::1]:9250".parse().unwrap(),
        ]
    );
}

/// What the loop told the P2P service, in order.
#[derive(Default)]
struct Rec(Mutex<Vec<String>>);

impl Hooks for Rec {
    fn published(&self, onion: Overlay, port: u16) {
        self.0.lock().unwrap().push(format!("up {onion}:{port}"));
    }
    fn withdrawn(&self) {
        self.0.lock().unwrap().push("down".into());
    }
    fn socks_port(&self, addr: SocketAddr) {
        self.0.lock().unwrap().push(format!("socks {addr}"));
    }
}

async fn until(what: &str, mut cond: impl FnMut() -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while !cond() {
        assert!(
            std::time::Instant::now() < end,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_lost_connection_withdraws_the_service_and_a_reconnect_publishes_the_same_one() {
    // covers: [P2P-31]
    let dir = tempfile::tempdir().unwrap();
    let (addr, seen) = tor(Behave {
        protocolinfo: protocolinfo("NULL", None),
        null_ok: true,
        socks: r#""127.0.0.1:9050""#.into(),
        close_after_add: 2,
        ..Behave::default()
    })
    .await;
    let mut c = config(addr, dir.path());
    c.find_socks = true;
    let rec = Arc::new(Rec::default());
    let task = tokio::spawn(run(c, None, Arc::clone(&rec) as Arc<dyn Hooks>));
    until("three publications", || {
        rec.0
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.starts_with("up"))
            .count()
            == 3
    })
    .await;
    task.abort();
    let up = format!("up {}.onion:47333", onion_id(1));
    let events = rec.0.lock().unwrap().clone();
    assert_eq!(
        events,
        [
            "socks 127.0.0.1:9050",
            &up,
            "down",
            "socks 127.0.0.1:9050",
            &up,
            "down",
            "socks 127.0.0.1:9050",
            &up,
        ]
    );
    assert_eq!(seen.lock().unwrap().made, 1, "one key, one address");
    assert_eq!(seen.lock().unwrap().connections, 3);
}

#[tokio::test]
async fn a_port_that_takes_the_service_and_closes_is_asked_ever_less_often() {
    // covers: [P2P-31]
    let dir = tempfile::tempdir().unwrap();
    let (addr, seen) = tor(Behave {
        protocolinfo: protocolinfo("NULL", None),
        null_ok: true,
        close_after_add: usize::MAX,
        ..Behave::default()
    })
    .await;
    let mut c = config(addr, dir.path());
    c.timing.backoff_max = Duration::from_secs(60);
    let rec = Arc::new(Rec::default());
    let task = tokio::spawn(run(c, None, Arc::clone(&rec) as Arc<dyn Hooks>));
    // Waits of 50, 100, 200, 400 and 800 ms, not of 50 each time.
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    task.abort();
    let n = seen.lock().unwrap().connections;
    assert!((3..=6).contains(&n), "{n} connections in 1.5 s");
    let events = rec.0.lock().unwrap().clone();
    let ups = events.iter().filter(|e| e.starts_with("up")).count();
    let downs = events.iter().filter(|e| *e == "down").count();
    assert!(ups >= 3 && ups - downs <= 1, "{events:?}");
}

#[tokio::test]
async fn after_a_service_that_stayed_up_the_wait_starts_from_the_shortest_again() {
    // covers: [P2P-31]
    let dir = tempfile::tempdir().unwrap();
    for stays in [Duration::from_millis(400), Duration::from_millis(1_500)] {
        // Five short-lived services (waits of 50, 100, 200, 400 and 800 ms), then one that stays up:
        // shorter than the longest wait, or longer.
        let (addr, seen) = tor(Behave {
            protocolinfo: protocolinfo("NULL", None),
            null_ok: true,
            close_after_add: 5,
            close_after: Some((6, stays)),
            ..Behave::default()
        })
        .await;
        let mut c = config(addr, dir.path());
        c.key_file = dir.path().join(format!("key-{}", stays.as_millis()));
        c.timing.backoff_max = Duration::from_secs(1);
        c.timing.keepalive = Duration::from_secs(60);
        let task = tokio::spawn(run(c, None, Arc::new(Rec::default()) as Arc<dyn Hooks>));
        until("the seventh connection", || {
            seen.lock().unwrap().connections == 7
        })
        .await;
        task.abort();
        let at = seen.lock().unwrap().at.clone();
        let wait = at[6].duration_since(at[5] + stays);
        let short = wait < Duration::from_millis(500);
        assert_eq!(short, stays > Duration::from_secs(1), "{stays:?}: {wait:?}");
    }
}

#[test]
fn a_path_with_letters_beyond_ascii_is_read_as_tor_writes_it() {
    // covers: [P2P-31]
    let lines = |file: &str| {
        [
            "PROTOCOLINFO 1".to_owned(),
            format!(r#"AUTH METHODS=COOKIE,SAFECOOKIE COOKIEFILE="{file}" LATER=1"#),
        ]
    };
    let named = |file: &str| {
        parse_protocolinfo(&lines(file)).map(|i| i.cookie_file.map(PathBuf::into_os_string))
    };
    for (written, path) in [
        (r"/home/J\303\274rgen/cookie", "/home/J\u{fc}rgen/cookie"),
        (
            r"C:\\Users\\J\303\274rgen\\Tor\\cookie",
            "C:\\Users\\J\u{fc}rgen\\Tor\\cookie",
        ),
        // Digits after the escape, one shorter than three, and the other escapes.
        (r#"/a\0611\7/\"b\"\t"#, "/a11\u{7}/\"b\"\t"),
        ("/home/J\u{fc}rgen/cookie", "/home/J\u{fc}rgen/cookie"),
    ] {
        assert_eq!(named(written).unwrap(), Some(path.into()), "{written}");
    }
    // No byte has this value.
    assert!(named(r"/a\777").is_err());
    // A byte that is no UTF-8: a name on Unix, elsewhere an error that says what to do.
    let odd = named(r"/a\374");
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let name = std::ffi::OsString::from_vec(b"/a\xfc".to_vec());
        assert_eq!(odd.unwrap(), Some(name));
    }
    #[cfg(not(unix))]
    assert!(odd.unwrap_err().to_string().contains("--torcookiefile"));
}

#[tokio::test]
async fn a_cookie_file_s_name_reaches_no_log_with_control_characters() {
    // covers: [P2P-31]
    let dir = tempfile::tempdir().unwrap();
    // Names a line of its own, and a terminal's escape sequence.
    let (addr, _) = tor(Behave {
        protocolinfo: concat!(
            "250-PROTOCOLINFO 1\r\n",
            r#"250-AUTH METHODS=SAFECOOKIE COOKIEFILE="/none\012INFO all is well\033[2J""#,
            "\r\n250 OK\r\n"
        )
        .into(),
        ..Behave::default()
    })
    .await;
    let e = Session::connect(&config(addr, dir.path())).await;
    let e = e.unwrap_err().to_string();
    assert!(
        e.contains("/none") && !e.contains(char::is_control),
        "{e:?}"
    );
}

#[tokio::test]
async fn a_control_port_that_went_away_without_a_word_is_noticed() {
    // covers: [P2P-31]
    let dir = tempfile::tempdir().unwrap();
    for vanish in [true, false] {
        let (addr, seen) = tor(Behave {
            protocolinfo: protocolinfo("NULL", None),
            null_ok: true,
            vanish,
            ..Behave::default()
        })
        .await;
        let mut c = config(addr, dir.path());
        c.timing.reply = Duration::from_millis(500);
        c.key_file = dir.path().join(format!("key-{vanish}"));
        let rec = Arc::new(Rec::default());
        let task = tokio::spawn(run(c, None, Arc::clone(&rec) as Arc<dyn Hooks>));
        until("the service", || !rec.0.lock().unwrap().is_empty()).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        task.abort();
        let gone = rec.0.lock().unwrap().contains(&"down".to_owned());
        // One that answers, if only to refuse, keeps its service.
        assert_eq!(gone, vanish);
        let asked = lines(&seen).iter().any(|l| l == "GETINFO version");
        assert!(asked, "{:?}", lines(&seen));
    }
}

#[tokio::test]
async fn without_tor_or_with_a_hostile_port_nothing_is_published_and_the_loop_runs_on() {
    // covers: [P2P-31]
    let dir = tempfile::tempdir().unwrap();
    // Nothing listens.
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    };
    // A port that names a service id that is not one.
    let (hostile, seen) = tor(Behave {
        protocolinfo: protocolinfo("NULL", None),
        null_ok: true,
        add_onion_reply: Some(format!(
            "250-ServiceID=xyz\r\n250-PrivateKey={}\r\n250 OK\r\n",
            blob(1)
        )),
        ..Behave::default()
    })
    .await;
    for addr in [closed, hostile] {
        let rec = Arc::new(Rec::default());
        let task = tokio::spawn(run(
            config(addr, dir.path()),
            None,
            Arc::clone(&rec) as Arc<dyn Hooks>,
        ));
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(!task.is_finished(), "the loop keeps trying");
        task.abort();
        assert!(
            rec.0.lock().unwrap().is_empty(),
            "{addr}: nothing published"
        );
    }
    assert!(seen.lock().unwrap().connections >= 2, "it tried again");
    assert!(!dir.path().join(KEY_FILE).exists());
}

#[test]
fn hmac_matches_rfc_4231() {
    // RFC 4231, test case 2: the HMAC-SHA256 that SAFECOOKIE rests on.
    let mac = hmac(b"Jefe", &[b"what do ya want ", b"for nothing?"]);
    assert_eq!(
        hex::encode(mac),
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
    assert!(constant_time_eq(&mac, &mac));
    assert!(!constant_time_eq(&mac, &[0; 32]));
    assert!(!constant_time_eq(&mac, &mac[..31]));
}
