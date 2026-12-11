//! Segment router: `:param`, trailing `*name`, literal beats param beats wildcard.

pub(crate) enum Seg {
    Lit(String),
    Param(String),
    Wild(String),
}

pub(crate) fn parse_pattern(pattern: &str) -> Vec<Seg> {
    assert!(pattern.starts_with('/'), "graft: route pattern {pattern:?} must start with /");
    let parts = split_path(pattern);
    let mut segs = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        if let Some(name) = p.strip_prefix(':') {
            assert!(!name.is_empty(), "graft: route {pattern:?} has an unnamed :param");
            segs.push(Seg::Param(name.to_string()));
        } else if let Some(name) = p.strip_prefix('*') {
            assert!(i == parts.len() - 1, "graft: route {pattern:?}: * must be the last segment");
            segs.push(Seg::Wild(if name.is_empty() { "*".into() } else { name.to_string() }));
        } else {
            segs.push(Seg::Lit(p.to_string()));
        }
    }
    segs
}

/// Splits on `/`, ignoring the leading slash and one trailing slash.
pub(crate) fn split_path(path: &str) -> Vec<&str> {
    let trimmed = path.strip_prefix('/').unwrap_or(path);
    let trimmed = trimmed.strip_suffix('/').unwrap_or(trimmed);
    if trimmed.is_empty() {
        Vec::new()
    } else {
        trimmed.split('/').collect()
    }
}

/// `Some((params, score))` when the path matches; a higher score is more specific.
pub(crate) fn match_segs(segs: &[Seg], parts: &[&str]) -> Option<(Vec<(String, String)>, Vec<u8>)> {
    let mut params = Vec::new();
    let mut score = Vec::new();
    for (i, seg) in segs.iter().enumerate() {
        match seg {
            Seg::Lit(l) => {
                if parts.get(i) != Some(&l.as_str()) {
                    return None;
                }
                score.push(2);
            }
            Seg::Param(name) => {
                let p = parts.get(i)?;
                params.push((name.clone(), percent_decode(p, false)));
                score.push(1);
            }
            Seg::Wild(name) => {
                if parts.len() <= i {
                    return None;
                }
                let rest: Vec<String> = parts[i..].iter().map(|p| percent_decode(p, false)).collect();
                params.push((name.clone(), rest.join("/")));
                score.push(0);
                return Some((params, score));
            }
        }
    }
    if parts.len() != segs.len() {
        return None;
    }
    Some((params, score))
}

/// Decodes `%XX`; with `plus_is_space` also `+` (query strings).
pub(crate) fn percent_decode(s: &str, plus_is_space: bool) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() && hex(b[i + 1]).is_some() && hex(b[i + 2]).is_some() => {
                out.push(hex(b[i + 1]).unwrap() * 16 + hex(b[i + 2]).unwrap());
                i += 3;
            }
            b'+' if plus_is_space => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

/// Percent-encodes everything except unreserved characters.
pub(crate) fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for &c in s.as_bytes() {
        if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.' | b'~') {
            out.push(c as char);
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out
}
