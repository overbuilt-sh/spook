// Command replay records what pages load and plays it back.
//
// It answers for every host: its DNS server gives its own address for all
// names, and its certificate authority makes a certificate for each. With
// -record, it gets what it does not have yet from the real server. Without,
// nothing ever leaves the machine.
package main

import (
	"encoding/json"
	"flag"
	"log"
	"net/http"
	"strings"
	"sync"
	"time"
)

type server struct {
	mu       sync.Mutex
	dir      string
	record   bool
	store    *store
	requests []request
}

// A request as the control server lists it. Times are Unix times in seconds.
type request struct {
	Start  float64 `json:"start"`
	End    float64 `json:"end"`
	Method string  `json:"method"`
	URL    string  `json:"url"`
	Proto  string  `json:"proto"`
	Status int     `json:"status"`
	Bytes  int     `json:"bytes"`
	Match  string  `json:"match"`
}

func main() {
	address := flag.String("address", "127.0.0.1", "address to listen on")
	control := flag.String("control", "127.0.0.1:9099", "address of the control server")
	dir := flag.String("dir", "pages", "directory with the recordings")
	ca := flag.String("ca", "ca", "directory of the certificate authority")
	record := flag.Bool("record", false, "load what is missing from the real servers")
	flag.Parse()

	authority, err := openAuthority(*ca)
	if err != nil {
		log.Fatal(err)
	}
	s := &server{dir: *dir, record: *record, store: &store{}}
	go func() { log.Fatal(serveNames(*address)) }()
	go func() { log.Fatal(http.ListenAndServe(*address+":80", s)) }()
	go func() {
		secure := http.Server{Addr: *address + ":443", Handler: s, TLSConfig: authority.config()}
		log.Fatal(secure.ListenAndServeTLS("", ""))
	}()
	log.Fatal(http.ListenAndServe(*control, http.HandlerFunc(s.control)))
}

// control selects the page to play with /page?name=, and returns the requests
// since then with /log.
func (s *server) control(w http.ResponseWriter, r *http.Request) {
	s.mu.Lock()
	defer s.mu.Unlock()
	switch r.URL.Path {
	case "/page":
		name := r.FormValue("name")
		if name == "" || strings.ContainsAny(name, "/.") {
			http.Error(w, "bad name", http.StatusBadRequest)
			return
		}
		if s.store.name != name {
			store, err := openStore(s.dir, name)
			if err != nil {
				http.Error(w, err.Error(), http.StatusInternalServerError)
				return
			}
			s.store = store
		}
		s.requests = nil
	case "/log":
		list := s.requests
		if list == nil {
			list = []request{}
		}
		_ = json.NewEncoder(w).Encode(list)
	default:
		http.NotFound(w, r)
	}
}

func seconds(t time.Time) float64 { return float64(t.UnixNano()) / 1e9 }

func (s *server) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	start := time.Now()
	scheme := "http"
	if r.TLS != nil {
		scheme = "https"
	}
	url := scheme + "://" + r.Host + r.URL.RequestURI()
	s.mu.Lock()
	store := s.store
	s.mu.Unlock()

	status, bytes, match := s.answer(w, r, store, url)
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.store == store {
		s.requests = append(s.requests, request{
			seconds(start), seconds(time.Now()), r.Method, url, r.Proto, status, bytes, match,
		})
	}
}
