package graft

import (
	"fmt"
	"net/url"
	"strconv"
	"strings"
)

// WebSockets. graft-engine holds the connections: this executable only decides who may join,
// handles what clients say, and pushes to them by calling graft-engine over its pipe. It runs
// only while there is something to do; the sockets do not.

// WebSocket is what an executable does for the clients of one path. Register it with
// App.WebSocket and add a `route WS <path> <process>` line to graft-engine's config.
type WebSocket struct {
	// Connect decides whether a client may join. Return the channels to put it in, or an
	// error to refuse (the client is answered 403 with the error's text).
	Connect func(h *Handler) ([]string, error)
	// Message handles one message from a client: h.RawBody() is the message and h.WSConn()
	// says who sent it. Answer with h.String(200, reply) to reply to that client, or leave the
	// answer empty to say nothing. A status of 300 or more ends the connection.
	Message func(h *Handler)
	// Close is told that a client has gone. Optional.
	Close func(h *Handler)
}

// WebSocket serves the WebSocket clients of path.
func (a *App) WebSocket(path string, ws WebSocket) {
	refuse := func(h *Handler) { h.String(400, "this path is for websocket clients") }
	a.declare("WS", enginePattern(path))
	a.router.add("GET", path, func(h *Handler) {
		if h.GetHeader("X-Graft-WS") != "connect" || ws.Connect == nil {
			refuse(h)
			return
		}
		channels, err := ws.Connect(h)
		if err != nil {
			h.String(403, err.Error())
			return
		}
		h.WSAccept(channels...)
	})
	a.router.add("POST", path, func(h *Handler) {
		if h.GetHeader("X-Graft-WS") != "message" || ws.Message == nil {
			refuse(h)
			return
		}
		ws.Message(h)
	})
	a.router.add("DELETE", path, func(h *Handler) {
		if h.GetHeader("X-Graft-WS") != "close" {
			refuse(h)
			return
		}
		if ws.Close != nil {
			ws.Close(h)
		}
		h.Status(204)
	})
}

// WSConn is the connection a request is about (0 when it is not a WebSocket event).
// graft-engine sets it; a client cannot.
func (h *Handler) WSConn() uint64 {
	n, _ := strconv.ParseUint(h.req.Header.Get("X-Graft-WS-Conn"), 10, 64)
	return n
}

// WSBinary says whether the message being handled is binary rather than text.
func (h *Handler) WSBinary() bool { return h.req.Header.Get("X-Graft-WS-Type") == "binary" }

// WSAccept lets a connecting client in, putting it in the named channels.
func (h *Handler) WSAccept(channels ...string) {
	if len(channels) > 0 {
		h.header.Set("X-Graft-WS-Subscribe", strings.Join(channels, ","))
	}
	h.Status(200)
}

// wsCall, publish and wsSend work on the pipe a Cache holds, so a Handler (inside a request) and the
// App (a background job: an expiry sweep, a queue listener) share them.
func wsCall(c *Cache, method, target string, body []byte) ([]byte, error) {
	status, reply, err := c.t.call(method, target, body)
	if err != nil {
		return nil, err
	}
	if status/100 != 2 {
		return nil, fmt.Errorf("graft: websocket call: status %d: %s", status, strings.TrimSpace(string(reply)))
	}
	return reply, nil
}

func publish(c *Cache, channel string, data []byte, suffix string) (int, error) {
	if channel == "" {
		return 0, fmt.Errorf("graft: empty channel name")
	}
	reply, err := wsCall(c, "POST", "/ws/publish/"+url.PathEscape(channel)+suffix, data)
	if err != nil {
		return 0, err
	}
	n, _ := strconv.Atoi(strings.TrimSpace(string(reply)))
	return n, nil
}

func wsSend(c *Cache, conn uint64, data []byte) error {
	_, err := wsCall(c, "POST", fmt.Sprintf("/ws/send/%d", conn), data)
	return err
}

// Publish sends a text message to every client of this executable in channel, and says how
// many it was sent to. Channels belong to the executable: no other can hear them. This is
// the broadcast: call it from any request, or from a cron job.
func (h *Handler) Publish(channel string, data []byte) (int, error) {
	return publish(h.Cache, channel, data, "")
}

// PublishBinary is Publish with a binary message.
func (h *Handler) PublishBinary(channel string, data []byte) (int, error) {
	return publish(h.Cache, channel, data, "?type=binary")
}

// WSSubscribe puts a connected client in a channel.
func (h *Handler) WSSubscribe(conn uint64, channel string) error {
	_, err := wsCall(h.Cache, "PUT", fmt.Sprintf("/ws/subscribe/%d/%s", conn, url.PathEscape(channel)), nil)
	return err
}

// WSUnsubscribe takes a client out of a channel.
func (h *Handler) WSUnsubscribe(conn uint64, channel string) error {
	_, err := wsCall(h.Cache, "DELETE", fmt.Sprintf("/ws/subscribe/%d/%s", conn, url.PathEscape(channel)), nil)
	return err
}

// WSSend sends a text message to one client.
func (h *Handler) WSSend(conn uint64, data []byte) error {
	return wsSend(h.Cache, conn, data)
}

// WSClose ends a client's connection with a close code (1000 normal; 4000-4999 are yours) and reason.
func (h *Handler) WSClose(conn uint64, code int, reason string) error {
	_, err := wsCall(h.Cache, "DELETE", fmt.Sprintf("/ws/conn/%d?code=%d&reason=%s", conn, code, url.PathEscape(reason)), nil)
	return err
}

// Publish is Handler.Publish for code that is not inside a request (a background job, a queue
// listener), as App.Service is for service calls. It uses the same pipe, so it works in pipe and
// HTTP mode alike while the program runs under graft-engine, and errors outside it.
func (a *App) Publish(channel string, data []byte) (int, error) {
	return publish(a.cache, channel, data, "")
}

// PublishBinary is App.Publish with a binary message.
func (a *App) PublishBinary(channel string, data []byte) (int, error) {
	return publish(a.cache, channel, data, "?type=binary")
}

// WSSend is Handler.WSSend for code that is not inside a request.
func (a *App) WSSend(conn uint64, data []byte) error {
	return wsSend(a.cache, conn, data)
}
