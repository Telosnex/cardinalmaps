package main

import (
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"strconv"
	"strings"
	"testing"
)

const feed = "/gtfs-rt/a5dffcef4b30cc6eb129bdceefea1a4930bfd8371943d4143eb54779f3d9a6ad.pb"
const token = "test-token"

func request(method, path, data string) *http.Request {
	r := httptest.NewRequest(method, path, strings.NewReader(data))
	if method == "PUT" || method == "DELETE" {
		r.Header.Set("Authorization", "Bearer "+token)
		r.Header.Set(fetchedHeader, "1234567890")
	}
	return r
}

func check(t *testing.T, o origin, r *http.Request, status int) *httptest.ResponseRecorder {
	t.Helper()
	w := httptest.NewRecorder()
	o.ServeHTTP(w, r)
	if w.Code != status {
		t.Fatalf("%s %s got %d, want %d: %s", r.Method, r.URL, w.Code, status, w.Body)
	}
	return w
}

func TestRedirect(t *testing.T) {
	o := origin{t.TempDir(), token}
	for _, path := range []string{"/", "/gtfs-rt-other/a", "/releases/a%2Fb%20c?x=%2B&x=2", "//other.example/file"} {
		for _, method := range []string{"GET", "HEAD"} {
			w := check(t, o, request(method, path, ""), 307)
			if w.Header().Get("Location") != bucket+path || w.Body.Len() != 0 {
				t.Fatalf("wrong redirect: %v", w.Header())
			}
		}
	}
	for _, method := range []string{"PUT", "DELETE", "POST"} {
		w := check(t, o, request(method, "/releases/latest.json", "data"), 405)
		if w.Header().Get("Location") != "" {
			t.Fatal("redirected a write")
		}
	}
}

func TestLocalOnlyAndAuthenticated(t *testing.T) {
	o := origin{t.TempDir(), token}
	for _, path := range []string{"/gtfs-rt", "/gtfs-rt/", "/gtfs-rt/../file", "/gtfs-rt/%2e%2e%2Ffile", "/gtfs-rt/.upload-1", feed + "/extra", "/gtfs-rt/" + strings.Repeat("A", 64) + ".pb"} {
		for _, method := range []string{"GET", "PUT", "DELETE"} {
			check(t, o, request(method, path, "data"), 404)
		}
	}
	check(t, o, request("GET", feed, ""), 404)
	check(t, o, request("PUT", feed, "good"), 204)
	for _, method := range []string{"PUT", "DELETE"} {
		for _, auth := range []string{"", token, "Bearer wrong"} {
			r := request(method, feed, "bad")
			r.Header.Set("Authorization", auth)
			check(t, o, r, 401)
		}
	}
	check(t, o, request("POST", feed, "bad"), 405)
	if got := check(t, o, request("GET", feed, ""), 200).Body.String(); got != "good" {
		t.Fatal("unexpected modification")
	}
}

func TestPersistAndWithdraw(t *testing.T) {
	dir := t.TempDir()
	data := "\x00\xffprotobuf"
	check(t, origin{dir, token}, request("PUT", feed, data), 204)
	o := origin{dir, token}
	for _, method := range []string{"GET", "HEAD"} {
		w := check(t, o, request(method, feed+"?v=1", ""), 200)
		h := w.Header()
		if h.Get(fetchedHeader) != "1234567890" || h.Get("Cache-Control") != "no-cache" ||
			h.Get("Content-Type") != "application/x-protobuf" || h.Get("Content-Length") != strconv.Itoa(len(data)) {
			t.Fatalf("unexpected headers: %v", h)
		}
		if (method == "GET" && w.Body.String() != data) || (method == "HEAD" && w.Body.Len() != 0) {
			t.Fatalf("unexpected body: %q", w.Body.String())
		}
	}
	for range 2 {
		check(t, o, request("DELETE", feed, ""), 204)
		check(t, o, request("GET", feed, ""), 404)
	}
}

func TestFailedReplacement(t *testing.T) {
	o := origin{t.TempDir(), token}
	check(t, o, request("PUT", feed, "old"), 204)
	for _, value := range []string{"", "0", "-1", "bad", "9999999999"} {
		r := request("PUT", feed, "bad")
		r.Header.Set(fetchedHeader, value)
		check(t, o, r, 400)
	}
	for length, status := range map[int64]int{-1: 411, 0: 400, 10: 400, maxBytes + 1: 413} {
		r := request("PUT", feed, "bad")
		r.Header.Set(fetchedHeader, "1234567891")
		r.ContentLength = length
		check(t, o, r, status)
	}
	w := check(t, o, request("GET", feed, ""), 200)
	if w.Body.String() != "old" || w.Header().Get(fetchedHeader) != "1234567890" {
		t.Fatal("lost previous generation")
	}
	if entries, err := os.ReadDir(o.dir); err != nil || len(entries) != 1 {
		t.Fatalf("unexpected files: %v %v", entries, err)
	}
}

func TestReadDuringReplacement(t *testing.T) {
	o := origin{t.TempDir(), token}
	check(t, o, request("PUT", feed, "old"), 204)
	reader, writer := io.Pipe()
	defer writer.Close()
	r := request("PUT", feed, "new data")
	r.Body = reader
	r.Header.Set(fetchedHeader, "1234567891")
	done := make(chan int, 1)
	go func() {
		defer reader.Close()
		w := httptest.NewRecorder()
		o.ServeHTTP(w, r)
		done <- w.Code
	}()
	if _, err := io.WriteString(writer, "new"); err != nil {
		t.Fatal(err)
	}
	w := check(t, o, request("GET", feed, ""), 200)
	if w.Body.String() != "old" || w.Header().Get(fetchedHeader) != "1234567890" {
		t.Fatal("partial replacement was visible")
	}
	if _, err := io.WriteString(writer, " data"); err != nil {
		t.Fatal(err)
	}
	writer.Close()
	if status := <-done; status != 204 {
		t.Fatal(status)
	}
	w = check(t, o, request("GET", feed, ""), 200)
	if w.Body.String() != "new data" || w.Header().Get(fetchedHeader) != "1234567891" {
		t.Fatal("new generation was not published")
	}
}
