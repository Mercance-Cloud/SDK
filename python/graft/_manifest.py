"""The manifest is the one description of an app the platform reads: the routes it serves and the cross-origin callers
it allows. It is built from what the code registers, so it cannot drift from the code. `<script> --graft-manifest`
prints it as one JSON document and exits without serving."""


class Cors:
    """One CORS rule. Origins are exact ("https://app.example.com"), a wildcard subdomain ("https://*.example.com"),
    "null" or "*"; there are no regular expressions. methods default to GET, HEAD and POST. credentials cannot be
    combined with the origin "*". max_age is how many seconds a browser may remember a preflight (at most 86400).
    graft-engine enforces the rules before it starts the script: it answers preflights itself and refuses other
    origins with 403."""

    def __init__(self, origins, methods=None, headers=None, expose=None, credentials=False, max_age=None):
        self.origins = list(origins)
        self.methods = list(methods or [])
        self.headers = list(headers or [])
        self.expose = list(expose or [])
        self.credentials = bool(credentials)
        self.max_age = max_age

    def _fields(self):
        out = {"origins": list(self.origins)}
        for name in ("methods", "headers", "expose"):
            if getattr(self, name):
                out[name] = list(getattr(self, name))
        if self.credentials:
            out["credentials"] = True
        if self.max_age is not None:
            out["max_age"] = self.max_age
        return out


def engine_pattern(pattern):
    """The route graft-engine can serve for one of this SDK's patterns: an exact path, or `prefix/*`. A pattern with a
    parameter or a wildcard ("/users/:id", "/files/*path") becomes the prefix before its first one ("/users/*"); the
    app still routes finely inside it."""
    segs = [s for s in pattern.strip("/").split("/")] if pattern.strip("/") else []
    for i, s in enumerate(segs):
        if s.startswith(":") or s.startswith("*"):
            return "/" + "/".join(segs[:i]) + "/*" if i else "/*"
    return "/" + "/".join(segs)


def route_pattern(pattern):
    """A route as graft-engine matches it: each ":name" segment matches one segment and a trailing "*name" becomes
    "/*" (whatever follows). "/sites/:id/pages/:page" is reported as it is, so graft-engine passes exactly the
    registered paths to the program and answers 404 for the rest."""
    segs = pattern.strip("/").split("/") if pattern.strip("/") else []
    if segs and segs[-1].startswith("*"):
        segs[-1] = "*"
    return "/" + "/".join(segs)
