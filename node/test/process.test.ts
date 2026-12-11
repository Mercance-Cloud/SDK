import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import { ByteReader, readMessage } from "../src/http.ts";
import type { Response, Request } from "../src/http.ts";

const script = fileURLToPath(new URL("./fixtures/hello.ts", import.meta.url));
const req = (path: string) => `GET ${path} HTTP/1.1\r\nHost: t\r\nContent-Length: 0\r\n\r\n`;

function start(...args: string[]) {
  const child = spawn(process.execPath, [script, ...args], { stdio: ["pipe", "pipe", "pipe"] });
  const out: Buffer[] = [];
  const err: Buffer[] = [];
  child.stdout.on("data", (b) => out.push(b));
  child.stderr.on("data", (b) => err.push(b));
  const closed = new Promise<number | null>((resolve) => child.on("close", resolve));
  return { child, closed, stdout: () => Buffer.concat(out), stderr: () => Buffer.concat(err).toString() };
}
async function messages(b: Buffer) {
  const r = new ByteReader();
  r.push(b);
  r.end();
  const all = [];
  for (let m; (m = await readMessage(r)); ) all.push(m);
  return all;
}

test("as a process: a stray console.log goes to stderr and the answers on stdout stay clean", async () => {
  const p = start();
  p.child.stdin.end(req("/hi") + req("/hi"));
  assert.equal(await p.closed, 0, p.stderr());
  const answers = (await messages(p.stdout())) as Response[];
  assert.deepEqual(answers.map((a) => [a.status, a.body.toString()]), [[200, "hi"], [200, "hi"]]);
  assert.match(p.stderr(), /a stray print/);
});

test("as a process: with --graft-batch=n it exits after n answers even though the input stays open", async () => {
  const p = start("--graft-batch=1");
  p.child.stdin.write(req("/hi")); // stdin is never closed
  assert.equal(await p.closed, 0, p.stderr());
  assert.equal(((await messages(p.stdout())) as Response[])[0].status, 200);
});

test("as a process: --graft-init runs the steps, registers no cron jobs, and exits 0 once graft-engine accepts", async () => {
  const p = start("--graft-init");
  // graft-engine's side: wait for the PUT /cron call, then answer it
  const seen = new ByteReader();
  p.child.stdout.on("data", (b) => seen.push(b));
  const call = (await readMessage(seen)) as Request;
  assert.deepEqual([call.method, call.target, call.body.length], ["PUT", "/cron", 0]);
  p.child.stdin.write(`HTTP/1.1 204 No Content\r\nX-Graft-Call: ${call.header("X-Graft-Call")}\r\nContent-Length: 0\r\n\r\n`);
  assert.equal(await p.closed, 0, p.stderr());
  assert.match(p.stderr(), /an init print/);
});

test("as a process: an init run that graft-engine refuses exits 1", async () => {
  const p = start("--graft-init");
  const seen = new ByteReader();
  p.child.stdout.on("data", (b) => seen.push(b));
  const call = (await readMessage(seen)) as Request;
  p.child.stdin.write(`HTTP/1.1 400 Bad Request\r\nX-Graft-Call: ${call.header("X-Graft-Call")}\r\nContent-Length: 3\r\n\r\nbad`);
  assert.equal(await p.closed, 1);
  assert.match(p.stderr(), /register: status 400/);
});

test("the built JavaScript in dist/ runs on its own, with Node's TypeScript support switched off", async () => {
  const built = fileURLToPath(new URL("./fixtures/hello.mjs", import.meta.url));
  const child = spawn(process.execPath, ["--no-experimental-strip-types", built], { stdio: ["pipe", "pipe", "pipe"] });
  const out: Buffer[] = [];
  const err: Buffer[] = [];
  child.stdout.on("data", (b) => out.push(b));
  child.stderr.on("data", (b) => err.push(b));
  const closed = new Promise<number | null>((resolve) => child.on("close", resolve));
  child.stdin.end(req("/hi"));
  assert.equal(await closed, 0, Buffer.concat(err).toString());
  const answers = (await messages(Buffer.concat(out))) as Response[];
  assert.deepEqual(answers.map((a) => [a.status, a.body.toString()]), [[200, "hi"]]);
});
