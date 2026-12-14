// A test client: call an app's handlers without graft-engine. It uses the same router and handlers as a real run; only
// what is outside the process is replaced: the cache is in memory (its time to live follows the injected clock) and
// other services answer what you stub.
//
//   const t = app.test();
//   t.setNow(new Date("2030-01-01T09:00:00Z"));
//   t.stubService("billing", "GET", "/sum?user=7", 200, "99");
//   const r = await t.request("GET", "/users/7");     // r.status, r.header("X"), r.text(), r.json()
//
// CORS is not decided here: graft-engine does that before the app is called. `app.manifest().cors` is what you
// declared, and `mcloud test` checks it against sample origins with the engine's own rules.

import { Request } from "./http.ts";
import type { Headers } from "./http.ts";
import { GraftError } from "./link.ts";
import type { Manifest } from "./manifest.ts";
import type { App, Cache } from "./app.ts";

/** One call the app made to another service. */
export interface ServiceCall {
  name: string;
  method: string;
  path: string;
  body: Buffer;
}

/** Stands in for the pipe to graft-engine: an in-memory cache and canned service replies. */
export class MemTransport {
  now = new Date();
  calls: ServiceCall[] = [];
  #data = new Map<string, { value: Buffer; expires: number | null }>();
  #stubs = new Map<string, { status: number; body: Buffer }>();

  stub(name: string, method: string, path: string, status: number, body: Buffer): void {
    this.#stubs.set(`${method.toUpperCase()} ${name}${path}`, { status, body });
  }

  async call(method: string, target: string, body: Buffer = Buffer.alloc(0)): Promise<{ status: number; body: Buffer }> {
    const none = Buffer.alloc(0);
    if (target.startsWith("/cache/")) {
      const [raw, query = ""] = target.slice("/cache/".length).split("?", 2);
      const key = decodeURIComponent(raw);
      if (method === "PUT") {
        const ttl = /^ttl=(\d+)$/.exec(query);
        const secs = ttl ? Number(ttl[1]) : 0;
        this.#data.set(key, { value: Buffer.from(body), expires: secs > 0 ? this.now.getTime() + secs * 1000 : null });
        return { status: 204, body: none };
      }
      if (method === "GET") {
        const e = this.#data.get(key);
        if (e && e.expires !== null && this.now.getTime() >= e.expires) {
          this.#data.delete(key);
          return { status: 404, body: none };
        }
        return e ? { status: 200, body: e.value } : { status: 404, body: none };
      }
      if (method === "DELETE") {
        this.#data.delete(key);
        return { status: 204, body: none };
      }
      return { status: 405, body: none };
    }
    if (target.startsWith("/service/")) {
      const rest = target.slice("/service/".length);
      const slash = rest.indexOf("/");
      const name = slash < 0 ? rest : rest.slice(0, slash);
      const path = slash < 0 ? "/" : rest.slice(slash);
      this.calls.push({ name, method, path, body: Buffer.from(body) });
      const s = this.#stubs.get(`${method} ${name}${path}`);
      if (!s) throw new GraftError(`graft test: no stub for the service call ${method} ${name}${path} (use stubService)`);
      return s;
    }
    return { status: 404, body: none };
  }
}

/** What a handler answered. */
export class TestResponse {
  readonly status: number;
  readonly headers: Headers;
  readonly body: Buffer;
  constructor(status: number, headers: Headers, body: Buffer) {
    this.status = status;
    this.headers = headers;
    this.body = body;
  }
  header(name: string): string | null {
    const h = this.headers.find(([k]) => k.toLowerCase() === name.toLowerCase());
    return h ? h[1] : null;
  }
  text(): string {
    return this.body.toString("utf8");
  }
  json<T = unknown>(): T {
    return JSON.parse(this.text()) as T;
  }
}

export class TestClient {
  #app: App;
  #mem: MemTransport;
  constructor(app: App, mem: MemTransport) {
    this.#app = app;
    this.#mem = mem;
  }

  /** The app's cache, in memory: seed it before a call and inspect it after. */
  get cache(): Cache {
    return this.#app.cache;
  }

  /** Sets the time handlers, jobs and cache expiry see. */
  setNow(when: Date): void {
    this.#mem.now = new Date(when);
  }
  /** Moves the clock forward by that many seconds. */
  advance(seconds: number): void {
    this.#mem.now = new Date(this.#mem.now.getTime() + seconds * 1000);
  }
  now(): Date {
    return new Date(this.#mem.now);
  }

  manifest(): Manifest {
    return this.#app.manifest();
  }

  /** Runs one request through the app's router and handler. `json` sends a JSON body. */
  async request(method: string, target: string, opts: { headers?: Record<string, string>; body?: string | Buffer; json?: unknown } = {}): Promise<TestResponse> {
    const headers: Headers = Object.entries(opts.headers ?? {});
    let body = Buffer.from(opts.body ?? "");
    if (opts.json !== undefined) {
      body = Buffer.from(JSON.stringify(opts.json));
      if (!headers.some(([k]) => k.toLowerCase() === "content-type")) headers.push(["Content-Type", "application/json"]);
    }
    return this.#run(new Request(method.toUpperCase(), target, headers, body));
  }

  async #run(req: Request): Promise<TestResponse> {
    const r = await this.#app.dispatch(req);
    return new TestResponse(r.status, r.headers, r.body);
  }

  /** Runs the init steps in order, as the deployment does once; the first failure rejects. */
  async runInit(): Promise<void> {
    const problem = await this.#app.runSteps();
    if (problem !== null) throw new GraftError(problem);
  }

  /** Fires the cron job registered under `key`, the way the engine's scheduler does. An unknown key is a 404. */
  runCron(key: string): Promise<TestResponse> {
    return this.#run(new Request("POST", `/__cron/${key}`, [["X-Graft-Cron", key]], Buffer.alloc(0)));
  }

  /** Makes `c.service(name, method, path)` answer `status` and `body`. `path` includes the query string. */
  stubService(name: string, method: string, path: string, status: number, body: string | Buffer = ""): void {
    this.#mem.stub(name, method, path, status, Buffer.from(body));
  }

  /** The calls made to other services so far, in order, stubbed or not. */
  serviceCalls(): ServiceCall[] {
    return [...this.#mem.calls];
  }
}
