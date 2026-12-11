// The HTTP/1.1 subset graft-engine speaks over the pipes, as strict as graft-engine's own parser (and Go's
// net/http), so a message one side accepts the other does too.
import { STATUS_CODES } from "node:http";

export const MAX_HEADER_BYTES = 16 * 1024;
export const MAX_BODY_BYTES = 10 * 1024 * 1024;
const TOKEN = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
const BAD_VALUE = /[^\t\x20-\x7e\x80-\xff]/; // what may not be written into a header value

export class ParseError extends Error {}

export type Headers = [string, string][];

function find(headers: Headers, name: string): string | null {
  const want = name.toLowerCase();
  for (const [k, v] of headers) if (k.toLowerCase() === want) return v;
  return null;
}

export class Request {
  readonly kind = "request";
  readonly method: string;
  readonly target: string;
  readonly headers: Headers;
  readonly body: Buffer;
  constructor(method: string, target: string, headers: Headers, body: Buffer) {
    this.method = method;
    this.target = target;
    this.headers = headers;
    this.body = body;
  }
  get path(): string {
    const i = this.target.indexOf("?");
    return i < 0 ? this.target : this.target.slice(0, i);
  }
  get query(): string {
    const i = this.target.indexOf("?");
    return i < 0 ? "" : this.target.slice(i + 1);
  }
  header(name: string): string | null {
    return find(this.headers, name);
  }
}

export class Response {
  readonly kind = "response";
  readonly status: number;
  readonly headers: Headers;
  readonly body: Buffer;
  constructor(status: number, headers: Headers, body: Buffer) {
    this.status = status;
    this.headers = headers;
    this.body = body;
  }
  header(name: string): string | null {
    return find(this.headers, name);
  }
}

export type Message = Request | Response;

/** Bytes arriving from a stream, read as lines and exact counts. */
export class ByteReader {
  #chunks: Buffer[] = [];
  #size = 0;
  #ended = false;
  #waiting: (() => void)[] = [];

  push(chunk: Uint8Array): void {
    if (chunk.length === 0) return;
    this.#chunks.push(Buffer.from(chunk.buffer, chunk.byteOffset, chunk.length));
    this.#size += chunk.length;
    this.#wake();
  }

  end(): void {
    this.#ended = true;
    this.#wake();
  }

  #wake(): void {
    const w = this.#waiting;
    this.#waiting = [];
    for (const f of w) f();
  }

  #more(): Promise<void> {
    return new Promise((resolve) => this.#waiting.push(resolve));
  }

  #take(n: number): Buffer {
    const out = Buffer.allocUnsafe(n);
    let at = 0;
    while (at < n) {
      const c = this.#chunks[0];
      const want = n - at;
      if (c.length <= want) {
        c.copy(out, at);
        at += c.length;
        this.#chunks.shift();
      } else {
        c.copy(out, at, 0, want);
        this.#chunks[0] = c.subarray(want);
        at += want;
      }
    }
    this.#size -= n;
    return out;
  }

  /** The next line including its "\n", or at most `max` bytes if there is none that soon; null at the end of the input. */
  async readLine(max: number): Promise<Buffer | null> {
    let scanned = 0;
    for (;;) {
      let at = -1;
      let seen = 0;
      for (const c of this.#chunks) {
        if (seen >= max) break;
        const limit = Math.min(c.length, max - seen);
        const i = c.subarray(0, limit).indexOf(10);
        if (i >= 0) {
          at = seen + i + 1;
          break;
        }
        seen += limit;
      }
      scanned = seen;
      if (at > 0) return this.#take(at);
      if (scanned >= max) return this.#take(max);
      if (this.#ended) return this.#size === 0 ? null : this.#take(this.#size);
      await this.#more();
    }
  }

  /** Exactly n bytes, or fewer if the input ends first. */
  async read(n: number): Promise<Buffer> {
    while (this.#size < n && !this.#ended) await this.#more();
    return this.#take(Math.min(n, this.#size));
  }
}

/** The next message, a Request or a Response; null at a clean end of input. */
export async function readMessage(r: ByteReader): Promise<Message | null> {
  const first = await r.readLine(MAX_HEADER_BYTES + 3);
  if (first === null) return null;
  if (first[first.length - 1] !== 10) throw new ParseError("start line too long or cut short");
  let used = first.length;
  const start = first.toString("latin1").replace(/\r?\n$/, "");
  const headers: Headers = [];
  for (;;) {
    const raw = await r.readLine(MAX_HEADER_BYTES + 3 - used);
    if (raw === null) throw new ParseError("input ended inside the headers");
    if (raw[raw.length - 1] !== 10) throw new ParseError("header section too large or cut short");
    used += raw.length;
    if (used > MAX_HEADER_BYTES + 2) throw new ParseError("headers too large");
    const line = raw.toString("latin1").replace(/\r?\n$/, "");
    if (line === "") break;
    if (line[0] === " " || line[0] === "\t") throw new ParseError("folded header lines are not supported");
    const colon = line.indexOf(":");
    const name = colon < 0 ? "" : line.slice(0, colon);
    if (colon < 0 || !TOKEN.test(name)) throw new ParseError(`bad header line ${JSON.stringify(line.slice(0, 40))}`);
    headers.push([name, line.slice(colon + 1).replace(/^[ \t]+|[ \t]+$/g, "")]);
  }
  if (headers.some(([k]) => k.toLowerCase() === "transfer-encoding")) throw new ParseError("chunked bodies are not supported");
  const lengths = new Set(headers.filter(([k]) => k.toLowerCase() === "content-length").map(([, v]) => v));
  if (lengths.size > 1) throw new ParseError("conflicting Content-Length headers");
  let length = 0;
  if (lengths.size === 1) {
    const [v] = lengths;
    if (!/^[0-9]+$/.test(v)) throw new ParseError("bad Content-Length");
    length = Number(v);
    if (length > MAX_BODY_BYTES) throw new ParseError("body too large");
  }
  const body = length > 0 ? await r.read(length) : Buffer.alloc(0);
  if (body.length !== length) throw new ParseError("input ended inside the body");
  if (start.startsWith("HTTP/")) {
    const parts = start.split(" ");
    if (parts.length < 2 || !/^[0-9]+$/.test(parts[1])) throw new ParseError("bad status line");
    return new Response(Number(parts[1]), headers, body);
  }
  const parts = start.split(" ");
  if (parts.length !== 3 || !parts[2].startsWith("HTTP/1.") || !TOKEN.test(parts[0])) throw new ParseError("bad request line");
  return new Request(parts[0], parts[1], headers, body);
}

function head(first: string, headers: Headers, length: number): Buffer {
  let text = first + "\r\n";
  for (const [k, v] of headers) {
    if (k.toLowerCase() === "content-length") continue;
    if (!TOKEN.test(k) || BAD_VALUE.test(v)) throw new Error(`graft: bad header ${JSON.stringify(k)}: it could split the message`);
    text += `${k}: ${v}\r\n`;
  }
  return Buffer.from(`${text}Content-Length: ${length}\r\n\r\n`, "latin1");
}

export function encodeRequest(method: string, target: string, headers: Headers, body: Buffer): Buffer {
  if (!TOKEN.test(method) || /[\s\x00-\x1f\x7f]/.test(target)) throw new Error("graft: bad request line");
  return Buffer.concat([head(`${method} ${target} HTTP/1.1`, headers, body.length), body]);
}

export function encodeResponse(status: number, headers: Headers, body: Buffer): Buffer {
  const reason = STATUS_CODES[status] ?? "Status";
  return Buffer.concat([head(`HTTP/1.1 ${status} ${reason}`, headers, body.length), body]);
}
