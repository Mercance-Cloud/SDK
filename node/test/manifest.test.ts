import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import { quiet } from "./support.ts";
import type { App } from "../src/index.ts";

const noop = (c: { status(n: number): void }) => c.status(204);
const routes = (a: App) => a.manifest().routes.map((r) => `${r.method} ${r.path}`).join(", ");

test("patterns are reported as the engine matches them", () => {
  const a = quiet();
  a.get("/", noop);
  a.get("/health", noop);
  a.get("/users/:id", noop);
  a.post("/users/:id/posts", noop);
  a.get("/users/:id/posts", noop);
  a.get("/users/:id"); // registered again, with no function: listed once
  a.get("/files/*path", noop);
  a.delete("/a/:x/b/:y", noop);
  assert.equal(routes(a), "GET /, GET /health, GET /users/:id, POST /users/:id/posts, GET /users/:id/posts, GET /files/*, DELETE /a/:x/b/:y");
});

test("websocket paths are ws routes and their internal routes are not listed", () => {  const a = quiet();
  a.get("/ping", noop);
  a.websocket("/chat", { onConnect: () => [] });
  assert.equal(routes(a), "GET /ping, WS /chat");
});

test("the cors policy is in the report with paths as engine patterns", () => {
  const a = quiet();
  a.get("/api/:id", noop);
  a.cors({ origins: ["https://app.example.com", "https://*.example.com"], methods: ["GET", "POST"], headers: ["content-type"], credentials: true, maxAge: 600 });
  a.corsPath("/public/*rest", { origins: ["*"], methods: ["GET"] });
  const m = a.manifest();
  assert.equal(m.graft_manifest, 1);
  assert.equal(m.sdk, "node");
  assert.deepEqual(m.cors?.default, { origins: ["https://app.example.com", "https://*.example.com"], methods: ["GET", "POST"], headers: ["content-type"], credentials: true, max_age: 600 });
  assert.deepEqual(m.cors?.paths, [{ path: "/public/*", origins: ["*"], methods: ["GET"] }]);
});

test("without cors the report has no cors key", () => {
  const a = quiet();
  a.get("/x", noop);
  assert.equal("cors" in a.manifest(), false);
});

test("a cors rule set twice is a programming error", () => {
  const a = quiet();
  a.cors({ origins: ["*"] });
  assert.throws(() => a.cors({ origins: ["*"] }), /twice/);
  a.corsPath("/a/:x", { origins: ["*"] });
  assert.throws(() => a.corsPath("/a/:y", { origins: ["*"] }), /already has/);
});

test("as a process: --graft-manifest prints the report on one line and does not serve", async () => {
  const script = fileURLToPath(new URL("./fixtures/described.ts", import.meta.url));
  const child = spawn(process.execPath, [script, "--graft-manifest"], { stdio: ["pipe", "pipe", "pipe"] });
  const out: Buffer[] = [];
  child.stdin.on("error", () => {}); // it exits without reading the request: a broken pipe is expected
  child.stdout.on("data", (b) => out.push(b));
  const code = await new Promise<number | null>((resolve) => {
    child.on("close", resolve);
    child.stdin.end("GET /users/1 HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n");
  });
  assert.equal(code, 0);
  const text = Buffer.concat(out).toString();
  assert.ok(text.endsWith("}\n") && text.split("\n").length === 2, text);
  const m = JSON.parse(text);
  assert.deepEqual(m.routes, [{ method: "GET", path: "/users/:id" }]);
  assert.deepEqual(m.cors.default, { origins: ["https://app.example.com"], methods: ["GET"] });
  assert.doesNotMatch(text, /HTTP\/1\.1/);
});

test("declared egress hosts are in the report", () => {
  const a = quiet();
  a.egress(["api.example.com", "cdn.example.com", "api.example.com"]);
  assert.deepEqual(a.manifest().egress, ["api.example.com", "cdn.example.com"]);
});
