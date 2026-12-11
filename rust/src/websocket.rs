//! What an executable does for the clients of one WebSocket path.

use crate::{App, Ctx};
use std::sync::Arc;

type Connect = dyn Fn(&mut Ctx) -> Result<Vec<String>, String> + Send + Sync;
type Event = dyn Fn(&mut Ctx) + Send + Sync;

/// The three things that happen on a WebSocket path. Register with `App::websocket` and add a
/// `route WS <path> <process>` line to graft-engine's config.
#[derive(Default)]
pub struct WebSocket {
    connect: Option<Arc<Connect>>,
    message: Option<Arc<Event>>,
    close: Option<Arc<Event>>,
}

impl WebSocket {
    pub fn new() -> WebSocket {
        WebSocket::default()
    }

    /// Decides whether a client may join: return the channels to put it in, or an error to
    /// refuse (the client is answered 403 with the error text).
    pub fn on_connect<F: Fn(&mut Ctx) -> Result<Vec<String>, String> + Send + Sync + 'static>(mut self, f: F) -> WebSocket {
        self.connect = Some(Arc::new(f));
        self
    }

    /// Handles one message: `c.body()` is the message and `c.ws_conn()` says who sent it. Answer
    /// with `c.string(200, reply)` to reply to that client, or leave the answer empty to say
    /// nothing. A status of 300 or more ends the connection.
    pub fn on_message<F: Fn(&mut Ctx) + Send + Sync + 'static>(mut self, f: F) -> WebSocket {
        self.message = Some(Arc::new(f));
        self
    }

    /// Is told that a client has gone.
    pub fn on_close<F: Fn(&mut Ctx) + Send + Sync + 'static>(mut self, f: F) -> WebSocket {
        self.close = Some(Arc::new(f));
        self
    }
}

impl App {
    /// Serves the WebSocket clients of `path`.
    pub fn websocket(&mut self, path: &str, ws: WebSocket) {
        fn refuse(c: &mut Ctx) {
            c.string(400, "this path is for websocket clients");
        }
        self.declare("WS", crate::manifest::engine_pattern(path));
        let connect = ws.connect;
        self.add_route("GET", path, move |c: &mut Ctx| match (&connect, c.header("X-Graft-WS") == "connect") {
            (Some(f), true) => match f(c) {
                Ok(channels) => {
                    let names: Vec<&str> = channels.iter().map(String::as_str).collect();
                    c.ws_accept(&names);
                }
                Err(e) => c.string(403, &e),
            },
            _ => refuse(c),
        });
        let message = ws.message;
        self.add_route("POST", path, move |c: &mut Ctx| match (&message, c.header("X-Graft-WS") == "message") {
            (Some(f), true) => f(c),
            _ => refuse(c),
        });
        let close = ws.close;
        self.add_route("DELETE", path, move |c: &mut Ctx| {
            if c.header("X-Graft-WS") != "close" {
                return refuse(c);
            }
            if let Some(f) = &close {
                f(c);
            }
            c.status(204);
        });
    }
}
