package main

import (
	"bytes"
	"context"
	"io"
	"log"
	"net"
	"net/http"
	"strconv"
	"strings"
	"time"
)

// Hosts that only the benchmark itself uses: an empty page to start from, and
// one in a single color to find where a browser shows pages.
var own = map[string]string{
	"blank.test": "<!DOCTYPE html><title>blank</title><body style='background:#fff'>",
	"color.test": "<!DOCTYPE html><title>color</title><body style='background:#f0f;margin:0;height:99vh;overflow:hidden'>",
}

func (s *server) answer(w http.ResponseWriter, r *http.Request, store *store, url string) (int, int, string) {
	if page, ok := own[r.Host]; ok {
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		w.Header().Set("Cache-Control", "no-store")
		if r.URL.Path != "/" {
			page = ""
			w.WriteHeader(http.StatusNotFound)
		}
		_, _ = io.WriteString(w, page)
		return 200, len(page), "own"
	}
	sent, err := io.ReadAll(r.Body)
	if err != nil {
		return 0, 0, "aborted"
	}
	e, match := store.find(r, url, hash(sent))
	if s.record && match != "exact" {
		if fresh, err := fetch(r, url, sent, store); err != nil {
			log.Printf("%s: %v", url, err)
		} else {
			e, match = fresh, "recorded"
		}
	}
	if e == nil {
		status := http.StatusNotFound
		if r.Method == "POST" {
			status = http.StatusNoContent
		}
		w.WriteHeader(status)
		return status, 0, "missing"
	}
	status, n := play(w, r, e)
	return status, n, match
}

func play(w http.ResponseWriter, r *http.Request, e *entry) (int, int) {
	header := w.Header()
	for name, values := range e.Header {
		header[name] = values
	}
	// What was fresh when it was recorded must be fresh now.
	now := time.Now().UTC()
	header.Set("Date", now.Format(http.TimeFormat))
	if expires, err := http.ParseTime(e.Header.Get("Expires")); err == nil {
		header.Set("Expires", expires.Add(now.Sub(e.Time)).Format(http.TimeFormat))
	}
	tag, modified := e.Header.Get("Etag"), e.Header.Get("Last-Modified")
	asked, since := r.Header.Get("If-None-Match"), r.Header.Get("If-Modified-Since")
	weak := func(tag string) string { return strings.TrimPrefix(tag, "W/") }
	if e.Status == 200 && (tag != "" && weak(asked) == weak(tag) || asked == "" && modified != "" && since == modified) {
		w.WriteHeader(http.StatusNotModified)
		return http.StatusNotModified, 0
	}
	encoding := ""
	for _, choice := range []string{e.Encoding, "gzip"} {
		if _, ok := e.bodies[choice]; ok && choice != "" && accepts(r, choice) {
			encoding = choice
			break
		}
	}
	body := e.bodies[encoding]
	if encoding != "" {
		header.Set("Content-Encoding", encoding)
	}
	hasBody := e.Status >= 200 && e.Status != 204 && e.Status != 304
	if hasBody && r.Method != "HEAD" {
		header.Set("Content-Length", strconv.Itoa(len(body)))
	}
	w.WriteHeader(e.Status)
	if !hasBody || r.Method == "HEAD" {
		return e.Status, 0
	}
	n, _ := w.Write(body)
	return e.Status, n
}

func accepts(r *http.Request, encoding string) bool {
	for _, part := range strings.Split(r.Header.Get("Accept-Encoding"), ",") {
		if name, _, _ := strings.Cut(part, ";"); strings.TrimSpace(name) == encoding {
			return true
		}
	}
	return false
}

// The real servers are found with the machine's own resolver, over IPv4, as
// recording runs outside of the browsers' network.
var upstream = &http.Client{
	Timeout: 30 * time.Second,
	Transport: &http.Transport{
		DialContext: func(ctx context.Context, _, address string) (net.Conn, error) {
			return (&net.Dialer{Timeout: 10 * time.Second}).DialContext(ctx, "tcp4", address)
		},
		ForceAttemptHTTP2:   true,
		DisableCompression:  true,
		MaxIdleConnsPerHost: 8,
	},
	CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
}

func fetch(r *http.Request, url string, sent []byte, store *store) (*entry, error) {
	ask, err := http.NewRequest(r.Method, url, bytes.NewReader(sent))
	if err != nil {
		return nil, err
	}
	ask.Header = r.Header.Clone()
	// Always the whole answer, in an encoding that we can undo.
	for _, name := range []string{
		"If-None-Match", "If-Modified-Since", "Range", "Available-Dictionary", "Connection", "Upgrade",
	} {
		ask.Header.Del(name)
	}
	var encodings []string
	for _, encoding := range []string{"gzip", "br", "zstd"} {
		if accepts(r, encoding) {
			encodings = append(encodings, encoding)
		}
	}
	ask.Header.Set("Accept-Encoding", strings.Join(encodings, ", "))
	answer, err := upstream.Do(ask)
	if err != nil {
		return nil, err
	}
	defer answer.Body.Close()
	body, err := io.ReadAll(answer.Body)
	if err != nil {
		return nil, err
	}
	e := &entry{
		Method: r.Method, URL: url, Accept: r.Header.Get("Accept"), HasOrigin: r.Header.Get("Origin") != "",
		Sent: hash(sent), Status: answer.StatusCode, Header: answer.Header.Clone(),
		Encoding: answer.Header.Get("Content-Encoding"), Time: time.Now().UTC(),
	}
	// Alt-Svc would lead to HTTP/3, which is not here.
	for _, name := range []string{
		"Alt-Svc", "Connection", "Content-Encoding", "Content-Length", "Date", "Keep-Alive", "Transfer-Encoding",
	} {
		e.Header.Del(name)
	}
	return e, store.add(e, body)
}
