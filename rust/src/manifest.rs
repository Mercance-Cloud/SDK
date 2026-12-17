//! The manifest is the one description of an app the platform reads: the routes it serves and the cross-origin callers it
//! allows. It is built from what the code registers, so it cannot drift from the code. `<executable> --graft-manifest`
//! prints it as one JSON document and exits without serving.

use crate::router::split_path;
use crate::App;

/// One CORS rule. Origins are exact (`https://app.example.com`), a wildcard subdomain (`https://*.example.com`),
/// `null` or `*`; there are no regular expressions. Methods default to GET, HEAD and POST. Credentials cannot be
/// combined with the origin `*`. graft-engine enforces the rules before it starts the executable: it answers
/// preflights itself and refuses other origins with 403.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cors {
    pub origins: Vec<String>,
    pub methods: Vec<String>,
    pub headers: Vec<String>,
    pub expose: Vec<String>,
    pub credentials: bool,
    /// Seconds a browser may remember a preflight (at most 86400).
    pub max_age: Option<u32>,
}

impl Cors {
    pub fn new(origins: &[&str]) -> Cors {
        Cors { origins: origins.iter().map(|s| s.to_string()).collect(), ..Cors::default() }
    }
    pub fn methods(mut self, m: &[&str]) -> Cors {
        self.methods = m.iter().map(|s| s.to_string()).collect();
        self
    }
    pub fn headers(mut self, h: &[&str]) -> Cors {
        self.headers = h.iter().map(|s| s.to_string()).collect();
        self
    }
    pub fn expose(mut self, h: &[&str]) -> Cors {
        self.expose = h.iter().map(|s| s.to_string()).collect();
        self
    }
    pub fn credentials(mut self) -> Cors {
        self.credentials = true;
        self
    }
    pub fn max_age(mut self, secs: u32) -> Cors {
        self.max_age = Some(secs);
        self
    }

    fn json_fields(&self, out: &mut String) {
        let list = |name: &str, v: &[String], out: &mut String| {
            if !v.is_empty() {
                out.push_str(&format!(",\"{name}\":[{}]", v.iter().map(|s| json_str(s)).collect::<Vec<_>>().join(",")));
            }
        };
        out.push_str(&format!("\"origins\":[{}]", self.origins.iter().map(|s| json_str(s)).collect::<Vec<_>>().join(",")));
        list("methods", &self.methods, out);
        list("headers", &self.headers, out);
        list("expose", &self.expose, out);
        if self.credentials {
            out.push_str(",\"credentials\":true");
        }
        if let Some(a) = self.max_age {
            out.push_str(&format!(",\"max_age\":{a}"));
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ManifestRoute {
    pub method: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub routes: Vec<ManifestRoute>,
    pub cors_default: Option<Cors>,
    /// (engine pattern, rule)
    pub cors_paths: Vec<(String, Cors)>,
    /// External DNS names this program contacts, declared in code via `egress`.
    pub egress: Vec<String>,
}

impl Manifest {
    /// What `--graft-manifest` prints, without the final newline.
    pub fn to_json(&self) -> String {
        let routes: Vec<String> = self.routes.iter().map(|r| format!("{{\"method\":{},\"path\":{}}}", json_str(&r.method), json_str(&r.path))).collect();
        let mut s = format!("{{\"graft_manifest\":1,\"sdk\":\"rust\",\"routes\":[{}]", routes.join(","));
        if self.cors_default.is_some() || !self.cors_paths.is_empty() {
            let mut parts = Vec::new();
            if let Some(c) = &self.cors_default {
                let mut f = String::new();
                c.json_fields(&mut f);
                parts.push(format!("\"default\":{{{f}}}"));
            }
            if !self.cors_paths.is_empty() {
                let paths: Vec<String> = self
                    .cors_paths
                    .iter()
                    .map(|(p, c)| {
                        let mut f = String::new();
                        c.json_fields(&mut f);
                        format!("{{\"path\":{},{f}}}", json_str(p))
                    })
                    .collect();
                parts.push(format!("\"paths\":[{}]", paths.join(",")));
            }
            s.push_str(&format!(",\"cors\":{{{}}}", parts.join(",")));
        }
        if !self.egress.is_empty() {
            s.push_str(&format!(",\"egress\":[{}]", self.egress.iter().map(|h| json_str(h)).collect::<Vec<_>>().join(",")));
        }
        s.push('}');
        s
    }
}

fn json_str(s: &str) -> String {
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A route as graft-engine matches it: each `:name` segment matches one segment and a trailing `*name` becomes `/*`
/// (whatever follows). `/sites/:id/pages/:page` is reported as it is, so graft-engine passes exactly the registered
/// paths to the program and answers 404 for the rest.
pub(crate) fn route_pattern(pattern: &str) -> String {
    let mut segs: Vec<String> = split_path(pattern).iter().map(|s| s.to_string()).collect();
    if segs.last().is_some_and(|s| s.starts_with('*')) {
        *segs.last_mut().unwrap() = "*".to_string();
    }
    format!("/{}", segs.join("/"))
}

/// The prefix form of a pattern, for CORS path rules and WebSocket paths: an exact path, or `prefix/*`. A pattern with a
/// parameter or a wildcard (`/users/:id`, `/files/*path`) becomes the prefix before its first one (`/users/*`); the
/// app still routes finely inside it.
pub(crate) fn engine_pattern(pattern: &str) -> String {
    let segs = split_path(pattern);
    for (i, s) in segs.iter().enumerate() {
        if s.starts_with(':') || s.starts_with('*') {
            return format!("/{}/*", segs[..i].join("/")).replace("//*", "/*");
        }
    }
    format!("/{}", segs.join("/"))
}

impl App {
    /// Sets the rule for every path that has no rule of its own. Panics when called twice.
    pub fn cors(&mut self, rule: Cors) {
        assert!(self.cors_default.is_none(), "graft: cors: the app's cors rule is set twice");
        self.cors_default = Some(rule);
    }

    /// Sets the rule for the paths of one route pattern (translated the way routes are: `/public/*rest` covers
    /// `/public/*`). A path has at most one rule; panics otherwise.
    pub fn cors_path(&mut self, pattern: &str, rule: Cors) {
        let path = engine_pattern(pattern);
        assert!(!self.cors_paths.iter().any(|(p, _)| *p == path), "graft: cors_path: {path:?} already has a cors rule");
        self.cors_paths.push((path, rule));
    }

    /// Declares the external DNS names this program will contact (e.g. `"api.example.com"`).
    /// The manifest reports them and graft-engine confines this program's DNS to exactly these
    /// names: anything else does not resolve. The program makes those calls itself, directly —
    /// graft-engine only enforces the DNS.
    pub fn egress(&mut self, hosts: &[&str]) {
        for h in hosts {
            if !self.egress_hosts.iter().any(|x| x == h) {
                self.egress_hosts.push(h.to_string());
            }
        }
    }

    /// What `--graft-manifest` prints.
    pub fn manifest(&self) -> Manifest {
        Manifest { routes: self.decls.clone(), cors_default: self.cors_default.clone(), cors_paths: self.cors_paths.clone(), egress: self.egress_hosts.clone() }
    }

    pub(crate) fn declare(&mut self, method: &str, path: String) {
        if !self.decls.iter().any(|r| r.method == method && r.path == path) {
            self.decls.push(ManifestRoute { method: method.to_string(), path });
        }
    }
}
