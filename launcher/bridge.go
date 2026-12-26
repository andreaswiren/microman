package main

import (
	"archive/tar"
	"bytes"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"net"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"
)

// bridge is the Windows half of image/files/usr/local/bin/compact-agent; the
// wire format is described there. Whatever arrives from the guest is treated
// as hostile: sizes are bounded and file names are rebuilt.
const (
	msgHello, msgBegin, msgData, msgEnd = 1, 2, 3, 4

	bridgeChunk   = 256 << 10
	maxText       = 16 << 20
	maxImage      = 64 << 20
	maxClipFiles  = 2 << 30
	maxClipCount  = 50000
	keepClipboard = 3
)

type bridge struct {
	r *Runner

	mu       sync.Mutex
	conn     net.Conn
	in, out  bool // Windows -> VM, VM -> Windows
	keyboard string
	greeted  bool

	sendMu sync.Mutex
	gen    int
	// receive hands finished items to the UI thread.
	receive chan clipItem
}

type clipItem struct {
	kind  string
	data  []byte   // text or PNG
	files []string // absolute Windows paths
}

func newBridge(r *Runner) *bridge {
	b := &bridge{r: r, receive: make(chan clipItem, 1)}
	os.RemoveAll(b.dir())
	b.set(r.vm)
	return b
}

func (b *bridge) dir() string { return b.r.store.vmFile(b.r.vm.ID, "clipboard") }

func (b *bridge) set(vm *VM) {
	b.mu.Lock()
	b.in, b.out, b.keyboard = vm.ClipboardIn, vm.ClipboardOut, vm.Keyboard
	b.mu.Unlock()
}

func (b *bridge) configure(vm *VM) { b.set(vm); b.hello() }

func (b *bridge) directions() (in, out bool) {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.in && b.greeted, b.out
}

func (b *bridge) frame(kind byte, payload []byte) error {
	b.mu.Lock()
	conn := b.conn
	b.mu.Unlock()
	if conn == nil {
		return errors.New("the desktop is not ready")
	}
	f := make([]byte, 9, 9+len(payload))
	copy(f, "CLX1")
	f[4] = kind
	binary.BigEndian.PutUint32(f[5:], uint32(len(payload)))
	_, err := conn.Write(append(f, payload...))
	return err
}

func (b *bridge) json(kind byte, v any) error {
	p, _ := json.Marshal(v)
	return b.frame(kind, p)
}

func (b *bridge) hello() {
	b.mu.Lock()
	layout, out, ok := b.keyboard, b.out, b.greeted
	b.mu.Unlock()
	if !ok {
		return
	}
	if layout == "auto" {
		layout = windowsLayout()
	}
	b.sendMu.Lock()
	defer b.sendMu.Unlock()
	b.json(msgHello, map[string]any{"layout": layout, "clipboard": out})
}

func (b *bridge) serve(conn net.Conn) {
	b.mu.Lock()
	b.conn, b.greeted = conn, false
	b.mu.Unlock()
	defer func() {
		conn.Close()
		b.mu.Lock()
		if b.conn == conn {
			b.conn, b.greeted = nil, false
		}
		b.mu.Unlock()
	}()
	var item *incoming
	defer func() { item.drop() }()
	head := make([]byte, 9)
	for {
		if _, err := io.ReadFull(conn, head); err != nil {
			return
		}
		for string(head[:4]) != "CLX1" { // resynchronise after an agent restart
			copy(head, head[1:])
			if _, err := io.ReadFull(conn, head[8:]); err != nil {
				return
			}
		}
		size := binary.BigEndian.Uint32(head[5:])
		if size > 1<<20 {
			continue
		}
		payload := make([]byte, size)
		if _, err := io.ReadFull(conn, payload); err != nil {
			return
		}
		switch head[4] {
		case msgHello:
			b.mu.Lock()
			b.greeted = true
			b.mu.Unlock()
			logf("desktop bridge connected")
			go b.hello()
		case msgBegin:
			item.drop()
			item = nil
			var h struct{ Kind string }
			_, allowed := b.directions()
			if json.Unmarshal(payload, &h) != nil || !allowed || !recentlyFocused() {
				continue
			}
			item = b.accept(h.Kind)
		case msgData:
			if item != nil && !item.write(payload) {
				logf("clipboard: item from the VM refused: %v", item.err)
				item.drop()
				item = nil
			}
		case msgEnd:
			var h struct{ OK bool }
			json.Unmarshal(payload, &h)
			if item != nil && h.OK {
				if done, err := item.finish(); err != nil {
					logf("clipboard: item from the VM refused: %v", err)
				} else {
					select { // newest wins
					case <-b.receive:
					default:
					}
					b.receive <- done
				}
			} else {
				item.drop()
			}
			item = nil
		}
	}
}

// ---- VM -> Windows

type incoming struct {
	kind  string
	limit int
	buf   bytes.Buffer
	err   error

	pw   *io.PipeWriter
	done chan error
	dir  string
	tops []string
}

func (b *bridge) accept(kind string) *incoming {
	in := &incoming{kind: kind}
	switch kind {
	case "text":
		in.limit = maxText
	case "image":
		in.limit = maxImage
	case "files":
		in.dir = filepath.Join(b.dir(), time.Now().Format("20060102-150405.000"))
		if err := os.MkdirAll(in.dir, 0o700); err != nil {
			logf("clipboard: %v", err)
			return nil
		}
		b.prune()
		pr, pw := io.Pipe()
		in.pw, in.done = pw, make(chan error, 1)
		go func() {
			tops, err := unpackTar(pr, in.dir)
			in.tops = tops
			if err == nil {
				io.Copy(io.Discard, pr)
			}
			pr.CloseWithError(errors.Join(errors.New("stopped"), err))
			in.done <- err
		}()
	default:
		return nil
	}
	return in
}

func (in *incoming) write(p []byte) bool {
	if in.pw != nil {
		_, in.err = in.pw.Write(p)
		return in.err == nil
	}
	if in.buf.Len()+len(p) > in.limit {
		in.err = errors.New("too large")
		return false
	}
	in.buf.Write(p)
	return true
}

func (in *incoming) finish() (clipItem, error) {
	if in.pw != nil {
		in.pw.Close()
		if err := <-in.done; err != nil {
			os.RemoveAll(in.dir)
			return clipItem{}, err
		}
		if len(in.tops) == 0 {
			return clipItem{}, errors.New("no files")
		}
		return clipItem{kind: "files", files: in.tops}, nil
	}
	return clipItem{kind: in.kind, data: in.buf.Bytes()}, nil
}

func (in *incoming) drop() {
	if in != nil && in.pw != nil {
		in.pw.CloseWithError(errors.New("cancelled"))
		go func() { <-in.done; os.RemoveAll(in.dir) }()
	}
}

// prune keeps the newest few folders: an earlier paste may still be copying.
func (b *bridge) prune() {
	entries, _ := os.ReadDir(b.dir()) // sorted by name, which is the time
	for i := 0; i < len(entries)-keepClipboard; i++ {
		os.RemoveAll(filepath.Join(b.dir(), entries[i].Name()))
	}
}

// safeFileName turns any guest file name into one Windows treats as a plain
// file in the folder it is put in.
func safeFileName(name string) string {
	name = strings.Map(func(r rune) rune {
		if r < 32 || r == 127 || strings.ContainsRune(`<>:"/\|?*`, r) || (r >= 0x202a && r <= 0x202e) || (r >= 0x2066 && r <= 0x2069) {
			return '_'
		}
		return r
	}, name)
	name = strings.TrimRight(name, ". ")
	if name == "" {
		return "_"
	}
	stem, _, _ := strings.Cut(strings.ToUpper(name), ".")
	stem = strings.TrimRight(stem, " ")
	switch stem {
	case "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$":
		return "_" + name
	}
	if r := []rune(stem); len(r) == 4 && (string(r[:3]) == "COM" || string(r[:3]) == "LPT") && strings.ContainsRune("0123456789¹²³", r[3]) {
		return "_" + name
	}
	if r := []rune(name); len(r) > 200 {
		ext := []rune(filepath.Ext(name))
		if len(ext) > 20 {
			ext = nil
		}
		name = string(r[:200-len(ext)]) + string(ext)
	}
	return name
}

// unpackTar writes plain files and folders below dir and returns the top
// level paths. Links, devices and paths leading elsewhere are refused.
func unpackTar(r io.Reader, dir string) (tops []string, err error) {
	seen := map[string]bool{}
	var total int64
	tr := tar.NewReader(r)
	for count := 0; ; count++ {
		h, err := tr.Next()
		if err == io.EOF {
			return tops, nil
		}
		if err != nil {
			return nil, err
		}
		if count > maxClipCount {
			return nil, errors.New("too many files")
		}
		var parts []string
		for _, p := range strings.Split(h.Name, "/") {
			switch p {
			case "", ".":
			case "..":
				return nil, fmt.Errorf("path %q leaves the folder", h.Name)
			default:
				parts = append(parts, safeFileName(p))
			}
		}
		if len(parts) == 0 || len(parts) > 100 {
			continue
		}
		target := filepath.Join(append([]string{dir}, parts...)...)
		if !isWithin(dir, target) {
			return nil, fmt.Errorf("path %q leaves the folder", h.Name)
		}
		if top := filepath.Join(dir, parts[0]); !seen[strings.ToLower(top)] {
			seen[strings.ToLower(top)] = true
			tops = append(tops, top)
		}
		switch h.Typeflag {
		case tar.TypeDir:
			if err := os.MkdirAll(target, 0o700); err != nil {
				return nil, err
			}
		case tar.TypeReg:
			if total += h.Size; h.Size < 0 || total > maxClipFiles {
				return nil, errors.New("too large")
			}
			if err := os.MkdirAll(filepath.Dir(target), 0o700); err != nil {
				return nil, err
			}
			f, err := createNew(target)
			if err != nil {
				return nil, err
			}
			_, err = io.Copy(f, tr)
			if err = errors.Join(err, f.Close()); err != nil {
				return nil, err
			}
			// Windows and Office then treat the file like a download.
			os.WriteFile(f.Name()+":Zone.Identifier", []byte("[ZoneTransfer]\r\nZoneId=3\r\n"), 0o600)
			os.Chtimes(f.Name(), h.ModTime, h.ModTime)
		default:
			return nil, fmt.Errorf("%q is not a plain file or folder", h.Name)
		}
	}
}

// createNew never overwrites: Linux allows names that differ only in case.
func createNew(path string) (*os.File, error) {
	ext := filepath.Ext(path)
	for i := 1; ; i++ {
		p := path
		if i > 1 {
			p = fmt.Sprintf("%s (%d)%s", strings.TrimSuffix(path, ext), i, ext)
		}
		f, err := os.OpenFile(p, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o600)
		if err == nil || !errors.Is(err, fs.ErrExist) || i > 99 {
			return f, err
		}
	}
}

// ---- Windows -> VM

// send streams one clipboard item. A newer item makes an older one stop.
func (b *bridge) send(item clipItem) {
	b.mu.Lock()
	b.gen++
	gen := b.gen
	b.mu.Unlock()
	b.sendMu.Lock()
	defer b.sendMu.Unlock()
	current := func() bool { b.mu.Lock(); defer b.mu.Unlock(); return gen == b.gen }
	if !current() {
		return
	}
	if err := b.json(msgBegin, map[string]any{"id": gen, "kind": item.kind}); err != nil {
		return
	}
	w := &chunkWriter{b: b, current: current}
	var err error
	if item.kind == "files" {
		err = packTar(w, item.files)
	} else {
		_, err = w.Write(item.data)
	}
	if err == nil {
		err = w.flush()
	}
	if err != nil {
		logf("clipboard: sending %s: %v", item.kind, err)
	}
	b.json(msgEnd, map[string]any{"id": gen, "ok": err == nil})
}

type chunkWriter struct {
	b       *bridge
	current func() bool
	buf     []byte
}

func (w *chunkWriter) Write(p []byte) (int, error) {
	w.buf = append(w.buf, p...)
	for len(w.buf) >= bridgeChunk {
		if !w.current() {
			return 0, errors.New("replaced by a newer copy")
		}
		if err := w.b.frame(msgData, w.buf[:bridgeChunk]); err != nil {
			return 0, err
		}
		w.buf = append(w.buf[:0], w.buf[bridgeChunk:]...)
	}
	return len(p), nil
}

func (w *chunkWriter) flush() error {
	if len(w.buf) == 0 {
		return nil
	}
	return w.b.frame(msgData, w.buf)
}

// treeSize adds up files, not following links, and stops at the limit.
func treeSize(paths []string) (total int64, err error) {
	for _, p := range paths {
		err = filepath.WalkDir(p, func(_ string, d fs.DirEntry, err error) error {
			if err != nil {
				return err
			}
			if d.Type().IsRegular() {
				if i, err := d.Info(); err == nil {
					total += i.Size()
				}
			}
			if total > maxClipFiles {
				return errors.New("more than 2 GB; use the shared folder instead")
			}
			return nil
		})
		if err != nil {
			return total, err
		}
	}
	return total, nil
}

func packTar(w io.Writer, paths []string) error {
	tw := tar.NewWriter(w)
	for _, top := range paths {
		parent := filepath.Dir(top)
		err := filepath.WalkDir(top, func(p string, d fs.DirEntry, err error) error {
			if err != nil {
				return err
			}
			if !d.IsDir() && !d.Type().IsRegular() { // links and junctions stay behind
				return nil
			}
			info, err := d.Info()
			if err != nil {
				return err
			}
			rel, err := filepath.Rel(parent, p)
			if err != nil {
				return err
			}
			h := &tar.Header{Name: filepath.ToSlash(rel), ModTime: info.ModTime(), Format: tar.FormatPAX, Mode: 0o644, Typeflag: tar.TypeReg}
			if d.IsDir() {
				h.Name, h.Mode, h.Typeflag = h.Name+"/", 0o755, tar.TypeDir
				return tw.WriteHeader(h)
			}
			f, err := os.Open(p)
			if err != nil {
				return err
			}
			defer f.Close()
			if st, err := f.Stat(); err == nil {
				h.Size = st.Size()
			}
			if err := tw.WriteHeader(h); err != nil {
				return err
			}
			_, err = io.CopyN(tw, f, h.Size)
			return err
		})
		if err != nil {
			return err
		}
	}
	return tw.Close()
}
