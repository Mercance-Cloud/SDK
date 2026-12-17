package graft

import (
	"encoding/json"
	"fmt"
	"io"
	"strings"
)

// The manifest is the one description of an app that the platform reads: which routes it serves and which
// cross-origin callers it allows. It is built from what the code registers, so it cannot drift from the code.
// `<executable> --graft-manifest` prints it as one JSON document and exits without serving.

// Cors is one CORS rule. Origins are exact ("https://app.example.com"), a wildcard subdomain
// ("https://*.example.com"), "null" or "*". There are no regular expressions. Methods default to GET, HEAD and
// POST. Credentials cannot be combined with the origin "*". graft-engine enforces the rules before it starts
// your executable: it answers preflights itself and refuses other origins with 403.
type Cors struct {
	Origins     []string `json:"origins"`
	Methods     []string `json:"methods,omitempty"`
	Headers     []string `json:"headers,omitempty"`
	Expose      []string `json:"expose,omitempty"`
	Credentials bool     `json:"credentials,omitempty"`
	// MaxAge is how many seconds a browser may remember a preflight (at most 86400).
	MaxAge int `json:"max_age,omitempty"`
}

// CorsPathRule is a Cors rule for the paths one engine pattern covers.
type CorsPathRule struct {
	Path string `json:"path"`
	Cors
}

type ManifestRoute struct {
	Method string `json:"method"`
	Path   string `json:"path"`
}

type ManifestCors struct {
	Default *Cors          `json:"default,omitempty"`
	Paths   []CorsPathRule `json:"paths,omitempty"`
}

type Manifest struct {
	GraftManifest int             `json:"graft_manifest"`
	SDK           string          `json:"sdk"`
	Routes        []ManifestRoute `json:"routes"`
	Cors          *ManifestCors   `json:"cors,omitempty"`
	// Egress is the external DNS names this program contacts (declared in code via Egress).
	// The platform confines this program's DNS resolution to exactly these names.
	Egress []string `json:"egress,omitempty"`
}

// Egress declares the external DNS names this program will contact (e.g. "api.example.com").
// The manifest reports them and graft-engine confines this program's DNS to exactly these
// names: anything else does not resolve. Declare every host the program calls; the program
// makes those calls itself, directly — graft-engine only enforces the DNS.
func (a *App) Egress(hosts ...string) {
	for _, h := range hosts {
		found := false
		for _, existing := range a.egressHosts {
			if existing == h {
				found = true
				break
			}
		}
		if !found {
			a.egressHosts = append(a.egressHosts, h)
		}
	}
}

// routePattern is a route as graft-engine matches it: each ":name" segment matches one segment and a
// trailing "*name" becomes "/*" (whatever follows). "/sites/:id/pages/:page" is reported as it is, so
// graft-engine passes exactly the registered paths to this program and answers 404 for the rest.
func routePattern(p string) string {
	segs := splitPath(p)
	if len(segs) > 0 && strings.HasPrefix(segs[len(segs)-1], "*") {
		return "/" + strings.Join(append(segs[:len(segs)-1:len(segs)-1], "*"), "/")
	}
	return "/" + strings.Join(segs, "/")
}

// enginePattern is the prefix form of a pattern, for CORS path rules and WebSocket paths: an exact path, or `prefix/*`.
// A pattern with a parameter or a wildcard ("/users/:id", "/files/*path") becomes the prefix before its first one
// ("/users/*"); the app still routes finely inside it.
func enginePattern(p string) string {
	segs := splitPath(p)
	for i, s := range segs {
		if strings.HasPrefix(s, ":") || strings.HasPrefix(s, "*") {
			if i == 0 {
				return "/*" // a parameter or catch-all at the root, not "//*"
			}
			return "/" + strings.Join(segs[:i], "/") + "/*"
		}
	}
	return "/" + strings.Join(segs, "/")
}

func (a *App) declare(method, path string) {
	key := method + " " + path
	if a.declared == nil {
		a.declared = map[string]bool{}
	}
	if a.declared[key] {
		return
	}
	a.declared[key] = true
	a.routeDecls = append(a.routeDecls, ManifestRoute{Method: method, Path: path})
}

// Cors sets the rule for every path that has no rule of its own. Call it once.
func (a *App) Cors(c Cors) {
	if a.cors != nil {
		panic("graft: Cors: the app's cors rule is set twice")
	}
	a.cors = &c
}

// CorsPath sets the rule for the paths of one route pattern (it is translated the way routes are: "/public/*rest"
// covers "/public/*"). A path has at most one rule.
func (a *App) CorsPath(pattern string, c Cors) {
	path := enginePattern(pattern)
	for _, r := range a.corsPaths {
		if r.Path == path {
			panic(fmt.Sprintf("graft: CorsPath: %q already has a cors rule", path))
		}
	}
	a.corsPaths = append(a.corsPaths, CorsPathRule{Path: path, Cors: c})
}

// Manifest is what `--graft-manifest` prints.
func (a *App) Manifest() Manifest {
	m := Manifest{GraftManifest: 1, SDK: "go", Routes: append([]ManifestRoute{}, a.routeDecls...), Egress: append([]string{}, a.egressHosts...)}
	if a.cors != nil || len(a.corsPaths) > 0 {
		m.Cors = &ManifestCors{Default: a.cors, Paths: append([]CorsPathRule(nil), a.corsPaths...)}
	}
	return m
}

func (a *App) printManifest(out io.Writer) error {
	b, err := json.Marshal(a.Manifest())
	if err != nil {
		return err
	}
	_, err = out.Write(append(b, '\n'))
	return err
}
