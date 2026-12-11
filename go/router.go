package graft

import (
	"fmt"
	"net/url"
	"strings"
)

// router is a small segment trie. Per segment a literal beats ":name", which
// beats a trailing "*name" (which takes the rest of the path). One trailing
// slash is ignored.
type router struct {
	root *node
}

type node struct {
	children  map[string]*node
	param     *node
	paramName string
	wild      *node
	wildName  string
	handlers  map[string]HandlerFunc
	patterns  map[string]string
}

func newNode() *node {
	return &node{
		children: map[string]*node{},
		handlers: map[string]HandlerFunc{},
		patterns: map[string]string{},
	}
}

func newRouter() *router { return &router{root: newNode()} }

func splitPath(p string) []string {
	p = strings.TrimPrefix(p, "/")
	p = strings.TrimSuffix(p, "/")
	if p == "" {
		return nil
	}
	return strings.Split(p, "/")
}

// add registers fn for method and pattern. It panics on a duplicate
// registration or on two different parameter names at the same position.
func (r *router) add(method, pattern string, fn HandlerFunc) {
	segs := splitPath(pattern)
	n := r.root
	for i, s := range segs {
		switch {
		case strings.HasPrefix(s, ":"):
			name := s[1:]
			if n.param == nil {
				n.param, n.paramName = newNode(), name
			} else if n.paramName != name {
				panic(fmt.Sprintf("graft: route %q: parameter :%s conflicts with :%s", pattern, name, n.paramName))
			}
			n = n.param
		case strings.HasPrefix(s, "*"):
			if i != len(segs)-1 {
				panic(fmt.Sprintf("graft: route %q: a wildcard must be the last segment", pattern))
			}
			name := s[1:]
			if name == "" {
				name = "*"
			}
			if n.wild == nil {
				n.wild, n.wildName = newNode(), name
			} else if n.wildName != name {
				panic(fmt.Sprintf("graft: route %q: wildcard *%s conflicts with *%s", pattern, name, n.wildName))
			}
			n = n.wild
		default:
			c := n.children[s]
			if c == nil {
				c = newNode()
				n.children[s] = c
			}
			n = c
		}
	}
	if _, dup := n.handlers[method]; dup {
		panic(fmt.Sprintf("graft: route %s %s registered twice", method, pattern))
	}
	n.handlers[method] = fn
	n.patterns[method] = pattern
}

// lookup finds the handler for method and the escaped request path. status is
// 200 (found), 404 (no such path) or 405 (path exists for other methods only).
func (r *router) lookup(method, escapedPath string) (fn HandlerFunc, params map[string]string, pattern string, status int) {
	params = map[string]string{}
	h, p, known := r.root.match(method, splitPath(escapedPath), 0, params)
	switch {
	case h != nil:
		return h, params, p, 200
	case known:
		return nil, nil, "", 405
	default:
		return nil, nil, "", 404
	}
}

// match returns the handler and its pattern, and whether the path itself exists
// (for any method) so the caller can tell 405 from 404.
func (n *node) match(method string, segs []string, i int, params map[string]string) (HandlerFunc, string, bool) {
	if i == len(segs) {
		if h, ok := n.handlers[method]; ok {
			return h, n.patterns[method], true
		}
		return nil, "", len(n.handlers) > 0
	}
	seg := segs[i]
	known := false
	if c := n.children[seg]; c != nil {
		h, p, k := c.match(method, segs, i+1, params)
		if h != nil {
			return h, p, true
		}
		known = known || k
	}
	if n.param != nil {
		if v, err := url.PathUnescape(seg); err == nil && v != "" {
			params[n.paramName] = v
			h, p, k := n.param.match(method, segs, i+1, params)
			if h != nil {
				return h, p, true
			}
			delete(params, n.paramName)
			known = known || k
		}
	}
	if n.wild != nil {
		if v, err := url.PathUnescape(strings.Join(segs[i:], "/")); err == nil && v != "" {
			if h, ok := n.wild.handlers[method]; ok {
				params[n.wildName] = v
				return h, n.wild.patterns[method], true
			}
			known = known || len(n.wild.handlers) > 0
		}
	}
	return nil, "", known
}
