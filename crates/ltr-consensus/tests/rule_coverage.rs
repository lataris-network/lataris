//! Every consensus rule defined in docs/SPEC.md (written `**[RULE-N]**`) must be named by at least one
//! test comment that starts with `covers:` followed by the bracketed rule ids, under `crates/` or
//! `bins/` (the same places scripts/trace.py reads). A withdrawn rule (written `[RULE-N] *Withdrawn*`)
//! is defined no more, and no test may claim to cover it.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::path::Path;

fn rule_ids(text: &str, opener: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut rest = text;
    while let Some(i) = rest.find(opener) {
        rest = &rest[i + opener.len()..];
        if let Some(end) = rest.find(']') {
            let id = &rest[..end];
            if !id.is_empty()
                && id
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '-')
            {
                out.insert(id.to_owned());
            }
        }
    }
    out
}

fn walk(dir: &Path, out: &mut String) {
    for entry in std::fs::read_dir(dir).expect("read dir") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            walk(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            for line in std::fs::read_to_string(&path).expect("read").lines() {
                if let Some(i) = line.find("// covers:") {
                    out.push_str(&line[i..]);
                    out.push('\n');
                }
            }
        }
    }
}

#[test]
fn every_spec_rule_has_a_test() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let spec = std::fs::read_to_string(root.join("docs/SPEC.md")).expect("SPEC.md");
    let defined = rule_ids(&spec, "**[");
    assert!(defined.len() > 40, "parsed only {} rules", defined.len());

    let mut covers = String::new();
    walk(&root.join("crates"), &mut covers);
    walk(&root.join("bins"), &mut covers);
    let covered = rule_ids(&covers, "[");

    let missing: Vec<_> = defined.difference(&covered).collect();
    assert!(
        missing.is_empty(),
        "rules without a `// covers:` test: {missing:?}"
    );
    // `[RULE-N] *Withdrawn*`: the id right before the word, not the ids that replace it later on the line.
    let withdrawn: BTreeSet<String> = spec
        .lines()
        .filter_map(|l| l.find("] *Withdrawn*").map(|end| &l[..end]))
        .filter_map(|head| head.rfind('[').map(|start| head[start + 1..].to_owned()))
        .collect();
    assert!(withdrawn.contains("BLK-1"), "ADR 0022 withdrew [BLK-1]");
    let stale: Vec<_> = covered.intersection(&withdrawn).collect();
    assert!(
        stale.is_empty(),
        "tests claim to cover withdrawn rules: {stale:?}"
    );
    let unknown: Vec<_> = covered.difference(&defined).collect();
    assert!(
        unknown.is_empty(),
        "tests cover rules that SPEC.md doesn't define: {unknown:?}"
    );
}
