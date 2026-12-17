import { test } from "node:test";
import assert from "node:assert/strict";
import { quiet } from "./support.ts";
import type { App, Ctx } from "../src/index.ts";

const routes = (a: App) => a.manifest().routes.map((r) => `${r.method} ${r.path}`).join(", ");

test("a route with no function is only registered", async () => {
  const a = quiet();
  a.get("/sites/:id/pages/:page");
  a.post("/sites/:id");
  a.get("/health", (c) => c.string(200, "ok"));
  assert.equal(routes(a), "GET /sites/:id/pages/:page, POST /sites/:id, GET /health");
  const t = a.test();
  assert.equal((await t.request("GET", "/sites/1/pages/2")).status, 404, "the program's own router serves it");
  assert.equal((await t.request("GET", "/health")).text(), "ok");
});

test("the functions of a route run in order until one answers", async () => {
  const ran: string[] = [];
  const log = () => {
    ran.push("log");
  };
  const auth = async (c: Ctx) => {
    ran.push("auth");
    if (!c.header("Authorization")) c.json(401, { error: "sign in first" });
  };
  const handler = (c: Ctx) => {
    ran.push("handler");
    c.string(200, `secret ${c.params.id}`);
  };
  const a = quiet();
  a.get("/admin/:id", log, auth, handler);
  const t = a.test();
  assert.equal((await t.request("GET", "/admin/7")).status, 401);
  assert.deepEqual(ran, ["log", "auth"]);
  ran.length = 0;
  const r = await t.request("GET", "/admin/7", { headers: { Authorization: "Bearer x" } });
  assert.equal(r.status, 200);
  assert.equal(r.text(), "secret 7");
  assert.deepEqual(ran, ["log", "auth", "handler"]);
});

test("handleGraftRuns lets any other run go on", async () => {
  const a = quiet();
  a.get("/x");
  await a.handleGraftRuns(["--port", "8080"]); // returns: the program goes on to serve
});
