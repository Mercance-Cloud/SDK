//! CORS rules and the decision about one request. Pure functions: no I/O, no dependencies.
//!
//! A [`Policy`] is an optional default [`Rule`] plus rules for paths. Paths use the router's patterns: an exact path
//! beats the longest `prefix/*`. [`Policy::check`] says what to do with one request *before* any application code runs:
//! leave it alone ([`Verdict::NotCors`]), answer a preflight ([`Verdict::Preflight`]), let it through with headers
//! ([`Verdict::Allow`]) or refuse it ([`Verdict::Reject`]).
//!
//! No regular expressions: origins are exact, `scheme://*.domain` or `*`.

const MAX_LIST: usize = 32;
const MAX_AGE: u32 = 86_400;
const METHODS: [&str; 7] = ["GET", "HEAD", "POST", "PUT", "DELETE", "PATCH", "OPTIONS"];

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Rule {
    /// `*`, `null`, `scheme://host[:port]` or `scheme://*.domain` (http and https only).
    pub origins: Vec<String>,
    /// Empty means GET, HEAD and POST.
    pub methods: Vec<String>,
    /// Request headers a preflight may ask for (`*` for any, without credentials).
    pub headers: Vec<String>,
    /// Response headers the page may read.
    pub expose: Vec<String>,
    pub credentials: bool,
    pub max_age: Option<u32>,
}

/// What the engine knows of one request.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub host: &'a str,
    pub origin: Option<&'a str>,
    /// `Access-Control-Request-Method`
    pub request_method: Option<&'a str>,
    /// `Access-Control-Request-Headers`
    pub request_headers: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// Not a cross-origin request: nothing to add, nothing to refuse.
    NotCors,
    /// Answer this preflight yourself; the application is not asked.
    Preflight { status: u16, headers: Vec<(String, String)> },
    /// Let it through and add these response headers.
    Allow { headers: Vec<(String, String)> },
    /// Refuse it with 403 before any worker is started.
    Reject(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Policy {
    default: Option<Rule>,
    paths: Vec<(String, Rule)>,
    /// Built once, with the policy: exact path -> index into `paths`, and the prefixes (`/a/` for `/a/*`), longest first.
    exact: std::collections::HashMap<String, usize>,
    prefixes: Vec<(String, usize)>,
}

impl Policy {
    /// The rule for paths that have none of their own.
    pub fn default_rule(&self) -> Option<&Rule> {
        self.default.as_ref()
    }

    /// The path rules, in the order they were given.
    pub fn path_rules(&self) -> impl Iterator<Item = (&String, &Rule)> {
        self.paths.iter().map(|(p, r)| (p, r))
    }

    /// Validates and normalises the rules (origins in lower case, methods in upper case, header names in lower case).
    pub fn new(default: Option<Rule>, paths: Vec<(String, Rule)>) -> Result<Policy, String> {
        let default = match default {
            Some(r) => Some(normalise(r, "default")?),
            None => None,
        };
        let mut seen: Vec<&str> = Vec::new();
        let mut out = Vec::new();
        for (pattern, rule) in &paths {
            valid_path(pattern)?;
            if seen.contains(&pattern.as_str()) {
                return Err(format!("path '{pattern}' is given twice"));
            }
            seen.push(pattern);
            out.push((pattern.clone(), normalise(rule.clone(), pattern)?));
        }
        let mut exact = std::collections::HashMap::new();
        let mut prefixes = Vec::new();
        for (i, (pattern, _)) in out.iter().enumerate() {
            match pattern.strip_suffix('*') {
                Some(prefix) => prefixes.push((prefix.to_string(), i)),
                None => {
                    exact.insert(pattern.clone(), i);
                }
            }
        }
        prefixes.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
        Ok(Policy { default, paths: out, exact, prefixes })
    }

    pub fn check(&self, i: &Input) -> Verdict {
        let Some(origin) = i.origin else { return Verdict::NotCors };
        if same_origin(origin, i.host) {
            return Verdict::NotCors;
        }
        let Some(rule) = self.rule_for(i.path) else {
            return Verdict::Reject("no cors rule for this path".into());
        };
        let origin = origin.to_ascii_lowercase();
        if !rule.origins.iter().any(|p| origin_matches(p, &origin)) {
            return Verdict::Reject("origin not allowed".into());
        }
        let methods = effective_methods(rule);
        let allow_origin = if rule.origins.iter().any(|o| o == "*") && !rule.credentials { "*".to_string() } else { origin.clone() };
        let mut headers = vec![("Access-Control-Allow-Origin".to_string(), allow_origin)];
        if rule.credentials {
            headers.push(("Access-Control-Allow-Credentials".into(), "true".into()));
        }

        if i.method == "OPTIONS" {
            if let Some(asked) = i.request_method {
                if !methods.iter().any(|m| m.eq_ignore_ascii_case(asked.trim())) {
                    return Verdict::Reject(format!("method {} not allowed", asked.trim()));
                }
                let asked_headers: Vec<&str> = i.request_headers.unwrap_or("").split(',').map(str::trim).filter(|h| !h.is_empty()).collect();
                let any = rule.headers.iter().any(|h| h == "*") && !rule.credentials;
                for h in &asked_headers {
                    if !any && !rule.headers.iter().any(|a| a.eq_ignore_ascii_case(h)) {
                        return Verdict::Reject(format!("header {h} not allowed"));
                    }
                }
                headers.push(("Access-Control-Allow-Methods".into(), methods.join(", ")));
                if !asked_headers.is_empty() {
                    headers.push(("Access-Control-Allow-Headers".into(), asked_headers.join(", ")));
                }
                if let Some(age) = rule.max_age {
                    headers.push(("Access-Control-Max-Age".into(), age.to_string()));
                }
                headers.push(("Vary".into(), "Origin, Access-Control-Request-Method, Access-Control-Request-Headers".into()));
                return Verdict::Preflight { status: 204, headers };
            }
        }

        if !methods.iter().any(|m| m == i.method) {
            return Verdict::Reject(format!("method {} not allowed", i.method));
        }
        if !rule.expose.is_empty() {
            headers.push(("Access-Control-Expose-Headers".into(), rule.expose.join(", ")));
        }
        headers.push(("Vary".into(), "Origin".into()));
        Verdict::Allow { headers }
    }

    /// The exact path first, then the longest `prefix/*` (the router's rule), then the default.
    fn rule_for(&self, path: &str) -> Option<&Rule> {
        if let Some(i) = self.exact.get(path) {
            return Some(&self.paths[*i].1);
        }
        for (prefix, i) in &self.prefixes {
            if path.len() > prefix.len() && path.starts_with(prefix.as_str()) {
                return Some(&self.paths[*i].1);
            }
        }
        self.default.as_ref()
    }

    /// One engine config line per rule: `cors <default|/path> origins=a,b methods=GET,POST ...`.
    pub fn to_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(r) = &self.default {
            lines.push(line("default", r));
        }
        for (p, r) in &self.paths {
            lines.push(line(p, r));
        }
        lines
    }

    pub fn from_lines(lines: &[String]) -> Result<Policy, String> {
        let mut default = None;
        let mut paths = Vec::new();
        for l in lines {
            let mut words = l.split_whitespace();
            if words.next() != Some("cors") {
                return Err("a cors line starts with 'cors'".into());
            }
            let target = words.next().ok_or("a cors line names 'default' or a path")?;
            let mut rule = Rule::default();
            let mut seen: Vec<&str> = Vec::new();
            for kv in words {
                let (k, v) = kv.split_once('=').ok_or_else(|| format!("'{kv}' is not key=value"))?;
                if seen.contains(&k) {
                    return Err(format!("'{k}' is given twice"));
                }
                seen.push(k);
                let list = |v: &str| v.split(',').map(str::to_string).collect::<Vec<_>>();
                match k {
                    "origins" => rule.origins = list(v),
                    "methods" => rule.methods = list(v),
                    "headers" => rule.headers = list(v),
                    "expose" => rule.expose = list(v),
                    "credentials" => {
                        rule.credentials = match v {
                            "1" => true,
                            "0" => false,
                            _ => return Err("credentials is 1 or 0".into()),
                        }
                    }
                    "max_age" => rule.max_age = Some(v.parse().map_err(|_| "max_age is a number of seconds".to_string())?),
                    _ => return Err(format!("unknown cors setting '{k}'")),
                }
            }
            if target == "default" {
                if default.replace(rule).is_some() {
                    return Err("'default' is given twice".into());
                }
            } else {
                paths.push((target.to_string(), rule));
            }
        }
        Policy::new(default, paths)
    }
}

fn line(target: &str, r: &Rule) -> String {
    let mut s = format!("cors {target} origins={}", r.origins.join(","));
    for (k, v) in [("methods", &r.methods), ("headers", &r.headers), ("expose", &r.expose)] {
        if !v.is_empty() {
            s.push_str(&format!(" {k}={}", v.join(",")));
        }
    }
    if r.credentials {
        s.push_str(" credentials=1");
    }
    if let Some(a) = r.max_age {
        s.push_str(&format!(" max_age={a}"));
    }
    s
}

fn effective_methods(r: &Rule) -> Vec<String> {
    if r.methods.is_empty() {
        vec!["GET".into(), "HEAD".into(), "POST".into()]
    } else {
        r.methods.clone()
    }
}

fn same_origin(origin: &str, host: &str) -> bool {
    match origin.split_once("://") {
        Some((_, authority)) => !host.is_empty() && authority.eq_ignore_ascii_case(host),
        None => false,
    }
}

fn origin_matches(pattern: &str, origin: &str) -> bool {
    if pattern == "*" || pattern == origin {
        return true;
    }
    // `scheme://*.domain`: one or more whole labels in front of `.domain`.
    let Some((scheme, rest)) = pattern.split_once("://*.") else { return false };
    let Some(after) = origin.strip_prefix(scheme).and_then(|o| o.strip_prefix("://")) else { return false };
    let Some(front) = after.strip_suffix(rest).and_then(|f| f.strip_suffix('.')) else { return false };
    !front.is_empty() && front.split('.').all(valid_label)
}

fn valid_label(l: &str) -> bool {
    !l.is_empty() && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// `host` or `host:port`, labels of letters, digits and `-`.
fn valid_authority(a: &str) -> bool {
    let (host, port) = match a.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (a, None),
    };
    if let Some(p) = port {
        if p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    !host.is_empty() && host.split('.').all(valid_label)
}

fn valid_origin(o: &str) -> bool {
    if o == "*" || o == "null" {
        return true;
    }
    let Some((scheme, rest)) = o.split_once("://") else { return false };
    if scheme != "http" && scheme != "https" {
        return false;
    }
    match rest.strip_prefix("*.") {
        Some(domain) => valid_authority(domain),
        None => valid_authority(rest),
    }
}

fn valid_token(t: &str) -> bool {
    !t.is_empty() && t.len() <= 100 && t.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

fn valid_path(p: &str) -> Result<(), String> {
    let body = p.strip_suffix("/*").map(|b| format!("{b}/")).unwrap_or_else(|| p.to_string());
    let ok = p.starts_with('/')
        && p.len() <= 200
        && !body.contains('*')
        && !p.bytes().any(|b| b <= b' ' || b == 0x7f || b == b'?' || b == b'#');
    if ok {
        Ok(())
    } else {
        Err(format!("path '{}' is not a valid path pattern (a path, or a prefix ending in /*)", p.escape_default()))
    }
}

fn normalise(mut r: Rule, what: &str) -> Result<Rule, String> {
    let at = |m: String| format!("{what}: {m}");
    for (name, len) in [("origins", r.origins.len()), ("methods", r.methods.len()), ("headers", r.headers.len()), ("expose", r.expose.len())] {
        if len > MAX_LIST {
            return Err(at(format!("at most {MAX_LIST} {name}")));
        }
    }
    if r.origins.is_empty() {
        return Err(at("a rule needs at least one origin".into()));
    }
    for o in &mut r.origins {
        *o = o.to_ascii_lowercase();
        if !valid_origin(o) {
            return Err(at(format!("'{}' is not a valid origin (use https://host, https://*.domain, null or *)", o.escape_default())));
        }
    }
    if r.credentials && r.origins.iter().any(|o| o == "*") {
        return Err(at("credentials cannot be used with the origin *".into()));
    }
    for m in &mut r.methods {
        *m = m.to_ascii_uppercase();
        if !METHODS.contains(&m.as_str()) {
            return Err(at(format!("'{}' is not a method that can be allowed", m.escape_default())));
        }
    }
    for (list, name) in [(&mut r.headers, "header"), (&mut r.expose, "exposed header")] {
        for h in list.iter_mut() {
            *h = h.to_ascii_lowercase();
            if !valid_token(h) {
                return Err(at(format!("'{}' is not a valid {name} name", h.escape_default())));
            }
        }
    }
    if r.max_age.is_some_and(|a| a > MAX_AGE) {
        return Err(at(format!("max_age is at most {MAX_AGE} seconds")));
    }
    Ok(r)
}
