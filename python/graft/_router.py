from ._http import percent_decode

_LITERAL, _PARAM, _WILDCARD = 2, 1, 0


def _segments(path):
    return [s for s in path.split("/") if s != ""]


class Router:
    def __init__(self):
        self._routes = []

    def add(self, method, pattern, fn):
        method = method.upper()
        if not pattern.startswith("/"):
            raise ValueError(f"graft: route pattern {pattern!r} must start with /")
        segs = []
        parts = _segments(pattern)
        for i, p in enumerate(parts):
            if p.startswith(":") and len(p) > 1:
                segs.append((_PARAM, p[1:]))
            elif p.startswith("*") and len(p) > 1:
                if i != len(parts) - 1:
                    raise ValueError(f"graft: wildcard in {pattern!r} must be the last segment")
                segs.append((_WILDCARD, p[1:]))
            else:
                segs.append((_LITERAL, p))
        if any(r[0] == method and r[1] == pattern for r in self._routes):
            raise ValueError(f"graft: route {method} {pattern} registered twice")
        self._routes.append((method, pattern, segs, fn))

    def lookup(self, method, path):
        """(fn, params, status): status 200, 404 (no such path) or 405 (path exists, not for this method)."""
        parts = _segments(path)
        best, path_exists = None, False
        for m, _, segs, fn in self._routes:
            matched = self._match(segs, parts)
            if matched is None:
                continue
            path_exists = True
            if m == method and (best is None or matched[1] > best[1]):
                best = (fn, matched[1], matched[0])
        if best is not None:
            return best[0], best[2], 200
        return None, {}, 405 if path_exists else 404

    @staticmethod
    def _match(segs, parts):
        params, score = {}, []
        for i, (kind, text) in enumerate(segs):
            if kind == _WILDCARD:
                if len(parts) <= i:
                    return None
                try:
                    params[text] = "/".join(percent_decode(p) for p in parts[i:])
                except UnicodeDecodeError:
                    return None
                score.append(_WILDCARD)
                return params, tuple(score)
            if i >= len(parts):
                return None
            if kind == _LITERAL:
                try:
                    if percent_decode(parts[i]) != text:
                        return None
                except UnicodeDecodeError:
                    return None
            else:
                try:
                    params[text] = percent_decode(parts[i])
                except UnicodeDecodeError:
                    return None
            score.append(kind)
        if len(parts) != len(segs):
            return None
        return params, tuple(score)
