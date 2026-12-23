package main

import (
	"bytes"
	"compress/gzip"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"time"
)

// An entry is one recorded answer.
type entry struct {
	Method string `json:"method"`
	URL    string `json:"url"`
	// What the answer may depend on.
	Accept    string `json:"accept"`
	HasOrigin bool   `json:"has_origin"`
	Sent      string `json:"sent"`

	Status   int         `json:"status"`
	Header   http.Header `json:"header"`
	Encoding string      `json:"encoding"`
	Time     time.Time   `json:"time"`
	File     string      `json:"file"`

	address *url.URL
	// The body by content encoding: as the server sent it, and for browsers
	// that do not take that, with gzip and plain.
	bodies map[string][]byte
}

// A store has everything that one page loads.
type store struct {
	mu      sync.Mutex
	name    string
	dir     string
	entries []*entry
}

func openStore(dir, name string) (*store, error) {
	s := &store{name: name, dir: filepath.Join(dir, name)}
	files, err := filepath.Glob(filepath.Join(s.dir, "*.json"))
	if err != nil {
		return nil, err
	}
	sort.Strings(files)
	for _, file := range files {
		data, err := os.ReadFile(file)
		if err != nil {
			return nil, err
		}
		e := &entry{}
		if err := json.Unmarshal(data, e); err != nil {
			return nil, fmt.Errorf("%s: %w", file, err)
		}
		body, err := os.ReadFile(filepath.Join(s.dir, e.File))
		if err != nil {
			return nil, err
		}
		if err := e.prepare(body); err != nil {
			return nil, fmt.Errorf("%s: %w", e.URL, err)
		}
		s.entries = append(s.entries, e)
	}
	return s, nil
}

func (e *entry) prepare(body []byte) (err error) {
	if e.address, err = url.Parse(e.URL); err != nil {
		return err
	}
	e.bodies = map[string][]byte{e.Encoding: body}
	if e.Encoding == "" || len(body) == 0 {
		return nil
	}
	plain, err := decode(e.Encoding, body)
	if err != nil {
		return err
	}
	e.bodies[""] = plain
	if e.Encoding != "gzip" {
		var packed bytes.Buffer
		w := gzip.NewWriter(&packed)
		_, _ = w.Write(plain)
		_ = w.Close()
		e.bodies["gzip"] = packed.Bytes()
	}
	return nil
}

func decode(encoding string, body []byte) ([]byte, error) {
	var command *exec.Cmd
	switch encoding {
	case "gzip":
		r, err := gzip.NewReader(bytes.NewReader(body))
		if err != nil {
			return nil, err
		}
		return io.ReadAll(r)
	case "br":
		command = exec.Command("brotli", "-dc")
	case "zstd":
		command = exec.Command("zstd", "-dcq")
	default:
		return nil, fmt.Errorf("unknown encoding %q", encoding)
	}
	command.Stdin = bytes.NewReader(body)
	return command.Output()
}

func hash(data []byte) string { return fmt.Sprintf("%x", sha256.Sum256(data))[:16] }

// find returns the best answer for a request, and how well it fits: "exact",
// "similar" if only the query or what was sent differs, as with random numbers
// and times in addresses, or "".
func (s *store) find(r *http.Request, address, sent string) (*entry, string) {
	s.mu.Lock()
	defer s.mu.Unlock()
	wanted, err := url.Parse(address)
	if err != nil {
		return nil, ""
	}
	query := wanted.Query()
	var best *entry
	bestScore, match := -1<<30, ""
	for _, e := range s.entries {
		if e.Method != r.Method || e.address.Scheme != wanted.Scheme || e.address.Host != wanted.Host ||
			e.address.Path != wanted.Path {
			continue
		}
		score, kind := 0, "similar"
		if e.address.RawQuery == wanted.RawQuery {
			score += 1000
			if e.Sent == sent {
				kind = "exact"
			}
		} else {
			theirs := e.address.Query()
			for name, value := range query {
				if theirs.Get(name) == value[0] {
					score += 2
				}
			}
			for name := range theirs {
				if !query.Has(name) {
					score--
				}
			}
		}
		if e.Sent == sent {
			score += 500
		}
		if e.HasOrigin == (r.Header.Get("Origin") != "") {
			score += 200
		} else {
			kind = "similar"
		}
		if e.Accept == r.Header.Get("Accept") {
			score += 100
		} else if strings.Contains(strings.ToLower(strings.Join(e.Header.Values("Vary"), ",")), "accept,") ||
			strings.HasSuffix(strings.ToLower(strings.Join(e.Header.Values("Vary"), ",")), "accept") {
			kind = "similar"
		}
		if score > bestScore {
			best, bestScore, match = e, score, kind
		}
	}
	return best, match
}

func (s *store) add(e *entry, body []byte) error {
	if err := e.prepare(body); err != nil {
		return err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := os.MkdirAll(s.dir, 0o755); err != nil {
		return err
	}
	name := fmt.Sprintf("%05d", len(s.entries))
	e.File = name + ".body"
	data, err := json.MarshalIndent(e, "", " ")
	if err != nil {
		return err
	}
	if err := os.WriteFile(filepath.Join(s.dir, e.File), body, 0o644); err != nil {
		return err
	}
	s.entries = append(s.entries, e)
	return os.WriteFile(filepath.Join(s.dir, name+".json"), data, 0o644)
}
