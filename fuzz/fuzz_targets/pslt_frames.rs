//! The animated-QR transport of a PSLT (`LTRP/<seq>/<total>/<checksum>/<base32>` frames), from
//! frames scanned off a screen: any text, in any order, with copies, from any other PSLT.
//!
//! The first byte selects the mode:
//! 0. the rest is text, one frame per line, fed to a `FrameCollector`;
//! 1. the rest is a PSLT-sized byte string, framed by `encode_frames`, then shuffled, duplicated,
//!    cut and corrupted according to a program read from the input;
//! 2. one payload repeated under every frame number: the transport cap on memory must hold.
//!
//! Properties, in every mode: no panic; a collector never keeps more than `MAX_TRANSPORT_BYTES`;
//! `finish` returns bytes only when their checksum is the one every accepted frame names, and a
//! PSLT only when those bytes are its canonical encoding.
#![no_main]
use libfuzzer_sys::fuzz_target;
use ltr_primitives::encode::{Encode, decode};
use ltr_wallet::Pslt;
use ltr_wallet::frames::{
    Added, Frame, FrameCollector, MAX_FRAME_BYTES, MAX_FRAMES, MAX_TRANSPORT_BYTES, base32_decode,
    base32_encode, checksum, decode_frames, encode_frames, pslt_from_frames,
};

/// Feed `lines` to a collector and check everything it promises. Returns the finished bytes.
fn drive(lines: &[String]) -> Option<Vec<u8>> {
    let mut c = FrameCollector::new();
    let mut accepted = 0usize;
    let mut first: Option<Frame> = None;
    for l in lines {
        let parsed = Frame::parse(l);
        let before = c.progress();
        match c.add(l) {
            Ok(Added::New) => {
                let f = parsed.expect("an accepted frame parses");
                accepted += f.payload.len();
                assert!(
                    accepted <= MAX_TRANSPORT_BYTES,
                    "collector holds {accepted} bytes"
                );
                assert!(f.seq >= 1 && f.seq <= f.total && f.total <= MAX_FRAMES);
                assert!(!f.payload.is_empty() && f.payload.len() <= MAX_FRAME_BYTES);
                if let Some(first) = &first {
                    assert_eq!(
                        (first.total, first.checksum),
                        (f.total, f.checksum),
                        "mixed PSLTs"
                    );
                }
                first.get_or_insert(f);
                assert_eq!(c.progress().0, before.0 + 1);
            }
            Ok(Added::Duplicate) => assert_eq!(c.progress(), before, "a copy changed the progress"),
            Err(_) => assert_eq!(c.progress(), before, "a refused frame changed the progress"),
        }
    }
    let (have, total) = c.progress();
    assert!(total.is_none_or(|t| have <= t));
    assert_eq!(c.is_complete(), total == Some(have) && have > 0);
    assert_eq!(c.missing().len(), total.map_or(0, |t| t - have));
    let done = c.finish();
    let again = decode_frames(lines.iter().map(String::as_str));
    match &done {
        Ok(bytes) => {
            let f = first.as_ref().expect("finished without a frame");
            assert!(c.is_complete());
            assert_eq!(
                checksum(bytes),
                f.checksum,
                "bytes whose checksum is not the claimed one"
            );
            assert!(bytes.len() <= MAX_TRANSPORT_BYTES);
            assert!(bytes.len() >= f.total, "fewer bytes than frames");
            // The one-call decoder stops at the first refused frame, so it may refuse where the
            // collector skipped one; when it accepts, it agrees.
            if let Ok(b) = &again {
                assert_eq!(b, bytes);
            }
            // A PSLT only when the bytes are its canonical encoding.
            if let Ok(p) = pslt_from_frames(lines.iter().map(String::as_str)) {
                assert_eq!(&p.encode(), bytes, "a PSLT that is not the framed bytes");
                assert_eq!(checksum(&p.encode()), f.checksum);
            }
        }
        Err(_) => assert!(
            again.is_err() || !c.is_complete(),
            "complete but unreadable"
        ),
    }
    done.ok()
}

fn lines_of(text: &str) -> Vec<String> {
    text.lines().take(10_000).map(str::to_owned).collect()
}

fuzz_target!(|data: &[u8]| {
    let Some((mode, rest)) = ltr_fuzz::select(data) else {
        return;
    };
    match mode % 3 {
        0 => {
            let text = String::from_utf8_lossy(rest);
            let lines = lines_of(&text);
            for l in &lines {
                let _ = Frame::parse(l);
                // base32: what decodes encodes back to the same text (canonical, no stray bits).
                if let Some(p) = l.rsplit('/').next()
                    && let Ok(b) = base32_decode(p)
                {
                    assert_eq!(base32_encode(&b), p);
                }
            }
            drive(&lines);
        }
        1 => {
            let mut r = ltr_fuzz::Bytes::new(rest);
            let frame_bytes = 1 + usize::from(r.u16()) % MAX_FRAME_BYTES;
            let program = r.u64();
            let payload = r.rest();
            // Half the time, a real PSLT when the bytes are one (they usually are not).
            let Ok(frames) = encode_frames(payload, frame_bytes) else {
                assert!(payload.is_empty() || payload.len().div_ceil(frame_bytes) > MAX_FRAMES);
                return;
            };
            assert_eq!(frames.len(), payload.len().div_ceil(frame_bytes));
            // Intact, in the order sent and in the reverse order with copies: the same bytes.
            assert_eq!(drive(&frames).as_deref(), Some(payload));
            let mut shuffled: Vec<String> = frames.iter().rev().cloned().collect();
            let n = shuffled.len();
            shuffled.extend(frames.iter().step_by(1 + (program % 4) as usize).cloned());
            shuffled.rotate_left((program >> 8) as usize % n.max(1));
            assert_eq!(drive(&shuffled).as_deref(), Some(payload));
            if let Ok(p) = decode::<Pslt>(payload) {
                // The binary is a PSLT: the frame path returns that PSLT.
                let got =
                    pslt_from_frames(frames.iter().map(String::as_str)).expect("a PSLT in frames");
                assert_eq!(got.encode(), p.encode());
            }
            // Damage: one of the frames loses a frame, changes a character, swaps its payload
            // with a frame of the same PSLT, or is replaced by another PSLT's frame.
            let mut bad = frames.clone();
            let at = (program >> 16) as usize % n;
            match (program >> 32) % 5 {
                0 => {
                    bad.remove(at);
                    if let Some(b) = drive(&bad) {
                        // Only possible when the frame was a copy of nothing: never.
                        panic!("finished with a frame missing: {} bytes", b.len());
                    }
                }
                1 => {
                    let mut chars: Vec<char> = bad[at].chars().collect();
                    let i = (program >> 40) as usize % chars.len();
                    chars[i] = char::from(b"A2/Z7 0"[(program >> 56) as usize % 7]);
                    bad[at] = chars.into_iter().collect();
                    if let Some(b) = drive(&bad) {
                        // A changed frame can only be accepted when the PSLT is still intact
                        // (the change fell on a whitespace or was a no-op) or fills the same
                        // checksum: both mean the original bytes.
                        assert_eq!(checksum(&b), checksum(payload));
                    }
                }
                2 => {
                    let j = (program >> 40) as usize % n;
                    if let (Some(a), Some(b)) = (bad[at].rsplit_once('/'), bad[j].rsplit_once('/'))
                    {
                        let swapped = format!("{}/{}", a.0, b.1);
                        bad[at] = swapped;
                        if let Some(b) = drive(&bad) {
                            assert_eq!(checksum(&b), checksum(payload));
                        }
                    }
                }
                3 => {
                    // Frames of a PSLT that differs by one byte.
                    let mut other = payload.to_vec();
                    let k = (program >> 40) as usize % other.len();
                    other[k] ^= 1 << ((program >> 56) % 8);
                    if let Ok(of) = encode_frames(&other, frame_bytes) {
                        let m = at.min(of.len() - 1);
                        bad[at] = of[m].clone();
                        if let Some(b) = drive(&bad) {
                            // Every accepted frame must name one checksum; the mix is refused.
                            assert!(b == payload || b == other, "bytes from neither PSLT");
                            assert!(b.as_slice() == payload || checksum(&b) == checksum(&other));
                        }
                    }
                }
                _ => {
                    // An added frame that claims another frame count.
                    if let Some(rest) = frames[at].splitn(4, '/').nth(3) {
                        let extra = format!("LTRP/1/{}/{rest}", n + 1);
                        bad.push(extra);
                        if let Some(b) = drive(&bad) {
                            assert_eq!(checksum(&b), checksum(payload));
                        }
                    }
                }
            }
        }
        _ => {
            let mut r = ltr_fuzz::Bytes::new(rest);
            let total = 1 + usize::from(r.u16()) % MAX_FRAMES;
            let size = 1 + usize::from(r.u16()) % MAX_FRAME_BYTES;
            let seed = r.rest();
            let mut chunk: Vec<u8> = seed.iter().copied().cycle().take(size).collect();
            if seed.is_empty() {
                chunk = vec![0; size];
            }
            let sum = checksum(&chunk);
            let sumtext: String = sum.iter().map(|b| format!("{b:02X}")).collect();
            let payload = base32_encode(&chunk);
            // The same payload under every frame number: the sum cannot match (nothing frames
            // that data), and past MAX_TRANSPORT_BYTES the collector must refuse, not grow.
            let lines: Vec<String> = (1..=total)
                .map(|i| format!("LTRP/{i}/{total}/{sumtext}/{payload}"))
                .collect();
            let mut c = FrameCollector::new();
            let mut kept = 0usize;
            for l in &lines {
                if matches!(c.add(l), Ok(Added::New)) {
                    kept += size;
                }
            }
            assert!(kept <= MAX_TRANSPORT_BYTES, "{kept} bytes kept");
            assert_eq!(kept / size, c.progress().0);
            if total * size > MAX_TRANSPORT_BYTES {
                assert!(
                    c.finish().is_err(),
                    "a PSLT over the transport cap finished"
                );
            }
        }
    }
});
