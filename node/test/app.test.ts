import { test } from "node:test";
import assert from "node:assert/strict";
import { App, HttpError } from "../src/index.ts";
import { MAX_BODY_BYTES, MAX_HEADER_BYTES } from "../src/http.ts";
import { raw, play, quiet, text } from "./support.ts";


test("requests are answered in order, each carrying the id graft-engine matches answers by", async () => {
  const app = quiet();
  app.get("/a", (c) => c.string(200, "A"));
  app.post("/b", (c) => c.string(201, "B:" + c.body.toString()));
  const { answers, result } = await play(app, raw("GET", "/a", "", "X-Graft-Req: 11\r\n") + raw("POST", "/b", "hi", "X-Graft-Req: 12\r\n"));
  assert.equal(result, null);
  assert.deepEqual(answers.map((a) => [a.status, text(a), a.header("X-Graft-Req")]), [[200, "A", "11"], [201, "B:hi", "12"]]);
  assert.ok(answers[0].header("X-Graft-Handler-Us") !== null, "the handler time is reported for Server-Timing");
});

test("params, wildcards, the query and the headers reach the handler", async () => {
  const app = quiet();
  app.get("/users/:id", (c) => c.json(200, { id: c.params.id, q: c.query.get("q"), h: c.header("X-K") }));
  app.get("/files/*path", (c) => c.string(200, c.params.path));
  const { answers } = await play(app, raw("GET", "/users/a%20b?q=1", "", "X-K: v\r\n") + raw("GET", "/files/x/y%2Fz"));
  assert.deepEqual(JSON.parse(text(answers[0])), { id: "a b", q: "1", h: "v" });
  assert.equal(answers[0].header("content-type"), "application/json; charset=utf-8");
  assert.equal(text(answers[1]), "x/y/z");
});

test("an unknown path is 404, a known path with another method is 405, and a literal beats a param", async () => {
  const app = quiet();
  app.get("/x/me", (c) => c.string(200, "literal"));
  app.get("/x/:id", (c) => c.string(200, "param"));
  const { answers } = await play(app, raw("GET", "/nope") + raw("POST", "/x/me") + raw("GET", "/x/me") + raw("GET", "/x/you"));
  assert.deepEqual(answers.map((a) => a.status), [404, 405, 200, 200]);
  assert.deepEqual([text(answers[2]), text(answers[3])], ["literal", "param"]);
});

test("a route registered twice, or without a leading slash, is a bug that stops the program at once", () => {
  const app = quiet();
  app.get("/a", () => {});
  assert.throws(() => app.get("/a", () => {}), /twice/);
  assert.throws(() => app.get("a", () => {}), /must start with/);
  assert.throws(() => app.get("/f/*p/more", () => {}), /last segment/);
});

test("a handler that throws is a 500 for that request only", async () => {
  const logged: string[] = [];
  const app = new App({ log: (s) => logged.push(s) });
  app.get("/boom", () => {
    throw new Error("bug");
  });
  app.get("/ok", (c) => c.string(200, "fine"));
  const { answers } = await play(app, raw("GET", "/boom") + raw("GET", "/ok"));
  assert.deepEqual(answers.map((a) => [a.status, text(a)]), [[500, "internal error"], [200, "fine"]]);
  assert.match(logged.join("\n"), /bug/, "the cause is logged for the operator, not sent to the client");
});

test("an async handler is awaited and the answers keep their order", async () => {
  const app = quiet();
  app.get("/slow", async (c) => {
    await new Promise((r) => setTimeout(r, 20));
    c.string(200, "slow");
  });
  app.get("/fast", (c) => c.string(200, "fast"));
  const { answers } = await play(app, raw("GET", "/slow") + raw("GET", "/fast"));
  assert.deepEqual(answers.map(text), ["slow", "fast"]);
});

test("HttpError answers with its own status, and unreadable JSON is a 400", async () => {
  const app = quiet();
  app.get("/gone", () => {
    throw new HttpError(410, "gone for good");
  });
  app.post("/j", (c) => c.json(200, c.readJSON()));
  const { answers } = await play(app, raw("GET", "/gone") + raw("POST", "/j", "{nope") + raw("POST", "/j", '{"a":1}'));
  assert.deepEqual(answers.map((a) => a.status), [410, 400, 200]);
  assert.equal(text(answers[0]), "gone for good");
});

test("an answer over the cap becomes a 500 and the stream stays in step", async () => {
  const app = quiet();
  app.get("/ok", (c) => c.string(200, "fine"));
  app.get("/huge", (c) => c.bytes(200, Buffer.alloc(MAX_BODY_BYTES + 1), "application/octet-stream"));
  app.get("/fat", (c) => {
    c.setHeader("X-Big", "h".repeat(MAX_HEADER_BYTES + 1));
    c.string(200, "small");
  });
  const { answers } = await play(app, raw("GET", "/ok") + raw("GET", "/huge") + raw("GET", "/fat") + raw("GET", "/ok"));
  assert.deepEqual(answers.map((a) => [a.status, text(a)]), [[200, "fine"], [500, "response too large"], [500, "response too large"], [200, "fine"]]);
});

test("an answer of exactly the cap goes through", async () => {
  const app = quiet();
  app.get("/ten", (c) => c.bytes(200, Buffer.alloc(MAX_BODY_BYTES, 120), "text/plain"));
  const { answers } = await play(app, raw("GET", "/ten"));
  assert.deepEqual([answers[0].status, answers[0].body.length], [200, MAX_BODY_BYTES]);
});

test("a header value that could split the answer is a 500, not a second answer", async () => {
  const app = quiet();
  app.get("/evil", (c) => {
    c.setHeader("X-A", "x\r\nSet-Cookie: stolen=1");
    c.string(200, "hi");
  });
  app.get("/ok", (c) => c.string(200, "fine"));
  const { answers } = await play(app, raw("GET", "/evil") + raw("GET", "/ok"));
  assert.deepEqual(answers.map((a) => [a.status, a.header("set-cookie")]), [[500, null], [200, null]]);
});

test("a call to another service waits for its reply; requests that arrive meanwhile are set aside and handled next, in order", async () => {
  const app = quiet();
  app.get("/svc", async (c) => {
    const r = await c.service("renderer", "POST", "/render", Buffer.from("tree"));
    c.string(200, `${r.status}:${r.body.toString()}`);
  });
  app.get("/other", (c) => c.string(200, "other"));
  // the second request is already in the input when the call is made, ahead of the reply
  const { answers, calls } = await play(app, raw("GET", "/svc") + raw("GET", "/other"), {
    onCall: (call) => ({ status: 200, body: "html:" + call.body.toString() }),
  });
  assert.deepEqual(answers.map(text), ["200:html:tree", "other"]);
  assert.deepEqual([calls[0].method, calls[0].target, calls[0].header("host")], ["POST", "/service/renderer/render", "graft-engine"]);
});

test("a call outside graft-engine says so", async () => {
  await assert.rejects(quiet().service("x", "GET", "/"), /not running under graft-engine/);
});

test("another account's service is named account@service, and malformed names are refused", async () => {
  const app = quiet();
  app.get("/ok", async (c) => {
    const r = await c.service("beta@notes", "GET", "/items");
    c.string(200, String(r.status));
  });
  const { calls } = await play(app, raw("GET", "/ok"), { onCall: () => ({ status: 200, body: "" }) });
  assert.equal(calls[0].target, "/service/beta@notes/items");
  for (const bad of ["@notes", "beta@", "Beta@notes", "a@b@c", "a/b@c", "beta@no/tes"]) {
    const a = quiet();
    a.get("/bad", async (c) => {
      try {
        await c.service(bad, "GET", "/");
        c.string(200, "sent");
      } catch {
        c.string(400, "refused");
      }
    });
    const out = await play(a, raw("GET", "/bad"));
    assert.equal(out.answers[0].status, 400, bad);
    assert.equal(out.calls.length, 0, bad);
  }
});

test("a bad service name is refused before anything is sent", async () => {
  const app = quiet();
  app.get("/s", async (c) => {
    try {
      await c.service("a/b", "GET", "/");
      c.string(200, "sent");
    } catch (e) {
      c.string(400, String((e as Error).message));
    }
  });
  const { answers, calls } = await play(app, raw("GET", "/s"));
  assert.equal(answers[0].status, 400);
  assert.equal(calls.length, 0);
});

test("the cache is this process's slice, over the pipe: put with a ttl rounded up, get, a missing key, delete", async () => {
  const app = quiet();
  app.get("/c", async (c) => {
    await c.cache.put("k/1", "v", 1.2);
    const got = await c.cache.get("k/1");
    const missing = await c.cache.get("nope");
    await c.cache.delete("k/1");
    c.string(200, `${got!.toString()}|${missing}`);
  });
  const store = new Map<string, string>();
  const { answers, calls } = await play(app, raw("GET", "/c"), {
    onCall: (call) => {
      const key = call.path.slice("/cache/".length);
      if (call.method === "PUT") return store.set(key, call.body.toString()), { status: 204 };
      if (call.method === "GET") return store.has(key) ? { status: 200, body: store.get(key)! } : { status: 404 };
      return store.delete(key), { status: 204 };
    },
  });
  assert.equal(text(answers[0]), "v|null");
  assert.deepEqual(calls.map((c) => [c.method, c.target]), [["PUT", "/cache/k%2F1?ttl=2"], ["GET", "/cache/k%2F1"], ["GET", "/cache/nope"], ["DELETE", "/cache/k%2F1"]]);
});

test("a garbage message ends the loop with the reason, after the requests before it were answered", async () => {
  const app = quiet();
  app.get("/a", (c) => c.string(200, "A"));
  const { answers, result } = await play(app, raw("GET", "/a") + "BROKEN\r\n\r\n");
  assert.equal(answers.length, 1);
  assert.match(String(result), /bad request line/);
});

test("when the batch size is known the loop ends after that many answers, without waiting for the input to end", async () => {
  const app = quiet();
  app.get("/a", (c) => c.string(200, "A"));
  const { answers, result } = await play(app, raw("GET", "/a") + raw("GET", "/a"), { expected: 2 }); // input never ends
  assert.deepEqual([answers.length, result], [2, null]);
});

test("the init run goes through its steps in order, then registers no cron jobs", async () => {
  const order: string[] = [];
  const app = quiet();
  app.init(async () => void order.push("one"));
  app.init(() => void order.push("two"));
  const { result, calls } = await play(app, "", { init: true, onCall: () => ({ status: 204 }) });
  assert.equal(result, null);
  assert.deepEqual(order, ["one", "two"]);
  assert.deepEqual(calls.map((c) => [c.method, c.target, c.body.length]), [["PUT", "/cron", 0]]);
});

test("a failing init step stops the run: later steps and the cron registration are skipped", async () => {
  const app = quiet();
  let later = false;
  app.init(() => {
    throw new Error("no database");
  });
  app.init(() => void (later = true));
  const { result, calls } = await play(app, "", { init: true, onCall: () => ({ status: 204 }) });
  assert.match(String(result), /init step 1 failed: no database/);
  assert.equal(later, false);
  assert.equal(calls.length, 0);
});

test("a cache put without a lifetime is refused and sends nothing", async () => {
  const app = quiet();
  const refused: string[] = [];
  app.get("/c", async (c) => {
    for (const ttl of [0, -1, Number.NaN, Number.POSITIVE_INFINITY, undefined, "60"]) {
      try {
        await c.cache.put("k", "v", ttl as number);
      } catch (e) {
        if (e instanceof RangeError && e.message.includes("lifetime")) refused.push(String(ttl));
      }
    }
    c.status(204);
  });
  const { calls } = await play(app, raw("GET", "/c"), { onCall: () => ({ status: 204 }) });
  assert.equal(refused.length, 6);
  assert.equal(calls.length, 0, "nothing reached graft-engine");
});
