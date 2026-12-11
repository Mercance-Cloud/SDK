use crate::link::Link;
use crate::router::percent_encode;
use std::time::Duration;

/// The cache of this process, held by graft-engine (100 MB by default, namespaced per
/// process). Reachable only while graft-engine has this run going: calls travel over the
/// process's own stdin/stdout, never a network.
#[derive(Clone)]
pub struct Cache {
    link: Link,
}

impl Cache {
    pub(crate) fn new(link: Link) -> Cache {
        Cache { link }
    }

    /// A cache that is not connected to graft-engine: every call returns an error.
    pub fn unconfigured() -> Cache {
        Cache { link: Link::new() }
    }

    pub(crate) fn link(&self) -> &Link {
        &self.link
    }

    /// Stores `value`; with a `ttl` it expires after that long (rounded up to whole seconds).
    pub fn put(&self, key: &str, value: &[u8], ttl: Option<Duration>) -> Result<(), String> {
        let mut target = format!("/cache/{}", percent_encode(key));
        if let Some(t) = ttl {
            target.push_str(&format!("?ttl={}", t.as_secs() + u64::from(t.subsec_nanos() > 0)));
        }
        let (status, body) = self.link.call("PUT", &target, value)?;
        if status / 100 == 2 {
            Ok(())
        } else {
            Err(format!("graft: cache put: status {status}: {}", String::from_utf8_lossy(&body)))
        }
    }

    pub fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        let (status, body) = self.link.call("GET", &format!("/cache/{}", percent_encode(key)), b"")?;
        match status {
            200 => Ok(Some(body)),
            404 => Ok(None),
            _ => Err(format!("graft: cache get: status {status}: {}", String::from_utf8_lossy(&body))),
        }
    }

    pub fn delete(&self, key: &str) -> Result<(), String> {
        let (status, body) = self.link.call("DELETE", &format!("/cache/{}", percent_encode(key)), b"")?;
        if status / 100 == 2 {
            Ok(())
        } else {
            Err(format!("graft: cache delete: status {status}: {}", String::from_utf8_lossy(&body)))
        }
    }
}
