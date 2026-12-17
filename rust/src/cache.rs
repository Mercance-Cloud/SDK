use crate::link::Link;
use crate::router::percent_encode;
use crate::testkit::Mem;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// The cache of this process, held by graft-engine (100 MB by default, namespaced per
/// process). Reachable only while graft-engine has this run going: calls travel over the
/// process's own stdin/stdout, never a network.
#[derive(Clone)]
pub struct Cache {
    link: Link,
    /// In a test: the in-memory stand-in for graft-engine.
    mem: Option<Arc<Mem>>,
}

impl Cache {
    pub(crate) fn new(link: Link) -> Cache {
        Cache { link, mem: None }
    }

    pub(crate) fn in_memory(mem: Arc<Mem>) -> Cache {
        Cache { link: Link::new(), mem: Some(mem) }
    }

    /// One call to graft-engine, or to the test's stand-in for it.
    pub(crate) fn call(&self, method: &str, target: &str, body: &[u8]) -> Result<(u16, Vec<u8>), String> {
        match &self.mem {
            Some(m) => m.call(method, target, body),
            None => self.link.call(method, target, body),
        }
    }

    pub(crate) fn now(&self) -> SystemTime {
        self.mem.as_ref().map_or_else(SystemTime::now, |m| m.now())
    }

    /// A cache that is not connected to graft-engine: every call returns an error.
    pub fn unconfigured() -> Cache {
        Cache { link: Link::new(), mem: None }
    }

    pub(crate) fn link(&self) -> &Link {
        &self.link
    }

    /// Stores `value` for `ttl` (rounded up to whole seconds), after which it is gone. Every value has a lifetime:
    /// a zero `ttl` is refused, and nothing is stored.
    pub fn put(&self, key: &str, value: &[u8], ttl: Duration) -> Result<(), String> {
        if ttl.is_zero() {
            return Err("graft: cache put: a lifetime is required (ttl > 0)".into());
        }
        let secs = ttl.as_secs() + u64::from(ttl.subsec_nanos() > 0);
        let target = format!("/cache/{}?ttl={secs}", percent_encode(key));
        let (status, body) = self.call("PUT", &target, value)?;
        if status / 100 == 2 {
            Ok(())
        } else {
            Err(format!("graft: cache put: status {status}: {}", String::from_utf8_lossy(&body)))
        }
    }

    pub fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        let (status, body) = self.call("GET", &format!("/cache/{}", percent_encode(key)), b"")?;
        match status {
            200 => Ok(Some(body)),
            404 => Ok(None),
            _ => Err(format!("graft: cache get: status {status}: {}", String::from_utf8_lossy(&body))),
        }
    }

    pub fn delete(&self, key: &str) -> Result<(), String> {
        let (status, body) = self.call("DELETE", &format!("/cache/{}", percent_encode(key)), b"")?;
        if status / 100 == 2 {
            Ok(())
        } else {
            Err(format!("graft: cache delete: status {status}: {}", String::from_utf8_lossy(&body)))
        }
    }
}
