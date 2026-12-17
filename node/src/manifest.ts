// The manifest is the one description of an app the platform reads: the routes it serves and the cross-origin callers it
// allows. It is built from what the code registers, so it cannot drift from the code. `<script> --graft-manifest`
// prints it as one JSON document and exits without serving.

/**
 * One CORS rule. Origins are exact ("https://app.example.com"), a wildcard subdomain ("https://*.example.com"), "null"
 * or "*"; there are no regular expressions. `methods` default to GET, HEAD and POST. `credentials` cannot be combined
 * with the origin "*". `maxAge` is how many seconds a browser may remember a preflight (at most 86400). graft-engine
 * enforces the rules before it starts the script: it answers preflights itself and refuses other origins with 403.
 */
export interface Cors {
  origins: string[];
  methods?: string[];
  headers?: string[];
  expose?: string[];
  credentials?: boolean;
  maxAge?: number;
}

export interface CorsRuleJson {
  origins: string[];
  methods?: string[];
  headers?: string[];
  expose?: string[];
  credentials?: true;
  max_age?: number;
}

export interface ManifestRoute {
  method: string;
  path: string;
}

/** What `--graft-manifest` prints. */
export interface Manifest {
  graft_manifest: 1;
  sdk: "node";
  routes: ManifestRoute[];
  cors?: { default?: CorsRuleJson; paths?: (CorsRuleJson & { path: string })[] };
  /** External DNS names this program contacts, declared in code via `egress`. */
  egress?: string[];
}

export function corsJson(c: Cors): CorsRuleJson {
  const out: CorsRuleJson = { origins: [...c.origins] };
  if (c.methods?.length) out.methods = [...c.methods];
  if (c.headers?.length) out.headers = [...c.headers];
  if (c.expose?.length) out.expose = [...c.expose];
  if (c.credentials) out.credentials = true;
  if (c.maxAge !== undefined) out.max_age = c.maxAge;
  return out;
}

/**
 * The route graft-engine can serve for one of this SDK's patterns: an exact path, or `prefix/*`. A pattern with a
 * parameter or a wildcard ("/users/:id", "/files/*path") becomes the prefix before its first one ("/users/*"); the app
 * still routes finely inside it.
 */
export function enginePattern(pattern: string): string {
  const trimmed = pattern.replace(/^\//, "").replace(/\/$/, "");
  const segs = trimmed === "" ? [] : trimmed.split("/");
  const i = segs.findIndex((s) => s.startsWith(":") || s.startsWith("*"));
  if (i < 0) return "/" + segs.join("/");
  return i === 0 ? "/*" : "/" + segs.slice(0, i).join("/") + "/*";
}

/** A route as graft-engine matches it: each ":name" segment matches one segment and a trailing "*name" becomes "/*"
 *  (whatever follows). "/sites/:id/pages/:page" is reported as it is, so graft-engine passes exactly the registered
 *  paths to the program and answers 404 for the rest. */
export function routePattern(pattern: string): string {
  const trimmed = pattern.replace(/^\//, "").replace(/\/$/, "");
  const segs = trimmed === "" ? [] : trimmed.split("/");
  if (segs.length > 0 && segs[segs.length - 1].startsWith("*")) segs[segs.length - 1] = "*";
  return "/" + segs.join("/");
}
