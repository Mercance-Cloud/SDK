import { test } from "node:test";
import assert from "node:assert/strict";
import { ByteReader, readMessage, encodeRequest, encodeResponse, MAX_BODY_BYTES, MAX_HEADER_BYTES, ParseError } from "../src/http.ts";
import type { Request, Response } from "../src/http.ts";

const reader = (...parts: (string | Buffer)[]) => {
  const r = new ByteReader();
  for (const p of parts) r.push(typeof p === "string" ? Buffer.from(p, "latin1") : p);
  r.end();
  return r;
};
const req = async (text: string | Buffer) => (await readMessage(reader(text))) as Request;

test("a request is read with its method, target, headers and body", async () => {
  const m = await req("POST /a/b?x=1 HTTP/1.1\r\nHost: h\r\nContent-Length: 3\r\n\r\nabc");
  assert.equal(m.kind, "request");
  assert.deepEqual([m.method, m.target, m.path, m.query], ["POST", "/a/b?x=1", "/a/b", "x=1"]);
  assert.equal(m.body.toString(), "abc");
  assert.equal(m.header("host"), "h");
  assert.equal(m.header("HOST"), "h");
});

test("pipelined messages are read one after the other, then the end is null", async () => {
  const r = reader("GET /1 HTTP/1.1\r\n\r\nGET /2 HTTP/1.1\r\nContent-Length: 2\r\n\r\nhiGET /3 HTTP/1.1\r\n\r\n");
  const paths = [];
  for (let m; (m = await readMessage(r)); ) paths.push((m as Request).path);
  assert.deepEqual(paths, ["/1", "/2", "/3"]);
});

test("a response is told apart from a request", async () => {
  const m = (await readMessage(reader("HTTP/1.1 404 Not Found\r\nX-Graft-Call: 7\r\nContent-Length: 2\r\n\r\nno"))) as Response;
  assert.deepEqual([m.kind, m.status, m.header("x-graft-call"), m.body.toString()], ["response", 404, "7", "no"]);
});

test("a binary body arrives byte for byte, even when it arrives in pieces", async () => {
  const body = Buffer.from(Array.from({ length: 256 }, (_, i) => i));
  const head = Buffer.from("PUT /b HTTP/1.1\r\nContent-Length: 256\r\n\r\n", "latin1");
  const r = new ByteReader();
  const p = readMessage(r);
  r.push(head.subarray(0, 10));
  r.push(Buffer.concat([head.subarray(10), body.subarray(0, 100)]));
  r.push(body.subarray(100));
  r.end();
  assert.deepEqual(((await p) as Request).body, body);
});

test("a body of exactly the cap is read, and one byte more is refused", async () => {
  assert.equal(MAX_BODY_BYTES, 10 * 1024 * 1024);
  const ok = await req(Buffer.concat([Buffer.from(`PUT /b HTTP/1.1\r\nContent-Length: ${MAX_BODY_BYTES}\r\n\r\n`), Buffer.alloc(MAX_BODY_BYTES, 97)]));
  assert.equal(ok.body.length, MAX_BODY_BYTES);
  await assert.rejects(req(`PUT /b HTTP/1.1\r\nContent-Length: ${MAX_BODY_BYTES + 1}\r\n\r\n`), ParseError);
});

test("what graft-engine's own parser refuses is refused here too", async () => {
  const bad: Record<string, string> = {
    chunked: "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n",
    "conflicting lengths": "POST / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab",
    "a length that is not digits": "POST / HTTP/1.1\r\nContent-Length: -1\r\n\r\n",
    "a folded header": "GET / HTTP/1.1\r\nX: a\r\n b\r\n\r\n",
    "a header with no colon": "GET / HTTP/1.1\r\nbroken\r\n\r\n",
    "a bad header name": "GET / HTTP/1.1\r\nBad Name: x\r\n\r\n",
    "a bad request line": "GET /\r\n\r\n",
    "a bad status line": "HTTP/1.1 abc OK\r\n\r\n",
    "input ending inside the headers": "GET / HTTP/1.1\r\nX: a\r\n",
    "input ending inside the body": "POST / HTTP/1.1\r\nContent-Length: 5\r\n\r\nab",
    "headers over the limit": "GET / HTTP/1.1\r\nX: " + "a".repeat(MAX_HEADER_BYTES + 10) + "\r\n\r\n",
  };
  for (const [name, text] of Object.entries(bad)) await assert.rejects(req(text), ParseError, name);
});

test("an empty input is a clean end", async () => assert.equal(await readMessage(reader()), null));

test("a request is written with its own Content-Length and round-trips", async () => {
  const bytes = encodeRequest("POST", "/x?y=1", [["Host", "graft-engine"], ["Content-Length", "999"]], Buffer.from("hello"));
  const m = (await readMessage(reader(bytes))) as Request;
  assert.deepEqual([m.method, m.target, m.body.toString(), m.header("content-length")], ["POST", "/x?y=1", "hello", "5"]);
});

test("a response is written with a reason phrase and its own Content-Length, and round-trips", async () => {
  const bytes = encodeResponse(201, [["X-A", "1"]], Buffer.from("made"));
  assert.match(bytes.toString("latin1"), /^HTTP\/1\.1 201 Created\r\n/);
  const m = (await readMessage(reader(bytes))) as Response;
  assert.deepEqual([m.status, m.header("x-a"), m.body.toString()], [201, "1", "made"]);
});

test("a header that could split the response is refused when it is written", () => {
  assert.throws(() => encodeResponse(200, [["X-A", "ok\r\nSet-Cookie: stolen=1"]], Buffer.alloc(0)), /header/i);
  assert.throws(() => encodeResponse(200, [["X\r\nA", "ok"]], Buffer.alloc(0)), /header/i);
});
