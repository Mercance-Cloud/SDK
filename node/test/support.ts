import { ByteReader, readMessage } from "../src/http.ts";
import type { Request, Response } from "../src/http.ts";
import { App } from "../src/index.ts";

export const raw = (method: string, path: string, body = "", extra = "") =>
  `${method} ${path} HTTP/1.1\r\nHost: t\r\n${extra}Content-Length: ${Buffer.byteLength(body)}\r\n\r\n${body}`;

export type OnCall = (call: Request) => { status: number; body?: string };

/** Plays graft-engine: feeds `input`, collects what the app writes, and answers its calls (X-Graft-Call). */
export async function play(app: App, input: string, opts: { onCall?: OnCall; expected?: number; init?: boolean } = {}) {
  const inp = new ByteReader();
  const written: (Request | Response)[] = [];
  const write = async (b: Buffer) => {
    const m = (await readMessage(replay(b)))!;
    written.push(m);
    if (m.kind === "request" && m.header("X-Graft-Call") && opts.onCall) {
      const r = opts.onCall(m);
      const body = r.body ?? "";
      inp.push(Buffer.from(`HTTP/1.1 ${r.status} X\r\nX-Graft-Call: ${m.header("X-Graft-Call")}\r\nContent-Length: ${Buffer.byteLength(body)}\r\n\r\n${body}`, "latin1"));
    }
  };
  inp.push(Buffer.from(input, "latin1"));
  if (!opts.expected) inp.end();
  const result = opts.init ? await app.runInit(inp, write) : await app.serve(inp, write, { expected: opts.expected });
  return { result, written, answers: written.filter((m): m is Response => m.kind === "response"), calls: written.filter((m): m is Request => m.kind === "request") };
}
export function replay(b: Buffer) {
  const r = new ByteReader();
  r.push(b);
  r.end();
  return r;
}
export const quiet = () => new App({ log: () => {} });
export const text = (m: Response) => m.body.toString();
