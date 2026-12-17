import { test } from "node:test";
import assert from "node:assert/strict";
import { GraftError } from "../src/index.ts";
import { quiet } from "./support.ts";

test("the test client calls handlers and sees their answers", async () => {
  const a = quiet();
  a.get("/users/:id", (c) => c.json(200, { id: c.params.id, agent: c.header("X-Agent") }));
  a.post("/echo", (c) => c.json(201, { n: c.readJSON<{ N: number }>().N + 1 }));
  const t = a.test();
  const r = await t.request("GET", "/users/42?x=1", { headers: { "X-Agent": "t" } });
  assert.equal(r.status, 200);
  assert.match(r.header("Content-Type") ?? "", /json/);
  assert.deepEqual(r.json(), { id: "42", agent: "t" });
  const p = await t.request("POST", "/echo", { json: { N: 4 } });
  assert.deepEqual([p.status, p.json()], [201, { n: 5 }]);
  assert.equal((await t.request("GET", "/missing")).status, 404);
  assert.equal((await t.request("DELETE", "/echo")).status, 405);
});

test("the clock is injected and advances", async () => {
  const a = quiet();
  a.get("/now", (c) => c.string(200, c.now().toISOString()));
  const t = a.test();
  t.setNow(new Date("2030-01-02T03:04:05Z"));
  assert.equal((await t.request("GET", "/now")).text(), "2030-01-02T03:04:05.000Z");
  t.advance(36 * 3600);
  assert.equal((await t.request("GET", "/now")).text(), "2030-01-03T15:04:05.000Z");
});

test("the cache is in memory, shared with the test, and expires with the injected clock", async () => {
  const a = quiet();
  a.put("/k/:key", async (c) => {
    await c.cache.put(c.params.key, c.body, 60);
    c.status(204);
  });
  a.get("/k/:key", async (c) => {
    const v = await c.cache.get(c.params.key);
    if (v === null) c.status(404);
    else c.string(200, v.toString());
  });
  const t = a.test();
  await t.cache.put("seed", "hello", 3600);
  assert.equal((await t.request("GET", "/k/seed")).text(), "hello");
  await t.request("PUT", "/k/fresh", { body: "v" });
  assert.equal((await t.cache.get("fresh"))?.toString(), "v");
  t.advance(120);
  assert.equal((await t.request("GET", "/k/fresh")).status, 404, "the value outlived its ttl");
  assert.equal((await t.request("GET", "/k/seed")).status, 200, "a value with a longer ttl stays");
});

test("init steps and cron jobs can be run by the test", async () => {
  const a = quiet();
  const steps: string[] = [];
  a.init(async (cache) => {
    steps.push("one");
    await cache.put("seeded", "yes", 3600);
  });
  a.init(() => {
    steps.push("two");
  });
  a.cron("tick", "0 * * * *", async (c) => c.string(200, `ran ${(await c.cache.get("seeded"))?.toString()} at ${c.now().toISOString().slice(11, 16)}`));
  const t = a.test();
  t.setNow(new Date("2030-01-01T09:30:00Z"));
  await t.runInit();
  assert.deepEqual(steps, ["one", "two"]);
  const r = await t.runCron("tick");
  assert.deepEqual([r.status, r.text()], [200, "ran yes at 09:30"]);
  assert.equal((await t.runCron("nope")).status, 404);
  const b = quiet();
  b.init(() => {
    throw new Error("boom");
  });
  await assert.rejects(b.test().runInit(), /boom/);
});

test("calls to other services are answered by the stubs the test gives", async () => {
  const a = quiet();
  a.get("/total", async (c) => {
    try {
      const r = await c.service("billing", "GET", "/sum?user=7");
      c.string(r.status === 200 ? 200 : 502, "total=" + r.body.toString());
    } catch (e) {
      if (!(e instanceof GraftError)) throw e;
      c.string(502, "billing said no");
    }
  });
  const t = a.test();
  assert.equal((await t.request("GET", "/total")).status, 502, "with no stub the call fails");
  t.stubService("billing", "GET", "/sum?user=7", 200, "99");
  assert.equal((await t.request("GET", "/total")).text(), "total=99");
  const calls = t.serviceCalls();
  assert.equal(calls.length, 2);
  assert.deepEqual([calls[1].name, calls[1].path], ["billing", "/sum?user=7"]);
});
