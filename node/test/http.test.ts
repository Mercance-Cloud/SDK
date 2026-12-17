import { test } from "node:test";
import assert from "node:assert/strict";
import { quiet } from "./support.ts";

test("http mode serves the registered routes and the manifest still prints", async () => {
  const a = quiet();
  a.get("/hello/:name", (c) => c.string(200, `hello ${c.params.name}`));
  a.egress(["api.example.com"]);
  const server = await a.listenHttp(0);
  try {
    const addr = server.address();
    assert.ok(addr !== null && typeof addr === "object");
    const res = await fetch(`http://127.0.0.1:${addr.port}/hello/world`);
    assert.equal(res.status, 200);
    assert.equal(await res.text(), "hello world");
    assert.equal(res.headers.get("x-graft-handler-us"), null);
  } finally {
    server.close();
  }
  assert.deepEqual(a.manifest().egress, ["api.example.com"]);
  assert.deepEqual(a.manifest().routes, [{ method: "GET", path: "/hello/:name" }]);
});
