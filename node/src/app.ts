import { createServer } from "node:http";
import type { IncomingMessage, Server, ServerResponse } from "node:http";
import { ByteReader, encodeResponse, MAX_BODY_BYTES, MAX_HEADER_BYTES, Request } from "./http.ts";
import type { Headers } from "./http.ts";
import { GraftError, Link } from "./link.ts";
import type { Write } from "./link.ts";
import { corsJson, enginePattern, routePattern } from "./manifest.ts";
import type { Cors, Manifest } from "./manifest.ts";
import { Router } from "./router.ts";
import { MemTransport, TestClient } from "./testkit.ts";
import type { Schedule } from "./schedule.ts";

const SERVICE_NAME = /^([a-z0-9-]{1,63}@)?[A-Za-z0-9_-]+$/;
const CRON_KEY = /^[A-Za-z0-9_.-]{1,64}$/;
const IMPORTED_NS = BigInt(Date.now()) * 1_000_000n; // the earliest this script can measure itself

/** Throw it from a handler to answer with this status and text. */
export class HttpError extends Error {
  readonly status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

type Reply = { status: number; body: Buffer };

/** What the cache calls to reach graft-engine: the pipe in production, an in-memory stand-in in a test. */
interface Caller {
  call(method: string, target: string, body?: Buffer): Promise<Reply>;
}

/** This process's slice of graft-engine's cache. Keys belong to this process only: graft-engine adds the process ID in front. */
export class Cache {
  #link: Caller;
  constructor(link: Caller) {
    this.#link = link;
  }
  async #ok(what: string, r: Reply): Promise<Reply> {
    if (Math.floor(r.status / 100) !== 2 && !(what === "get" && r.status === 404)) {
      throw new GraftError(`graft: cache ${what}: status ${r.status}: ${r.body.subarray(0, 512).toString()}`);
    }
    return r;
  }
  /**
   * Stores value for ttl seconds (rounded up), after which it is gone. Every value has a lifetime: a ttl that is not a
   * positive number is refused (RangeError), and nothing is stored.
   */
  async put(key: string, value: string | Buffer, ttl: number): Promise<void> {
    if (typeof ttl !== "number" || !Number.isFinite(ttl) || ttl <= 0) throw new RangeError(`graft: cache put: a lifetime is required (ttl seconds > 0), got ${String(ttl)}`);
    const target = "/cache/" + encodeURIComponent(key) + `?ttl=${Math.ceil(ttl)}`;
    await this.#ok("put", await this.#link.call("PUT", target, Buffer.from(value)));
  }
  /** The value, or null when the key is missing. */
  async get(key: string): Promise<Buffer | null> {
    const r = await this.#ok("get", await this.#link.call("GET", "/cache/" + encodeURIComponent(key)));
    return r.status === 404 ? null : r.body;
  }
  async delete(key: string): Promise<void> {
    await this.#ok("delete", await this.#link.call("DELETE", "/cache/" + encodeURIComponent(key)));
  }
}

/** The request context passed to every handler. */
export class Ctx {
  readonly method: string;
  readonly path: string;
  readonly query: URLSearchParams;
  readonly params: Record<string, string>;
  readonly body: Buffer;
  readonly cache: Cache;
  #req: Request;
  #app: App;
  #status = 200;
  #answered = false;
  #headers: Headers = [];
  #out: Buffer = Buffer.alloc(0);

  constructor(req: Request, params: Record<string, string>, app: App) {
    this.#req = req;
    this.#app = app;
    this.method = req.method;
    this.path = req.path;
    this.query = new URLSearchParams(req.query);
    this.params = params;
    this.body = req.body;
    this.cache = app.cache;
  }

  header(name: string): string | null {
    return this.#req.header(name);
  }

  /** The body read as JSON; unreadable JSON answers 400. */
  readJSON<T = unknown>(): T {
    try {
      return JSON.parse(this.body.toString("utf8")) as T;
    } catch {
      throw new HttpError(400, "the body is not valid JSON");
    }
  }

  /** The current time. Use it instead of `new Date()` in a handler so that a test can set and advance it. */
  now(): Date {
    return this.#app.now();
  }

  /** The caller's address as graft-engine saw it; a client cannot choose it. Empty when graft-engine did not say. */
  get clientIp(): string {
    return this.#req.header("X-Graft-Client-IP") ?? "";
  }

  /** Sets a header, replacing every value it had. */
  setHeader(name: string, value: string): void {
    this.#headers = this.#headers.filter(([k]) => k.toLowerCase() !== name.toLowerCase());
    this.#headers.push([name, value]);
  }
  /** Adds a header value, keeping the ones already there: one answer can carry several Set-Cookie. */
  addHeader(name: string, value: string): void {
    this.#headers.push([name, value]);
  }
  /** Whether the response is set (status, string, json, bytes): a middleware that answers ends its route's chain. */
  get answered(): boolean {
    return this.#answered;
  }
  status(code: number): void {
    this.#answered = true;
    this.#status = code;
    this.#out = Buffer.alloc(0);
  }
  string(code: number, text: string): void {
    this.bytes(code, Buffer.from(text, "utf8"), "text/plain; charset=utf-8");
  }
  json(code: number, value: unknown): void {
    this.bytes(code, Buffer.from(JSON.stringify(value), "utf8"), "application/json; charset=utf-8");
  }
  bytes(code: number, data: Buffer, contentType: string): void {
    this.#answered = true;
    this.#status = code;
    this.#out = data;
    this.setHeader("Content-Type", contentType);
  }

  /** Calls another executable over graft-engine's pipes. It works only if graft-engine's config puts both in a common `network` group; otherwise the status is 403. */
  service(name: string, method: string, path: string, body?: string | Buffer): Promise<Reply> {
    return this.#app.service(name, method, path, body);
  }

  // -- WebSockets: graft-engine holds the connections; these decide and push ------------------------

  /** The connection a request is about (0 when it is not a WebSocket event). Set by graft-engine. */
  get wsConn(): number {
    const n = Number(this.#req.header("X-Graft-WS-Conn") ?? 0);
    return Number.isInteger(n) && n > 0 ? n : 0;
  }

  /** Whether the message being handled is binary rather than text. */
  get wsBinary(): boolean {
    return this.#req.header("X-Graft-WS-Type") === "binary";
  }

  /** Lets a connecting client in, putting it in the named channels. */
  wsAccept(...channels: string[]): void {
    if (channels.length > 0) this.setHeader("X-Graft-WS-Subscribe", channels.join(","));
    this.status(200);
  }

  async #ws(method: string, target: string, body: string | Buffer = Buffer.alloc(0)): Promise<Buffer> {
    const r = await this.#app.call(method, target, Buffer.from(body));
    if (Math.floor(r.status / 100) !== 2) throw new GraftError(`graft: websocket call: status ${r.status}: ${r.body.subarray(0, 512).toString().trim()}`);
    return r.body;
  }

  async #publish(channel: string, data: string | Buffer, suffix: string): Promise<number> {
    if (!channel) throw new GraftError("graft: empty channel name");
    const reply = await this.#ws("POST", `/ws/publish/${encodeURIComponent(channel)}${suffix}`, data);
    const n = parseInt(reply.toString().trim(), 10);
    return Number.isNaN(n) ? 0 : n;
  }

  /** Sends a text message to every client of this executable in `channel`; resolves to how many it was sent to. Channels belong to the executable: no other can hear them. Call it from any request, or from a cron job. */
  publish(channel: string, data: string | Buffer): Promise<number> {
    return this.#publish(channel, data, "");
  }
  publishBinary(channel: string, data: string | Buffer): Promise<number> {
    return this.#publish(channel, data, "?type=binary");
  }
  /** Puts a connected client in a channel. */
  async wsSubscribe(conn: number, channel: string): Promise<void> {
    await this.#ws("PUT", `/ws/subscribe/${Math.trunc(conn)}/${encodeURIComponent(channel)}`);
  }
  async wsUnsubscribe(conn: number, channel: string): Promise<void> {
    await this.#ws("DELETE", `/ws/subscribe/${Math.trunc(conn)}/${encodeURIComponent(channel)}`);
  }
  /** Sends a text message to one client. */
  async wsSend(conn: number, data: string | Buffer): Promise<void> {
    await this.#ws("POST", `/ws/send/${Math.trunc(conn)}`, data);
  }
  /** Ends a client's connection with a close code (1000 normal; 4000-4999 are yours) and reason. */
  async wsClose(conn: number, code = 1000, reason = ""): Promise<void> {
    await this.#ws("DELETE", `/ws/conn/${Math.trunc(conn)}?code=${Math.trunc(code)}&reason=${encodeURIComponent(reason)}`);
  }

  result(): { status: number; headers: Headers; body: Buffer } {
    return { status: this.#status, headers: this.#headers, body: this.#out };
  }
}

/** Thrown by an onConnect handler to turn a WebSocket client away (403, with this text). */
export class Refused extends Error {}

type Handler = (c: Ctx) => void | Promise<void>;

/** One handler running fns in order until one of them answers. */
function chain(fns: Handler[]): Handler {
  if (fns.length === 1) return fns[0];
  const list = [...fns];
  return async (c: Ctx) => {
    for (const f of list) {
      await f(c);
      if (c.answered) return;
    }
  };
}
type Init = (cache: Cache) => void | Promise<void>;

export class App {
  readonly cache: Cache;
  #router = new Router<Handler>();
  #inits: Init[] = [];
  #crons = new Map<string, { spec: string; fn: Handler }>();
  #link = new Link();
  #log: (line: string) => void;
  // Where calls to graft-engine go (the pipe; a test swaps it) and what time handlers see.
  #caller: Caller["call"] = (m, t, b) => this.#link.call(m, t, b);
  #clock: () => Date = () => new Date();
  // What the manifest reports.
  #decls: { method: string; path: string }[] = [];
  #cors: Cors | null = null;
  #corsPaths: [string, Cors][] = [];
  #egress: string[] = [];

  constructor(opts: { log?: (line: string) => void } = {}) {
    this.#log = opts.log ?? ((s) => console.error(s));
    this.cache = new Cache({ call: (m, t, b) => this.#caller(m, t, b) });
  }

  /** The current time handlers see. */
  now(): Date {
    return this.#clock();
  }

  /** Registers a route for a method and pattern (`/users/:id`, `/files/*path`).
   *  With functions they run in order, middlewares first and the handler last; the chain stops at the first one that
   *  answers (status, string, json, bytes), as a middleware that refuses the request does. With none the route is only
   *  registered: graft learns it (the manifest reports it) and the program's own router serves it (this SDK answers
   *  404 for it). */
  route(method: string, pattern: string, ...fns: Handler[]): void {
    method = method.toUpperCase();
    if (fns.length > 0) this.#router.add(method, pattern, chain(fns));
    this.#declare(method, routePattern(pattern));
  }

  #declare(method: string, path: string): void {
    if (!this.#decls.some((d) => d.method === method && d.path === path)) this.#decls.push({ method, path });
  }

  /** Sets the CORS rule for every path that has no rule of its own. Call it once. */
  cors(rule: Cors): void {
    if (this.#cors !== null) throw new Error("graft: cors: the app's cors rule is set twice");
    this.#cors = rule;
  }

  /** Sets the CORS rule for the paths of one route pattern (translated the way routes are: "/public/*rest" covers "/public/*"). A path has at most one rule. */
  corsPath(pattern: string, rule: Cors): void {
    const path = enginePattern(pattern);
    if (this.#corsPaths.some(([p]) => p === path)) throw new Error(`graft: corsPath: ${JSON.stringify(path)} already has a cors rule`);
    this.#corsPaths.push([path, rule]);
  }

  /** Declares the external DNS names this program will contact (e.g. "api.example.com").
   *  The manifest reports them and graft-engine confines this program's DNS to exactly these
   *  names: anything else does not resolve. The program makes those calls itself, directly —
   *  graft-engine only enforces the DNS. */
  egress(hosts: string[]): void {
    for (const h of hosts) if (!this.#egress.includes(h)) this.#egress.push(h);
  }

  /** What `--graft-manifest` prints: the routes in the form graft-engine can serve, and the CORS rules. */
  manifest(): Manifest {
    const m: Manifest = { graft_manifest: 1, sdk: "node", routes: this.#decls.map((d) => ({ ...d })) };
    if (this.#egress.length > 0) m.egress = [...this.#egress];
    if (this.#cors !== null || this.#corsPaths.length > 0) {
      m.cors = {};
      if (this.#cors !== null) m.cors.default = corsJson(this.#cors);
      if (this.#corsPaths.length > 0) m.cors.paths = this.#corsPaths.map(([path, r]) => ({ path, ...corsJson(r) }));
    }
    return m;
  }

  /** A client to test this app without graft-engine: its cache becomes in-memory and its clock the test's. Calling it again starts over. */
  test(): TestClient {
    const mem = new MemTransport();
    this.#caller = (m, t, b) => mem.call(m, t, b);
    this.#clock = () => new Date(mem.now);
    return new TestClient(this, mem);
  }

  /** Runs one request through the router and handler (what a real run does for each request, and what the test client calls). */
  dispatch(req: Request): Promise<{ status: number; headers: Headers; body: Buffer }> {
    return this.#handle(req);
  }
  get(pattern: string, ...fns: Handler[]): void {
    this.route("GET", pattern, ...fns);
  }
  head(pattern: string, ...fns: Handler[]): void {
    this.route("HEAD", pattern, ...fns);
  }
  post(pattern: string, ...fns: Handler[]): void {
    this.route("POST", pattern, ...fns);
  }
  put(pattern: string, ...fns: Handler[]): void {
    this.route("PUT", pattern, ...fns);
  }
  delete(pattern: string, ...fns: Handler[]): void {
    this.route("DELETE", pattern, ...fns);
  }
  patch(pattern: string, ...fns: Handler[]): void {
    this.route("PATCH", pattern, ...fns);
  }
  options(pattern: string, ...fns: Handler[]): void {
    this.route("OPTIONS", pattern, ...fns);
  }

  /** A setup step: runs once, when graft-engine deploys the executable (the run started with --graft-init), in declaration order; never while serving. */
  init(fn: Init): void {
    this.#inits.push(fn);
  }

  /**
   * Declares a cron job. `spec` is a typed Schedule (`daily(at(3))`), 5 cron fields (`"0 3 * * *"`) or words
   * (`"daily at 3am"`), always UTC. graft-engine reads it (it refuses a job it cannot read or that would run more than hourly)
   * and runs it by calling `POST /__cron/<key>`, which is the only way the job can be started.
   */
  cron(key: string, spec: Schedule | string, fn: Handler): void {
    if (!CRON_KEY.test(key)) throw new Error(`graft: cron key ${JSON.stringify(key)} must be 1-64 characters from A-Z a-z 0-9 . _ -`);
    const fields = String(spec).trim().split(/\s+/).filter(Boolean);
    if (fields.length === 0) throw new Error("graft: cron spec is empty");
    if (this.#crons.has(key)) throw new Error(`graft: cron key ${JSON.stringify(key)} registered twice`);
    this.#crons.set(key, { spec: fields.join(" "), fn });
  }

  /**
   * Serves the WebSocket clients of `path` (add `route WS <path> <process>` to graft-engine's config). `onConnect(c)` decides whether
   * a client may join: return the channels to put it in, or throw `Refused(text)` to turn it away (403). `onMessage(c)` handles a
   * message (`c.body`, `c.wsConn`): answer with `c.string(200, reply)` to reply to that client, or answer nothing. A status of 300
   * or more ends the connection. `onClose(c)` is told a client has gone.
   */
  websocket(
    path: string,
    on: { onConnect?: (c: Ctx) => string[] | void | Promise<string[] | void>; onMessage?: Handler; onClose?: Handler },
  ): void {
    const refuse = (c: Ctx) => c.string(400, "this path is for websocket clients");
    this.#declare("WS", enginePattern(path));
    this.#router.add("GET", path, async (c) => {
      if (!on.onConnect || c.header("X-Graft-WS") !== "connect") return refuse(c);
      let channels: string[] | void;
      try {
        channels = await on.onConnect(c);
      } catch (e) {
        if (e instanceof Refused) return c.string(403, e.message);
        throw e;
      }
      c.wsAccept(...(channels ?? []));
    });
    this.#router.add("POST", path, async (c) => {
      if (!on.onMessage || c.header("X-Graft-WS") !== "message") return refuse(c);
      await on.onMessage(c);
    });
    this.#router.add("DELETE", path, async (c) => {
      if (c.header("X-Graft-WS") !== "close") return refuse(c);
      await on.onClose?.(c);
      c.status(204);
    });
  }

  /** A call to graft-engine over the pipe (cache, cron, websocket, service). */
  call(method: string, target: string, body: Buffer = Buffer.alloc(0)): Promise<Reply> {
    return this.#caller(method, target, body);
  }

  service(name: string, method: string, path: string, body: string | Buffer = Buffer.alloc(0)): Promise<Reply> {
    if (!SERVICE_NAME.test(name)) return Promise.reject(new Error(`graft: bad service name ${JSON.stringify(name)} (letters, digits, - and _; account@service for another account's)`));
    if (!path.startsWith("/")) path = "/" + path;
    return this.#caller(method.toUpperCase(), `/service/${name}${path}`, Buffer.from(body));
  }

  /** The init steps, in order: null when they all went well, else why not. */
  async runSteps(): Promise<string | null> {
    for (const [i, step] of this.#inits.entries()) {
      try {
        await step(this.cache);
      } catch (e) {
        return `graft: init step ${i + 1} failed: ${(e as Error).message}`;
      }
    }
    return null;
  }

  /** The init run: the steps in order, then the cron registration (this SDK has no cron jobs, so it registers none). Null when it went well, else why not. */
  async runInit(input: ByteReader, write: Write): Promise<string | null> {
    this.#link.attach(input, write);
    const failed = await this.runSteps();
    if (failed !== null) return failed;
    try {
      const lines = [...this.#crons.keys()].sort().map((k) => `${k} ${this.#crons.get(k)!.spec}\n`).join("");
      const r = await this.#link.call("PUT", "/cron", Buffer.from(lines));
      if (Math.floor(r.status / 100) !== 2) return `graft: register: status ${r.status}: ${r.body.toString().trim()}`;
    } catch (e) {
      return (e as Error).message;
    }
    return null;
  }

  /** Serves requests from input to write, one at a time, each answered before the next is read. Null at a clean end, else why it stopped. */
  async serve(input: ByteReader, write: Write, opts: { expected?: number; bootUs?: number } = {}): Promise<string | null> {
    this.#link.attach(input, write);
    let boot = opts.bootUs;
    let answered = 0;
    for (;;) {
      let req: Request | null;
      try {
        req = await this.#link.readRequest();
      } catch (e) {
        return (e as Error).message; // the requests before it were already answered
      }
      if (req === null) return null;
      const started = process.hrtime.bigint();
      const { status, headers, body } = await this.#handle(req);
      const extra: Headers = [...headers, ["X-Graft-Handler-Us", String((process.hrtime.bigint() - started) / 1000n)]];
      const rid = req.header("X-Graft-Req");
      if (rid !== null) extra.push(["X-Graft-Req", rid]); // graft-engine matches answers to requests by this id
      if (boot !== undefined) extra.push(["X-Graft-Boot-Us", String(boot)]);
      try {
        await write(this.#render(status, extra, body));
      } catch (e) {
        return `cannot write an answer: ${(e as Error).message}`;
      }
      boot = undefined; // a process is started once: only its first answer reports the start
      answered++;
      if (opts.expected && answered >= opts.expected) return null; // everything this run was handed is answered
    }
  }

  /** Adapts this app's routes to a Node HTTP handler: the same registrations serve here as over the pipes. */
  httpHandler(): (req: IncomingMessage, res: ServerResponse) => Promise<void> {
    return async (req, res) => {
      const chunks: Buffer[] = [];
      for await (const c of req) chunks.push(c as Buffer);
      const headers: Headers = [];
      for (const [k, v] of Object.entries(req.headers)) {
        if (Array.isArray(v)) for (const one of v) headers.push([k, one]);
        else if (v !== undefined) headers.push([k, v]);
      }
      const graftReq = new Request(req.method ?? "GET", req.url ?? "/", headers, Buffer.concat(chunks));
      const { status, headers: rh, body } = await this.#handle(graftReq);
      for (const [k, v] of rh) {
        if (k.toLowerCase().startsWith("x-graft-")) continue;
        res.setHeader(k, v);
      }
      res.writeHead(status);
      res.end(body);
    };
  }

  /** Starts this app's HTTP server on `port` (the pipe link is the caller's to attach, see runHttp). */
  async listenHttp(port: number): Promise<Server> {
    const server = createServer(this.httpHandler());
    await new Promise<void>((resolve, reject) => {
      server.once("error", reject);
      server.listen(port, "0.0.0.0", () => resolve());
    });
    return server;
  }

  /**
   * The executable's main in HTTP mode: --graft-manifest and --graft-init behave exactly as in
   * run(); otherwise the pipe link runs in the background (cache/cron/service calls from
   * handlers, cron fires arriving over the pipe) and the app serves HTTP on $PORT (8080 when
   * unset), which graft-engine proxies to. Never returns.
   */
  async runHttp(argv: string[] = process.argv.slice(2), env: NodeJS.ProcessEnv = process.env): Promise<never> {
    const protocolOut = process.stdout.write.bind(process.stdout) as (b: Buffer, cb: (e?: Error | null) => void) => boolean;
    process.stdout.write = process.stderr.write.bind(process.stderr) as typeof process.stdout.write;
    if (argv.includes("--graft-manifest")) {
      await new Promise<void>((resolve, reject) => protocolOut(Buffer.from(JSON.stringify(this.manifest()) + "\n"), (e) => (e ? reject(e) : resolve())));
      process.exit(0);
    }
    const input = new ByteReader();
    process.stdin.on("data", (b: Buffer) => input.push(b));
    process.stdin.on("end", () => input.end());
    process.stdin.on("error", () => input.end());
    const write: Write = (b) => new Promise((resolve, reject) => protocolOut(b, (e) => (e ? reject(e) : resolve())));
    this.#link.attachThreaded(input, write, async (req) => {
      const { status, headers, body } = await this.#handle(req);
      const extra: Headers = [...headers];
      const rid = req.header("X-Graft-Req");
      if (rid !== null) extra.push(["X-Graft-Req", rid]);
      await write(this.#render(status, extra, body));
    });
    let problem: string | null;
    if (argv.includes("--graft-init")) {
      problem = await this.runInit(input, write);
    } else {
      const port = Number(env.PORT || "8080") || 8080;
      const server = await this.listenHttp(port);
      console.error(`[graft-node] serving HTTP on ${port}`);
      await new Promise<void>((resolve) => server.once("close", () => resolve()));
      problem = null;
    }
    if (problem) console.error(`graft: ${problem}`);
    process.exit(problem ? 1 : 0);
  }

  async #handle(req: Request): Promise<{ status: number; headers: Headers; body: Buffer }> {    const text = (status: number, msg: string) => ({ status, headers: [["Content-Type", "text/plain; charset=utf-8"]] as Headers, body: Buffer.from(msg) });
    // A cron fire is graft-engine's own request, marked by a header it adds (and strips from outsiders).
    const claimed = req.header("X-Graft-Cron");
    if (req.path.startsWith("/__cron/") && claimed !== null) {
      const key = req.path.slice("/__cron/".length);
      const job = this.#crons.get(key);
      if (!job || claimed !== key) return text(404, "not found");
      const ctx = new Ctx(req, {}, this);
      try {
        await job.fn(ctx);
      } catch (e) {
        if (e instanceof HttpError) return text(e.status, e.message);
        this.#log(`graft: cron job ${key} failed: ${(e as Error).stack ?? e}`);
        return text(500, "internal error");
      }
      return ctx.result();
    }
    const m = this.#router.lookup(req.method, req.path);
    if ("status" in m) return text(m.status, m.status === 404 ? "not found" : "method not allowed");
    const ctx = new Ctx(req, m.params, this);
    try {
      await m.fn(ctx);
    } catch (e) {
      if (e instanceof HttpError) return text(e.status, e.message);
      this.#log(`graft: handler for ${req.method} ${req.path} failed: ${(e as Error).stack ?? e}`); // the cause is for the operator, not the client
      return text(500, "internal error");
    }
    return ctx.result();
  }

  /** The bytes of one answer. graft-engine's parser stops at a response bigger than its limits, which would fail every answer after it, so those become a 500 here. */
  #render(status: number, headers: Headers, body: Buffer): Buffer {
    const text500 = (msg: string) => encodeResponse(500, [["Content-Type", "text/plain; charset=utf-8"]], Buffer.from(msg));
    let data: Buffer;
    try {
      data = encodeResponse(status, headers, body);
    } catch (e) {
      this.#log(String((e as Error).message));
      return text500("internal error");
    }
    if (body.length > MAX_BODY_BYTES || data.indexOf("\r\n\r\n") > MAX_HEADER_BYTES) {
      this.#log("graft: response too large; answering 500 instead");
      return text500("response too large");
    }
    return data;
  }

  /** For a program that serves HTTP with its own server and router and uses this App only to tell graft what it
   *  serves (routes registered with no function, CORS, egress). Await it first: when graft-engine runs the program to
   *  ask (--graft-manifest) or to set it up (--graft-init: init steps and cron jobs), it answers and exits; otherwise
   *  it resolves and the program goes on to serve. Cache, cron fires and service calls need runHttp(). */
  async handleGraftRuns(argv: string[] = process.argv.slice(2)): Promise<void> {
    if (argv.includes("--graft-manifest") || argv.includes("--graft-init")) await this.run(argv);
  }

  /** The executable's main: the process entry point. `--graft-init` runs setup, anything else serves the batch on stdin to stdout. Never returns. */
  async run(argv: string[] = process.argv.slice(2), env: NodeJS.ProcessEnv = process.env): Promise<never> {
    // stdout belongs to the protocol: a stray console.log must not corrupt it
    const protocolOut = process.stdout.write.bind(process.stdout) as (b: Buffer, cb: (e?: Error | null) => void) => boolean;
    process.stdout.write = process.stderr.write.bind(process.stderr) as typeof process.stdout.write;
    if (argv.includes("--graft-manifest")) {
      await new Promise<void>((resolve, reject) => protocolOut(Buffer.from(JSON.stringify(this.manifest()) + "\n"), (e) => (e ? reject(e) : resolve())));
      process.exit(0);
    }
    const input = new ByteReader();
    process.stdin.on("data", (b: Buffer) => input.push(b));
    process.stdin.on("end", () => input.end());
    process.stdin.on("error", () => input.end());
    const write: Write = (b) => new Promise((resolve, reject) => protocolOut(b, (e) => (e ? reject(e) : resolve())));
    let problem: string | null;
    if (argv.includes("--graft-init")) {
      problem = await this.runInit(input, write);
    } else {
      const spawned = BigInt(/^\d+$/.test(env.GRAFT_SPAWN_UNIX_NANOS ?? "") ? env.GRAFT_SPAWN_UNIX_NANOS! : 0);
      const bootUs = spawned > 0n && IMPORTED_NS >= spawned ? Number((IMPORTED_NS - spawned) / 1000n) : undefined;
      const batch = argv.find((a) => a.startsWith("--graft-batch="));
      const expected = batch ? Math.max(0, parseInt(batch.split("=")[1], 10) || 0) : 0;
      problem = await this.serve(input, write, { expected, bootUs });
    }
    if (problem) console.error(`graft: ${problem}`);
    process.exit(problem ? 1 : 0);
  }
}
