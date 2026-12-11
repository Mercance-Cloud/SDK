import { test } from "node:test";
import assert from "node:assert/strict";
import { App, Refused, GraftError, daily, at, every } from "../src/index.ts";
import { raw, play, quiet, text } from "./support.ts";

test("addHeader keeps every value, so one answer can carry several cookies; setHeader replaces them all", async () => {
  const app = quiet();
  app.get("/c", (c) => {
    c.addHeader("Set-Cookie", "a=1");
    c.addHeader("Set-Cookie", "b=2");
    c.string(200, "ok");
  });
  app.get("/r", (c) => {
    c.addHeader("Set-Cookie", "a=1");
    c.addHeader("Set-Cookie", "b=2");
    c.setHeader("Set-Cookie", "only=1");
    c.string(200, "ok");
  });
  const { answers } = await play(app, raw("GET", "/c") + raw("GET", "/r"));
  const cookies = (i: number) => answers[i].headers.filter(([k]) => k.toLowerCase() === "set-cookie").map(([, v]) => v);
  assert.deepEqual(cookies(0), ["a=1", "b=2"]);
  assert.deepEqual(cookies(1), ["only=1"]);
});

test("the caller's address is the one graft-engine saw, and empty when it did not say", async () => {
  const app = quiet();
  app.get("/ip", (c) => c.string(200, `[${c.clientIp}]`));
  const { answers } = await play(app, raw("GET", "/ip", "", "X-Graft-Client-IP: 9.9.9.9\r\n") + raw("GET", "/ip"));
  assert.deepEqual(answers.map(text), ["[9.9.9.9]", "[]"]);
});

// ---- cron ------------------------------------------------------------------------------------

test("cron jobs are registered at init, one `key schedule` line each, sorted by key; words and typed schedules both work", async () => {
  const app = quiet();
  app.cron("zeta", every(6), () => {});
  app.cron("alpha", daily(at(3)), () => {});
  app.cron("mid", "daily  at  3am", () => {});
  const { calls, result } = await play(app, "", { init: true, onCall: () => ({ status: 204 }) });
  assert.equal(result, null);
  assert.equal(calls[0].body.toString(), "alpha 0 3 * * *\nmid daily at 3am\nzeta 0 */6 * * *\n");
});

test("a bad cron key, an empty schedule or a key twice is a bug that stops the program at once", () => {
  const app = quiet();
  assert.throws(() => app.cron("has space", "daily", () => {}), /cron key/);
  assert.throws(() => app.cron("", "daily", () => {}), /cron key/);
  assert.throws(() => app.cron("k".repeat(65), "daily", () => {}), /cron key/);
  assert.throws(() => app.cron("k", "   ", () => {}), /empty/);
  app.cron("k", "daily", () => {});
  assert.throws(() => app.cron("k", "daily", () => {}), /twice/);
});

test("graft-engine's cron call runs the job, async or not; nothing else can trigger it", async () => {
  const ran: string[] = [];
  const app = quiet();
  app.cron("tick", "hourly", () => void ran.push("tick"));
  app.cron("slow", "hourly", async (c) => {
    await new Promise((r) => setTimeout(r, 10));
    ran.push("slow");
    c.string(202, "done");
  });
  const fire = (key: string, claim = key) => raw("POST", `/__cron/${key}`, "", `X-Graft-Cron: ${claim}\r\n`);
  const { answers } = await play(
    app,
    fire("tick") + fire("slow") + raw("POST", "/__cron/tick") + fire("tick", "other") + fire("missing"),
  );
  assert.deepEqual(answers.map((a) => a.status), [200, 202, 404, 404, 404]);
  assert.deepEqual(ran, ["tick", "slow"]);
});

test("a cron job that throws is a 500 for that run, and the next request is answered", async () => {
  const app = quiet();
  app.cron("bad", "hourly", () => {
    throw new Error("nope");
  });
  app.get("/ok", (c) => c.string(200, "fine"));
  const { answers } = await play(app, raw("POST", "/__cron/bad", "", "X-Graft-Cron: bad\r\n") + raw("GET", "/ok"));
  assert.deepEqual(answers.map((a) => a.status), [500, 200]);
});

// ---- WebSockets ------------------------------------------------------------------------------

const ws = (kind: string, method: string, extra = "", body = "") => raw(method, "/chat", body, `X-Graft-WS: ${kind}\r\n${extra}`);

test("websocket(): a client is let in with its channels, turned away with 403, or refused if the request is not a WebSocket event", async () => {
  const app = quiet();
  app.websocket("/chat", {
    onConnect: (c) => {
      if (c.query.get("name") === "bad") throw new Refused("not you");
      return ["room", `user-${c.query.get("name")}`];
    },
  });
  const { answers } = await play(app, raw("GET", "/chat?name=ann", "", "X-Graft-WS: connect\r\n") + raw("GET", "/chat?name=bad", "", "X-Graft-WS: connect\r\n") + raw("GET", "/chat"));
  assert.equal(answers[0].status, 200);
  assert.equal(answers[0].header("X-Graft-WS-Subscribe"), "room,user-ann");
  assert.deepEqual([answers[1].status, text(answers[1])], [403, "not you"]);
  assert.equal(answers[2].status, 400);
});

test("websocket(): a message reaches onMessage with its connection and kind, and the reply goes back to that client", async () => {
  const app = quiet();
  app.websocket("/chat", { onMessage: (c) => c.string(200, `${c.wsConn}:${c.wsBinary}:${c.body.toString()}`) });
  const { answers } = await play(app, ws("message", "POST", "X-Graft-WS-Conn: 7\r\n", "hi") + ws("message", "POST", "X-Graft-WS-Conn: 8\r\nX-Graft-WS-Type: binary\r\n", "yo"));
  assert.deepEqual(answers.map(text), ["7:false:hi", "8:true:yo"]);
});

test("websocket(): a close is told to onClose and answered 204; without a handler for an event the request is refused", async () => {
  const closed: number[] = [];
  const app = quiet();
  app.websocket("/chat", { onClose: (c) => void closed.push(c.wsConn) });
  const { answers } = await play(app, ws("close", "DELETE", "X-Graft-WS-Conn: 3\r\n") + ws("message", "POST", "X-Graft-WS-Conn: 3\r\n", "x"));
  assert.deepEqual(answers.map((a) => a.status), [204, 400]);
  assert.deepEqual(closed, [3]);
});

test("publishing and the per-connection calls leave over the pipe as graft-engine expects, and a refusal is an error", async () => {
  const app = quiet();
  app.get("/go", async (c) => {
    const n = await c.publish("room/1", "hello");
    await c.publishBinary("room", Buffer.from([1, 2]));
    await c.wsSubscribe(5, "news");
    await c.wsUnsubscribe(5, "news");
    await c.wsSend(5, "just you");
    await c.wsClose(5, 4001, "bye now");
    await c.wsClose(6);
    try {
      await c.publish("", "x");
    } catch (e) {
      c.string(200, `sent to ${n}; ${(e as Error).message}`);
    }
  });
  const { answers, calls } = await play(app, raw("GET", "/go"), { onCall: (call) => (call.path.startsWith("/ws/publish/") ? { status: 200, body: "3" } : { status: 204 }) });
  assert.match(text(answers[0]), /^sent to 3; .*empty channel/);
  assert.deepEqual(
    calls.map((c) => `${c.method} ${c.target}`),
    [
      "POST /ws/publish/room%2F1",
      "POST /ws/publish/room?type=binary",
      "PUT /ws/subscribe/5/news",
      "DELETE /ws/subscribe/5/news",
      "POST /ws/send/5",
      "DELETE /ws/conn/5?code=4001&reason=bye%20now",
      "DELETE /ws/conn/6?code=1000&reason=",
    ],
  );
  assert.equal(calls[0].body.toString(), "hello");
});

test("a refused websocket call is a GraftError carrying graft-engine's reason", async () => {
  const app = quiet();
  app.get("/go", async (c) => {
    try {
      await c.wsSend(1, "x");
    } catch (e) {
      c.string(200, `${e instanceof GraftError}:${(e as Error).message}`);
    }
  });
  const { answers } = await play(app, raw("GET", "/go"), { onCall: () => ({ status: 404, body: "no such connection" }) });
  assert.match(text(answers[0]), /^true:.*status 404.*no such connection/);
});

test("wsAccept puts the client in its channels and answers 200", async () => {
  const app = quiet();
  app.get("/a", (c) => c.wsAccept("x", "y"));
  app.get("/b", (c) => c.wsAccept());
  const { answers } = await play(app, raw("GET", "/a") + raw("GET", "/b"));
  assert.deepEqual([answers[0].status, answers[0].header("X-Graft-WS-Subscribe"), answers[1].status, answers[1].header("X-Graft-WS-Subscribe")], [200, "x,y", 200, null]);
});

void App;
