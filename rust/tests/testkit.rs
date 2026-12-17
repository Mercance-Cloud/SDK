use graft::{App, Cors, Ctx};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn at(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

#[test]
fn the_test_client_calls_handlers_and_sees_their_answers() {
    let mut a = App::new();
    a.get("/users/:id", |c: &mut Ctx| {
        let s = format!(r#"{{"id":"{}","agent":"{}"}}"#, c.param("id"), c.header("X-Agent"));
        c.json_text(200, &s)
    });
    a.post("/len", |c: &mut Ctx| {
        let n = c.body().len().to_string();
        c.string(201, &n)
    });
    let t = a.test();
    let r = t.request("GET", "/users/42?x=1").header("X-Agent", "t").send();
    assert_eq!(r.status, 200);
    assert_eq!(r.header("Content-Type"), Some("application/json"));
    assert_eq!(r.text(), r#"{"id":"42","agent":"t"}"#);
    let r = t.request("POST", "/len").body(b"hello").send();
    assert_eq!((r.status, r.text().as_str()), (201, "5"));
    assert_eq!(t.request("GET", "/missing").send().status, 404);
    assert_eq!(t.request("DELETE", "/len").send().status, 405);
}

#[test]
fn the_clock_is_injected_and_advances() {
    let mut a = App::new();
    a.get("/now", |c: &mut Ctx| {
        let s = c.now().duration_since(UNIX_EPOCH).unwrap().as_secs().to_string();
        c.string(200, &s)
    });
    let t = a.test();
    t.set_now(at(1_000));
    assert_eq!(t.request("GET", "/now").send().text(), "1000");
    t.advance(Duration::from_secs(90));
    assert_eq!(t.request("GET", "/now").send().text(), "1090");
}

#[test]
fn the_cache_is_in_memory_shared_with_the_test_and_expires_with_the_injected_clock() {
    let mut a = App::new();
    a.put("/k/:key", |c: &mut Ctx| {
        let key = c.param("key").to_string();
        let body = c.body().to_vec();
        c.cache().put(&key, &body, Duration::from_secs(60)).unwrap();
        c.status(204)
    });
    a.get("/k/:key", |c: &mut Ctx| match c.cache().get(c.param("key")).unwrap() {
        Some(v) => c.string(200, &String::from_utf8_lossy(&v)),
        None => c.status(404),
    });
    let t = a.test();
    t.set_now(at(5_000));
    t.cache().put("seed", b"hello", Duration::from_secs(3600)).unwrap();
    assert_eq!(t.request("GET", "/k/seed").send().text(), "hello");
    t.request("PUT", "/k/fresh").body(b"v").send();
    assert_eq!(t.cache().get("fresh").unwrap(), Some(b"v".to_vec()));
    t.advance(Duration::from_secs(120));
    assert_eq!(t.request("GET", "/k/fresh").send().status, 404, "the value outlived its ttl");
    assert_eq!(t.request("GET", "/k/seed").send().status, 200, "a value with a longer ttl stays");
}

#[test]
fn init_steps_and_cron_jobs_can_be_run_by_the_test() {
    let mut a = App::new();
    a.init(|cache| cache.put("seeded", b"yes", Duration::from_secs(3600)));
    a.cron("tick", "0 * * * *", |c: &mut Ctx| {
        let v = c.cache().get("seeded").unwrap().unwrap_or_default();
        let s = format!("ran {} at {}", String::from_utf8_lossy(&v), c.now().duration_since(UNIX_EPOCH).unwrap().as_secs());
        c.string(200, &s)
    });
    let t = a.test();
    t.set_now(at(777));
    t.run_init().unwrap();
    let r = t.run_cron("tick");
    assert_eq!((r.status, r.text().as_str()), (200, "ran yes at 777"));
    assert_eq!(t.run_cron("nope").status, 404);
    let mut b = App::new();
    b.init(|_| Err("boom".into()));
    assert!(b.test().run_init().unwrap_err().contains("boom"));
}

#[test]
fn calls_to_other_services_are_answered_by_the_stubs_the_test_gives() {
    let mut a = App::new();
    a.get("/total", |c: &mut Ctx| match c.service("billing", "GET", "/sum?user=7", b"") {
        Ok((200, body)) => c.string(200, &format!("total={}", String::from_utf8_lossy(&body))),
        _ => c.string(502, "billing said no"),
    });
    let t = a.test();
    assert_eq!(t.request("GET", "/total").send().status, 502, "with no stub the call fails");
    t.stub_service("billing", "GET", "/sum?user=7", 200, b"99");
    assert_eq!(t.request("GET", "/total").send().text(), "total=99");
    let calls = t.service_calls();
    assert_eq!(calls.len(), 2);
    assert_eq!((calls[1].name.as_str(), calls[1].path.as_str()), ("billing", "/sum?user=7"));
}

#[test]
fn the_manifest_is_available_to_the_test() {
    let mut a = App::new();
    a.get("/x", |c: &mut Ctx| c.status(204));
    a.cors(Cors::new(&["https://app.example.com"]));
    assert_eq!(a.test().manifest().cors_default.unwrap().origins, vec!["https://app.example.com".to_string()]);
}

#[test]
fn a_cache_put_without_a_lifetime_is_refused_and_stores_nothing() {
    let app = App::new();
    let t = app.test();
    let err = t.cache().put("k", b"v", Duration::ZERO).unwrap_err();
    assert!(err.contains("lifetime"), "{err}");
    assert_eq!(t.cache().get("k").unwrap(), None);
}
