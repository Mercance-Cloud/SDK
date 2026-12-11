// Path patterns: literal segments, `:param`, and a last `*rest` that takes the remaining segments.
type Seg = { kind: number; text: string };
const WILDCARD = 0;
const PARAM = 1;
const LITERAL = 2;

export type Match<T> = { fn: T; params: Record<string, string> } | { status: 404 | 405 };

const segments = (path: string) => path.split("/").filter((s) => s !== "");

function decode(s: string): string | null {
  try {
    return decodeURIComponent(s);
  } catch {
    return null; // a malformed escape matches nothing
  }
}

export class Router<T> {
  #routes: { method: string; pattern: string; segs: Seg[]; fn: T }[] = [];

  add(method: string, pattern: string, fn: T): void {
    method = method.toUpperCase();
    if (!pattern.startsWith("/")) throw new Error(`graft: route pattern ${JSON.stringify(pattern)} must start with /`);
    const parts = segments(pattern);
    const segs: Seg[] = parts.map((p, i) => {
      if (p.startsWith(":") && p.length > 1) return { kind: PARAM, text: p.slice(1) };
      if (p.startsWith("*") && p.length > 1) {
        if (i !== parts.length - 1) throw new Error(`graft: wildcard in ${JSON.stringify(pattern)} must be the last segment`);
        return { kind: WILDCARD, text: p.slice(1) };
      }
      return { kind: LITERAL, text: p };
    });
    if (this.#routes.some((r) => r.method === method && r.pattern === pattern)) throw new Error(`graft: route ${method} ${pattern} registered twice`);
    this.#routes.push({ method, pattern, segs, fn });
  }

  lookup(method: string, path: string): Match<T> {
    const parts = segments(path);
    let best: { fn: T; params: Record<string, string>; score: number[] } | null = null;
    let exists = false;
    for (const r of this.#routes) {
      const m = this.#match(r.segs, parts);
      if (m === null) continue;
      exists = true;
      if (r.method === method && (best === null || better(m.score, best.score))) best = { fn: r.fn, params: m.params, score: m.score };
    }
    if (best) return { fn: best.fn, params: best.params };
    return { status: exists ? 405 : 404 };
  }

  #match(segs: Seg[], parts: string[]): { params: Record<string, string>; score: number[] } | null {
    const params: Record<string, string> = {};
    const score: number[] = [];
    for (let i = 0; i < segs.length; i++) {
      const { kind, text } = segs[i];
      if (kind === WILDCARD) {
        if (parts.length <= i) return null;
        const rest = parts.slice(i).map(decode);
        if (rest.includes(null)) return null;
        params[text] = rest.join("/");
        score.push(WILDCARD);
        return { params, score };
      }
      if (i >= parts.length) return null;
      const d = decode(parts[i]);
      if (d === null) return null;
      if (kind === LITERAL) {
        if (d !== text) return null;
      } else {
        params[text] = d;
      }
      score.push(kind);
    }
    return parts.length === segs.length ? { params, score } : null;
  }
}

function better(a: number[], b: number[]): boolean {
  for (let i = 0; i < Math.min(a.length, b.length); i++) if (a[i] !== b[i]) return a[i] > b[i];
  return false;
}
