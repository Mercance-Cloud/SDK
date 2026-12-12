//! The executable's only way to reach graft-engine is the pair of pipes it was started with: no
//! network address, no token. A call (cache, cron) leaves on stdout as an HTTP request that
//! carries an `X-Graft-Call` id; graft-engine answers on stdin with a response repeating the id.
//! Because it needs no network, the executable can be started with none.

use crate::http_parser::{read_message, Message, Request, Response};
use std::collections::HashMap;
use std::io::BufRead;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// What the thread that owns stdout and the request loop has to react to.
pub(crate) enum Event {
    /// A request of the batch was read.
    Request(Request),
    /// A handler finished request number `.0`.
    Answer(usize, Response),
    /// A call to graft-engine, ready to be written to stdout.
    Call(Vec<u8>),
    /// stdin ended (`Some` when it ended on something unreadable).
    InputEnded(Option<String>),
    /// The init steps and cron registration finished.
    Done(Result<(), String>),
}

type Reply = Option<(u16, Vec<u8>)>;

struct State {
    out: Option<Sender<Event>>,
    next: u64,
    pending: HashMap<u64, Sender<Reply>>,
    ended: bool,
}

/// Matches replies read from stdin to the calls waiting for them. Cheap to clone.
#[derive(Clone)]
pub(crate) struct Link(Arc<Mutex<State>>);

fn lock(m: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Link {
    /// A link that is not connected to graft-engine: every call fails.
    pub(crate) fn new() -> Link {
        Link(Arc::new(Mutex::new(State { out: None, next: 0, pending: HashMap::new(), ended: false })))
    }

    /// Connects the link: calls will be sent to `out` as `Event::Call`. A new attach is a new session.
    pub(crate) fn attach(&self, out: Sender<Event>) {
        let mut st = lock(&self.0);
        st.out = Some(out);
        st.ended = false;
    }

    /// Drops the connection, so the loop that reads the events can finish.
    pub(crate) fn detach(&self) {
        lock(&self.0).out = None;
    }

    /// The input is over: no reply will come, so every waiting call fails now.
    pub(crate) fn end(&self) {
        let mut st = lock(&self.0);
        st.ended = true;
        for (_, waiter) in st.pending.drain() {
            let _ = waiter.send(None);
        }
    }

    /// One call to graft-engine and its reply `(status, body)`.
    pub(crate) fn call(&self, method: &str, target: &str, body: &[u8]) -> Result<(u16, Vec<u8>), String> {
        let (id, replies) = {
            let mut st = lock(&self.0);
            let Some(out) = st.out.clone() else {
                return Err("graft: not running under graft-engine (no pipe to call it on)".into());
            };
            if st.ended {
                return Err("graft: input closed before the call could be made".into());
            }
            st.next += 1;
            let id = st.next;
            let (tx, rx) = channel();
            st.pending.insert(id, tx);
            let mut req = Request::new(method, target);
            req.set_header("Host", "graft-engine");
            req.set_header("X-Graft-Call", &id.to_string());
            req.body = body.to_vec();
            if out.send(Event::Call(req.to_bytes())).is_err() {
                st.pending.remove(&id);
                return Err("graft: the pipe to graft-engine is closed".into());
            }
            (id, rx)
        };
        match replies.recv_timeout(CALL_TIMEOUT) {
            Ok(Some(reply)) => Ok(reply),
            Ok(None) | Err(RecvTimeoutError::Disconnected) => Err("graft: input closed before graft-engine replied".into()),
            Err(RecvTimeoutError::Timeout) => {
                lock(&self.0).pending.remove(&id);
                Err("graft: graft-engine did not reply in time".into())
            }
        }
    }

    /// Hands a reply read from stdin to whoever is waiting for it.
    pub(crate) fn deliver(&self, resp: Response) {
        let Some(id) = resp.header("X-Graft-Call").and_then(|v| v.trim().parse::<u64>().ok()) else { return };
        let waiter = lock(&self.0).pending.remove(&id);
        if let Some(w) = waiter {
            let _ = w.send(Some((resp.status, resp.body)));
        }
    }
}

/// Reads stdin on a thread of its own, for the life of the process: requests become
/// `Event::Request`, replies go to the waiting calls. It is detached on purpose. In an init
/// run graft-engine only closes stdin after the process exits, so waiting for it to end would wait forever.
pub(crate) fn spawn_reader<R: BufRead + Send + 'static>(
    mut input: R,
    link: Link,
    events: Sender<Event>,
) -> std::io::Result<()> {
    std::thread::Builder::new().name("graft-stdin".into()).spawn(move || {
        let ended = loop {
            match read_message(&mut input) {
                Ok(Some(Message::Request(req))) => {
                    if events.send(Event::Request(req)).is_err() {
                        break None;
                    }
                }
                Ok(Some(Message::Response(resp))) => link.deliver(resp),
                Ok(None) => break None,
                Err(e) => break Some(e.to_string()),
            }
        };
        link.end();
        let _ = events.send(Event::InputEnded(ended));
    })?;
    Ok(())
}
