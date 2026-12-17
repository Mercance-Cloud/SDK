use graft::{App, Ctx};
use std::sync::{Arc, Mutex};

fn routes(app: &App) -> String {
    app.manifest().routes.iter().map(|r| format!("{} {}", r.method, r.path)).collect::<Vec<_>>().join(", ")
}

#[test]
fn a_route_left_without_a_handler_is_only_registered() {
    let mut a = App::new();
    a.route("GET", "/sites/:id/pages/:page");
    a.route("post", "/sites/:id");
    a.get("/health", |c: &mut Ctx| c.string(200, "ok"));
    assert_eq!(routes(&a), "GET /sites/:id/pages/:page, POST /sites/:id, GET /health");
    let t = a.test();
    assert_eq!(t.request("GET", "/sites/1/pages/2").send().status, 404, "the program's own router serves it");
    assert_eq!(t.request("GET", "/health").send().text(), "ok");
}

#[test]
fn the_functions_of_a_route_run_in_order_until_one_answers() {
    let ran = Arc::new(Mutex::new(Vec::<&str>::new()));
    let (r1, r2, r3) = (ran.clone(), ran.clone(), ran.clone());
    let mut a = App::new();
    a.route("GET", "/admin/:id")
        .with(move |_| r1.lock().unwrap().push("log"))
        .with(move |c| {
            r2.lock().unwrap().push("auth");
            if c.header("Authorization").is_empty() {
                c.json_text(401, r#"{"error":"sign in first"}"#);
            }
        })
        .handle(move |c| {
            r3.lock().unwrap().push("handler");
            let id = c.param("id").to_string();
            c.string(200, &format!("secret {id}"));
        });
    assert_eq!(routes(&a), "GET /admin/:id");
    let t = a.test();
    assert_eq!(t.request("GET", "/admin/7").send().status, 401);
    assert_eq!(*ran.lock().unwrap(), ["log", "auth"]);
    ran.lock().unwrap().clear();
    let r = t.request("GET", "/admin/7").header("Authorization", "Bearer x").send();
    assert_eq!((r.status, r.text().as_str()), (200, "secret 7"));
    assert_eq!(*ran.lock().unwrap(), ["log", "auth", "handler"]);
}

#[test]
fn add_header_keeps_every_cookie() {
    let mut a = App::new();
    a.post("/login", |c| {
        c.add_header("Set-Cookie", "access=a; Path=/");
        c.add_header("Set-Cookie", "refresh=r; Path=/api/auth");
        c.set_header("X-One", "1");
        c.set_header("X-One", "2");
        c.string(200, "ok");
    });
    let r = a.test().request("POST", "/login").send();
    let named = |n: &str| r.headers.iter().filter(|(k, _)| k == n).map(|(_, v)| v.clone()).collect::<Vec<_>>();
    assert_eq!(named("Set-Cookie"), ["access=a; Path=/", "refresh=r; Path=/api/auth"]);
    assert_eq!(named("X-One"), ["2"]);
}
