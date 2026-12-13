// The public origin serves the updater's GTFS-RT snapshots and redirects
// other public object reads to the bucket's own hostname.
package main

import (
	"crypto/subtle"
	"errors"
	"io"
	"log"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"time"
)

const (
	bucket        = "https://cardinal-carto-public.t3.tigrisfiles.io"
	fetchedHeader = "X-Amz-Meta-Fetched-At"
	maxBytes      = 32 << 20 // deploy/gtfs-rt-cache/updater.py
)

var objectPath = regexp.MustCompile(`^/gtfs-rt/([0-9a-f]{64}\.pb)$`)

type origin struct {
	dir   string
	token string
}

func main() {
	token := os.Getenv("GTFS_RT_UPLOAD_TOKEN")
	if strings.TrimSpace(token) == "" {
		log.Fatal("GTFS_RT_UPLOAD_TOKEN is required")
	}
	dir := os.Getenv("GTFS_RT_DIR")
	if dir == "" {
		dir = "/data/gtfs-rt"
	}
	if err := os.MkdirAll(dir, 0700); err != nil {
		log.Fatal(err)
	}
	addr := os.Getenv("LISTEN_ADDR")
	if addr == "" {
		addr = ":8080"
	}
	server := http.Server{
		Addr: addr, Handler: origin{dir, token},
		ReadHeaderTimeout: 5 * time.Second, ReadTimeout: 30 * time.Second,
		WriteTimeout: 60 * time.Second, IdleTimeout: 90 * time.Second,
	}
	log.Fatal(server.ListenAndServe())
}

func (o origin) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Cache-Control", "no-store")
	path := r.URL.Path
	read := r.Method == http.MethodGet || r.Method == http.MethodHead
	if path != "/gtfs-rt" && !strings.HasPrefix(path, "/gtfs-rt/") {
		if !read {
			w.Header().Set("Allow", "GET, HEAD")
			w.WriteHeader(http.StatusMethodNotAllowed)
			return
		}
		// Never resolve user input as a relative URL. Even //host stays a
		// bucket path. Preserve escaped keys and the raw query for range reads.
		w.Header().Set("Location", bucket+r.URL.RequestURI())
		w.WriteHeader(http.StatusTemporaryRedirect)
		return
	}
	match := objectPath.FindStringSubmatch(path)
	if match == nil {
		http.NotFound(w, r)
		return
	}
	name := filepath.Join(o.dir, match[1])
	if read {
		serveFeed(w, r, name)
		return
	}
	if r.Method != http.MethodPut && r.Method != http.MethodDelete {
		w.Header().Set("Allow", "GET, HEAD, PUT, DELETE")
		w.WriteHeader(http.StatusMethodNotAllowed)
		return
	}
	if subtle.ConstantTimeCompare([]byte(r.Header.Get("Authorization")), []byte("Bearer "+o.token)) != 1 {
		w.Header().Set("WWW-Authenticate", "Bearer")
		w.WriteHeader(http.StatusUnauthorized)
		return
	}
	if r.Method == http.MethodDelete {
		if err := os.Remove(name); err != nil && !errors.Is(err, os.ErrNotExist) {
			storageError(w, err)
			return
		}
		w.WriteHeader(http.StatusNoContent)
		return
	}
	o.put(w, r, name)
}

func serveFeed(w http.ResponseWriter, r *http.Request, name string) {
	f, err := os.Open(name)
	if errors.Is(err, os.ErrNotExist) {
		http.NotFound(w, r)
		return
	}
	if err != nil {
		storageError(w, err)
		return
	}
	defer f.Close()
	// Stat the opened file so a concurrent rename cannot mix generations.
	info, err := f.Stat()
	if err != nil {
		storageError(w, err)
		return
	}
	w.Header().Set("Content-Type", "application/x-protobuf")
	w.Header().Set("Content-Length", strconv.FormatInt(info.Size(), 10))
	w.Header().Set("Cache-Control", "no-cache")
	w.Header().Set(fetchedHeader, strconv.FormatInt(info.ModTime().Unix(), 10))
	if r.Method == http.MethodGet {
		if _, err := io.Copy(w, f); err != nil {
			panic(http.ErrAbortHandler) // abort a truncated response
		}
	}
}

func (o origin) put(w http.ResponseWriter, r *http.Request, name string) {
	fetched, err := strconv.ParseInt(r.Header.Get(fetchedHeader), 10, 64)
	if err != nil || fetched <= 0 || fetched > time.Now().Unix()+30 {
		http.Error(w, "invalid fetch time", http.StatusBadRequest)
		return
	}
	if r.ContentLength < 0 {
		w.WriteHeader(http.StatusLengthRequired)
		return
	}
	if r.ContentLength == 0 {
		http.Error(w, "empty feed", http.StatusBadRequest)
		return
	}
	if r.ContentLength > maxBytes {
		w.WriteHeader(http.StatusRequestEntityTooLarge)
		return
	}
	// The updater validates the protobuf. Publish the bytes and their fetch
	// time in one rename, keeping the previous file on any failure.
	f, err := os.CreateTemp(o.dir, ".upload-*")
	if err != nil {
		storageError(w, err)
		return
	}
	defer os.Remove(f.Name())
	n, copyErr := io.Copy(f, http.MaxBytesReader(w, r.Body, maxBytes))
	closeErr := f.Close()
	if copyErr != nil || n != r.ContentLength {
		if errors.Is(copyErr, io.ErrUnexpectedEOF) || copyErr == nil {
			http.Error(w, "incomplete body", http.StatusBadRequest)
		} else {
			storageError(w, copyErr)
		}
		return
	}
	if closeErr != nil {
		storageError(w, closeErr)
		return
	}
	t := time.Unix(fetched, 0)
	if err := os.Chtimes(f.Name(), t, t); err != nil {
		storageError(w, err)
		return
	}
	if err := os.Rename(f.Name(), name); err != nil {
		storageError(w, err)
		return
	}
	w.WriteHeader(http.StatusNoContent)
}

func storageError(w http.ResponseWriter, err error) {
	log.Print(err)
	http.Error(w, "storage error", http.StatusInternalServerError)
}
