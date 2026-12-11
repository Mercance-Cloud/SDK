// The executable's only way to reach graft-engine is the pair of pipes it was started with: no network
// address, no token. A call (cache, cron, service) leaves on stdout as an HTTP request carrying
// X-Graft-Call; graft-engine answers on stdin with a response repeating the id.
//
// Requests are handled one at a time, in order (concurrency, when wanted, is graft-engine starting more
// workers). A call writes its request and then reads the input itself until its reply arrives;
// requests that arrive in the meantime are set aside, in order, and handled next.
import { ByteReader, encodeRequest, readMessage } from "./http.ts";
import type { Request } from "./http.ts";

export class GraftError extends Error {}

export type Write = (bytes: Buffer) => Promise<void>;

export class Link {
  #in: ByteReader | null = null;
  #write: Write | null = null;
  #next = 0;
  #backlog: Request[] = [];

  attach(input: ByteReader, write: Write): void {
    this.#in = input;
    this.#write = write;
    this.#next = 0;
    this.#backlog = [];
  }

  send(bytes: Buffer): Promise<void> {
    return this.#write!(bytes);
  }

  /** The next request, or null when the input has ended. Replies nobody is waiting for are ignored. */
  async readRequest(): Promise<Request | null> {
    const queued = this.#backlog.shift();
    if (queued) return queued;
    for (;;) {
      const m = await readMessage(this.#in!);
      if (m === null || m.kind === "request") return m;
    }
  }

  /** One call to graft-engine and its reply. */
  async call(method: string, target: string, body: Buffer = Buffer.alloc(0)): Promise<{ status: number; body: Buffer }> {
    if (this.#in === null || this.#write === null) throw new GraftError("graft: not running under graft-engine (no pipe to call it on)");
    const id = String(++this.#next);
    try {
      await this.#write(encodeRequest(method, target, [["Host", "graft-engine"], ["X-Graft-Call", id]], body));
      for (;;) {
        const m = await readMessage(this.#in);
        if (m === null) throw new GraftError("graft: input closed before graft-engine replied");
        if (m.kind === "request") this.#backlog.push(m);
        else if (m.header("X-Graft-Call") === id) return { status: m.status, body: m.body };
      }
    } catch (e) {
      if (e instanceof GraftError) throw e;
      throw new GraftError(`graft: the pipe to graft-engine failed: ${(e as Error).message}`);
    }
  }
}
