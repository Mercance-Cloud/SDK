use cors::{Input, Policy, Rule, Verdict};

fn rule(origins: &[&str]) -> Rule {
    Rule { origins: origins.iter().map(|s| s.to_string()).collect(), ..Rule::default() }
}

fn input<'a>(method: &'a str, path: &'a str, origin: Option<&'a str>) -> Input<'a> {
    Input { method, path, host: "api.example.com", origin, request_method: None, request_headers: None }
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

fn allow(v: Verdict) -> Vec<(String, String)> {
    match v {
        Verdict::Allow { headers } => headers,
        other => panic!("expected Allow, got {other:?}"),
    }
}

#[test]
fn a_request_without_an_origin_is_not_cors() {
    let p = Policy::new(Some(rule(&["https://app.example.com"])), vec![]).unwrap();
    assert_eq!(p.check(&input("GET", "/x", None)), Verdict::NotCors);
}

#[test]
fn the_same_origin_is_not_cors() {
    let p = Policy::new(Some(rule(&["https://app.example.com"])), vec![]).unwrap();
    assert_eq!(p.check(&input("GET", "/x", Some("https://api.example.com"))), Verdict::NotCors);
    assert_eq!(p.check(&input("GET", "/x", Some("http://API.example.com"))), Verdict::NotCors, "host compare ignores case and scheme");
}

#[test]
fn a_listed_origin_is_allowed_and_echoed_with_vary() {
    let p = Policy::new(Some(rule(&["https://app.example.com"])), vec![]).unwrap();
    let h = allow(p.check(&input("GET", "/x", Some("https://app.example.com"))));
    assert_eq!(header(&h, "Access-Control-Allow-Origin"), Some("https://app.example.com"));
    assert_eq!(header(&h, "Vary"), Some("Origin"));
    assert_eq!(header(&h, "Access-Control-Allow-Credentials"), None);
}

#[test]
fn an_unlisted_origin_is_rejected_and_never_reflected() {
    let p = Policy::new(Some(rule(&["https://app.example.com"])), vec![]).unwrap();
    match p.check(&input("GET", "/x", Some("https://evil.example.org"))) {
        Verdict::Reject(reason) => assert!(reason.contains("origin"), "{reason}"),
        other => panic!("{other:?}"),
    }
    // A suffix or prefix of a listed origin is a different origin.
    for o in ["https://app.example.com.evil.org", "https://xapp.example.com", "http://app.example.com", "https://app.example.com:8443"] {
        assert!(matches!(p.check(&input("GET", "/x", Some(o))), Verdict::Reject(_)), "{o}");
    }
}

#[test]
fn a_wildcard_subdomain_matches_subdomains_only() {
    let p = Policy::new(Some(rule(&["https://*.example.com"])), vec![]).unwrap();
    for ok in ["https://app.example.com", "https://a.b.example.com"] {
        assert!(matches!(p.check(&input("GET", "/x", Some(ok))), Verdict::Allow { .. }), "{ok}");
    }
    for bad in ["https://example.com", "https://evilexample.com", "http://app.example.com", "https://app.example.com.evil.org", "https://.example.com"] {
        assert!(matches!(p.check(&input("GET", "/x", Some(bad))), Verdict::Reject(_)), "{bad}");
    }
}

#[test]
fn a_star_origin_answers_star_and_cannot_have_credentials() {
    let p = Policy::new(Some(rule(&["*"])), vec![]).unwrap();
    let h = allow(p.check(&input("GET", "/x", Some("https://anyone.test"))));
    assert_eq!(header(&h, "Access-Control-Allow-Origin"), Some("*"));
    let mut bad = rule(&["*"]);
    bad.credentials = true;
    assert!(Policy::new(Some(bad), vec![]).unwrap_err().contains("credentials"));
}

#[test]
fn credentials_are_announced_only_when_the_rule_has_them() {
    let mut r = rule(&["https://app.example.com"]);
    r.credentials = true;
    r.expose = vec!["x-total".into()];
    let p = Policy::new(Some(r), vec![]).unwrap();
    let h = allow(p.check(&input("GET", "/x", Some("https://app.example.com"))));
    assert_eq!(header(&h, "Access-Control-Allow-Credentials"), Some("true"));
    assert_eq!(header(&h, "Access-Control-Expose-Headers"), Some("x-total"));
}

#[test]
fn the_null_origin_is_allowed_only_when_listed() {
    let p = Policy::new(Some(rule(&["https://app.example.com"])), vec![]).unwrap();
    assert!(matches!(p.check(&input("GET", "/x", Some("null"))), Verdict::Reject(_)));
    let p = Policy::new(Some(rule(&["null"])), vec![]).unwrap();
    assert!(matches!(p.check(&input("GET", "/x", Some("null"))), Verdict::Allow { .. }));
    // `*` does not cover it for credentialed use, and for plain use it answers `*`.
}

#[test]
fn a_request_method_outside_the_rule_is_rejected() {
    let mut r = rule(&["https://app.example.com"]);
    r.methods = vec!["GET".into()];
    let p = Policy::new(Some(r), vec![]).unwrap();
    assert!(matches!(p.check(&input("GET", "/x", Some("https://app.example.com"))), Verdict::Allow { .. }));
    match p.check(&input("DELETE", "/x", Some("https://app.example.com"))) {
        Verdict::Reject(reason) => assert!(reason.contains("method"), "{reason}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_rule_without_methods_allows_get_head_and_post() {
    let p = Policy::new(Some(rule(&["https://app.example.com"])), vec![]).unwrap();
    for m in ["GET", "HEAD", "POST"] {
        assert!(matches!(p.check(&input(m, "/x", Some("https://app.example.com"))), Verdict::Allow { .. }), "{m}");
    }
    assert!(matches!(p.check(&input("PUT", "/x", Some("https://app.example.com"))), Verdict::Reject(_)));
}

#[test]
fn a_preflight_is_answered_by_the_policy_without_the_application() {
    let mut r = rule(&["https://app.example.com"]);
    r.methods = vec!["GET".into(), "PUT".into()];
    r.headers = vec!["content-type".into(), "x-token".into()];
    r.max_age = Some(600);
    let p = Policy::new(Some(r), vec![]).unwrap();
    let mut i = input("OPTIONS", "/x", Some("https://app.example.com"));
    i.request_method = Some("PUT");
    i.request_headers = Some("Content-Type, X-Token");
    match p.check(&i) {
        Verdict::Preflight { status, headers } => {
            assert_eq!(status, 204);
            assert_eq!(header(&headers, "Access-Control-Allow-Origin"), Some("https://app.example.com"));
            assert_eq!(header(&headers, "Access-Control-Allow-Methods"), Some("GET, PUT"));
            assert_eq!(header(&headers, "Access-Control-Allow-Headers"), Some("Content-Type, X-Token"));
            assert_eq!(header(&headers, "Access-Control-Max-Age"), Some("600"));
            assert!(header(&headers, "Vary").unwrap().contains("Access-Control-Request-Headers"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_preflight_asking_for_what_the_rule_does_not_allow_is_rejected() {
    let mut r = rule(&["https://app.example.com"]);
    r.methods = vec!["GET".into()];
    r.headers = vec!["content-type".into()];
    let p = Policy::new(Some(r), vec![]).unwrap();
    let mut i = input("OPTIONS", "/x", Some("https://app.example.com"));
    i.request_method = Some("DELETE");
    assert!(matches!(p.check(&i), Verdict::Reject(_)), "method");
    i.request_method = Some("GET");
    i.request_headers = Some("content-type, authorization");
    match p.check(&i) {
        Verdict::Reject(reason) => assert!(reason.contains("header"), "{reason}"),
        other => panic!("{other:?}"),
    }
    let mut i = input("OPTIONS", "/x", Some("https://evil.example.org"));
    i.request_method = Some("GET");
    assert!(matches!(p.check(&i), Verdict::Reject(_)), "origin");
}

#[test]
fn an_options_request_without_the_preflight_header_is_an_ordinary_request() {
    let mut r = rule(&["https://app.example.com"]);
    r.methods = vec!["OPTIONS".into()];
    let p = Policy::new(Some(r), vec![]).unwrap();
    assert!(matches!(p.check(&input("OPTIONS", "/x", Some("https://app.example.com"))), Verdict::Allow { .. }));
}

#[test]
fn a_path_rule_beats_the_default_and_the_exact_path_beats_the_longest_prefix() {
    let p = Policy::new(
        Some(rule(&["https://app.example.com"])),
        vec![
            ("/public/*".into(), rule(&["*"])),
            ("/public/private/*".into(), rule(&["https://admin.example.com"])),
            ("/public/exact".into(), rule(&["https://exact.example.com"])),
        ],
    )
    .unwrap();
    let ask = |path: &str, origin: &str| p.check(&input("GET", path, Some(origin)));
    assert!(matches!(ask("/api", "https://app.example.com"), Verdict::Allow { .. }), "default");
    assert!(matches!(ask("/api", "https://other.test"), Verdict::Reject(_)));
    assert!(matches!(ask("/public/a", "https://other.test"), Verdict::Allow { .. }), "prefix rule");
    assert!(matches!(ask("/public/private/x", "https://other.test"), Verdict::Reject(_)), "the longer prefix wins");
    assert!(matches!(ask("/public/private/x", "https://admin.example.com"), Verdict::Allow { .. }));
    assert!(matches!(ask("/public/exact", "https://exact.example.com"), Verdict::Allow { .. }), "exact wins");
    assert!(matches!(ask("/public/exact", "https://other.test"), Verdict::Reject(_)));
}

#[test]
fn with_a_policy_but_no_rule_for_the_path_a_cross_origin_request_is_rejected() {
    let p = Policy::new(None, vec![("/public/*".into(), rule(&["*"]))]).unwrap();
    match p.check(&input("GET", "/private", Some("https://app.example.com"))) {
        Verdict::Reject(reason) => assert!(reason.contains("no cors rule"), "{reason}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(p.check(&input("GET", "/private", None)), Verdict::NotCors);
}

#[test]
fn bad_rules_are_refused_with_the_reason() {
    let bad = |r: Rule| Policy::new(Some(r), vec![]).unwrap_err();
    assert!(bad(Rule::default()).contains("origin"), "no origins");
    for o in ["app.example.com", "ftp://x.test", "https://x.test/path", "https://x.test?q", "https://a b.test", "https://*", "https://*.", "https://x.*.test", "https://x.test\r\nSet-Cookie: a=b", ""] {
        assert!(bad(rule(&[o])).contains("origin"), "{o:?}");
    }
    let mut r = rule(&["https://a.test"]);
    r.methods = vec!["GET\r\nX: y".into()];
    assert!(bad(r).contains("method"));
    let mut r = rule(&["https://a.test"]);
    r.headers = vec!["bad header".into()];
    assert!(bad(r).contains("header"));
    let mut r = rule(&["https://a.test"]);
    r.max_age = Some(10_000_000);
    assert!(bad(r).contains("max_age"));
    let many: Vec<String> = (0..40).map(|i| format!("https://h{i}.test")).collect();
    let r = Rule { origins: many, ..Rule::default() };
    assert!(bad(r).contains("at most"));
    assert!(Policy::new(None, vec![("no-slash".into(), rule(&["*"]))]).unwrap_err().contains("path"));
    assert!(Policy::new(None, vec![("/a b".into(), rule(&["*"]))]).unwrap_err().contains("path"));
    assert!(Policy::new(None, vec![("/a/*".into(), rule(&["*"])), ("/a/*".into(), rule(&["*"]))]).unwrap_err().contains("twice"));
}

#[test]
fn the_policy_round_trips_through_its_config_lines() {
    let mut r = rule(&["https://app.example.com", "https://*.example.com"]);
    r.methods = vec!["GET".into(), "POST".into()];
    r.headers = vec!["content-type".into()];
    r.expose = vec!["x-total".into()];
    r.credentials = true;
    r.max_age = Some(600);
    let p = Policy::new(Some(r), vec![("/public/*".into(), rule(&["*"]))]).unwrap();
    let lines = p.to_lines();
    assert_eq!(lines.len(), 2);
    assert!(lines.iter().all(|l| l.starts_with("cors ") && !l.contains('\n') && !l.contains('\r')), "{lines:?}");
    assert_eq!(Policy::from_lines(&lines).unwrap(), p);
}

#[test]
fn a_config_line_that_is_not_a_valid_rule_is_refused() {
    for line in ["cors", "cors default", "cors default origins=", "cors default bogus=1", "cors default origins=https://a.test credentials=maybe", "cors /x origins=* credentials=1", "cors default origins=https://a.test max_age=x"] {
        assert!(Policy::from_lines(&[line.to_string()]).is_err(), "{line:?}");
    }
    assert!(Policy::from_lines(&["cors default origins=https://a.test".into(), "cors default origins=https://b.test".into()]).unwrap_err().contains("twice"));
}
