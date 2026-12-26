package main

import (
	"fmt"
	"os"
	"sync"
	"time"
)

const maxLog = 2 << 20

var (
	logMu   sync.Mutex
	logFile *os.File
)

// openLog opens a log for appending and starts over when it has grown large.
func openLog(path string) *os.File {
	flags := os.O_CREATE | os.O_WRONLY | os.O_APPEND
	if st, err := os.Stat(path); err == nil && st.Size() > maxLog {
		os.Rename(path, path+".old")
	}
	f, _ := os.OpenFile(path, flags, 0o600)
	return f // writes to a nil *os.File only return an error
}

func setLog(path string) {
	logMu.Lock()
	defer logMu.Unlock()
	logFile = openLog(path)
}

func logf(format string, args ...any) {
	logMu.Lock()
	defer logMu.Unlock()
	fmt.Fprintf(logFile, "%s %s\n", time.Now().Format("2006-01-02 15:04:05"), fmt.Sprintf(format, args...))
}

func netLogger(path string) func(string, ...any) {
	var mu sync.Mutex
	f := openLog(path)
	return func(format string, args ...any) {
		mu.Lock()
		defer mu.Unlock()
		fmt.Fprintf(f, "%s %s\n", time.Now().Format("2006-01-02 15:04:05"), fmt.Sprintf(format, args...))
	}
}
