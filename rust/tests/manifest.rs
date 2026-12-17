use graft::{App, Cors, Ctx, WebSocket};
use std::io::Cursor;

fn noop(c: &mut Ctx) {
    c.status(204)
}

fn routes(app: &App) -> String {
    app.manifest().routes.iter().map(|r| format!("{} {}", r.method, r.path)).collect::<Vec<_>>().join(", ")
}

#[test]
fn patterns_are_reported_as_the_engine_matches_them() {
    let mut a = App::new();
    a.get("/", noop);
    a.get("/health", noop);
    a.get("/users/:id", noop);
    a.post("/users/:id/posts", noop);
    a.get("/users/:id/posts", noop);
    a.route("GET", "/users/:id"); // registered again, with no handler: listed once
    a.get("/files/*path", noop);
    a.delete("/a/:x/b/:y", noop);
    assert_eq!(routes(&a), "GET /, GET /health, GET /users/:id, POST /users/:id/posts, GET /users/:id/posts, GET /files/*, DELETE /a/:x/b/:y");
}

#[test]
fn websocket_paths_are_ws_routes_and_their_internal_routes_are_not_listed() {
    let mut a = App::new();
    a.get("/ping", noop);
    a.websocket("/chat", WebSocket::new().on_connect(|_| Ok(vec![])));
    assert_eq!(routes(&a), "GET /ping, WS /chat");
}

#[test]
fn the_cors_policy_is_in_the_report_with_paths_as_engine_patterns() {
    let mut a = App::new();
    a.get("/api/:id", noop);
    a.cors(Cors::new(&["https://app.example.com", "https://*.example.com"]).methods(&["GET", "POST"]).headers(&["content-type"]).credentials().max_age(600));
    a.cors_path("/public/*rest", Cors::new(&["*"]).methods(&["GET"]));
    let m = a.manifest();
    assert_eq!(m.cors_paths.len(), 1);
    assert_eq!(m.cors_paths[0].0, "/public/*");
    let json = m.to_json();
    for want in [r#""graft_manifest":1"#, r#""sdk":"rust""#, r#""credentials":true"#, r#""max_age":600"#, r#""path":"/public/*""#, r#""origins":["https://app.example.com","https://*.example.com"]"#] {
        assert!(json.contains(want), "{want} missing in {json}");
    }
}

#[test]
fn without_cors_the_report_has_no_cors_key() {
    let mut a = App::new();
    a.get("/x", noop);
    assert!(!a.manifest().to_json().contains("cors"));
}

#[test]
fn the_report_escapes_what_json_needs_escaped() {
    let mut a = App::new();
    a.cors(Cors::new(&["https://a.test\"\\\n"]));
    let json = a.manifest().to_json();
    assert!(json.contains(r#"https://a.test\"\\\n"#), "{json}");
    assert!(!json.contains('\n') || json.trim_end().lines().count() == 1);
}

#[test]
fn a_cors_rule_set_twice_is_a_programming_error() {
    let a = std::panic::catch_unwind(|| {
        let mut a = App::new();
        a.cors(Cors::new(&["*"]));
        a.cors(Cors::new(&["*"]));
    });
    assert!(a.is_err(), "the default rule twice");
    let b = std::panic::catch_unwind(|| {
        let mut a = App::new();
        a.cors_path("/a/:x", Cors::new(&["*"]));
        a.cors_path("/a/:y", Cors::new(&["*"]));
    });
    assert!(b.is_err(), "the same engine path twice");
}

#[test]
fn run_with_graft_manifest_prints_the_report_and_does_not_serve() {
    let mut a = App::new();
    a.get("/users/:id", noop);
    a.cors(Cors::new(&["https://app.example.com"]));
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let input = Cursor::new(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n".to_vec());
    let code = a.run_with(&["--graft-manifest".to_string()], &|_| None, input, &mut out, &mut err);
    let text = String::from_utf8(out).unwrap();
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    assert!(text.starts_with('{') && text.ends_with("}\n") && text.matches('\n').count() == 1, "{text}");
    assert!(text.contains(r#""path":"/users/:id""#) && text.contains("https://app.example.com"), "{text}");
    assert!(!text.contains("HTTP/1.1"), "the request on stdin was served: {text}");
}

#[test]
fn manifest_carries_declared_egress_hosts() {
    let mut a = App::new();
    a.egress(&["api.example.com", "cdn.example.com", "api.example.com"]);
    let m = a.manifest();
    assert_eq!(m.egress, vec!["api.example.com".to_string(), "cdn.example.com".to_string()]);
    let text = m.to_json();
    assert!(text.contains(r#""egress":["api.example.com","cdn.example.com"]"#), "{text}");
}
