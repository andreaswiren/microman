package main

import (
	"bytes"
	"encoding/json"
	"image"
	"image/color"
	"image/png"
	"net"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"
)

// privateClipboard moves this process to a window station of its own, whose
// clipboard is separate from the one the person at the PC is using.
func privateClipboard(t *testing.T) uintptr {
	runtime.LockOSThread()
	ws, _, err := user32.NewProc("CreateWindowStationW").Call(0, 0, 0x37f, 0)
	if ws == 0 {
		t.Fatal(err)
	}
	if r, _, err := user32.NewProc("SetProcessWindowStation").Call(ws); r == 0 {
		t.Fatal(err)
	}
	desk, _, err := user32.NewProc("CreateDesktopW").Call(ptr(u16("Default")), 0, 0, 0, 0x1ff, 0)
	if desk == 0 {
		t.Fatal(err)
	}
	if r, _, err := user32.NewProc("SetThreadDesktop").Call(desk); r == 0 {
		t.Fatal(err)
	}
	const messageOnly = ^uintptr(2) // HWND_MESSAGE
	hwnd, _, err := procCreateWindowEx.Call(0, ptr(u16("STATIC")), 0, 0, 0, 0, 0, 0, messageOnly, 0, 0, 0)
	if hwnd == 0 {
		t.Fatal(err)
	}
	return hwnd
}

func testImage() (image.Image, []byte) {
	img := image.NewNRGBA(image.Rect(0, 0, 61, 37))
	for y := range 37 {
		for x := range 61 {
			img.Set(x, y, color.NRGBA{uint8(x * 4), uint8(y * 6), uint8(x ^ y), 255})
		}
	}
	var b bytes.Buffer
	png.Encode(&b, img)
	return img, b.Bytes()
}

func readBack(t *testing.T, hwnd uintptr) clipItem {
	t.Helper()
	get, err := readClipboard(hwnd)
	if err != nil || get == nil {
		t.Fatalf("clipboard not readable: %v", err)
	}
	item, err := get()
	if err != nil {
		t.Fatal(err)
	}
	return item
}

func sameImage(t *testing.T, a image.Image, encoded []byte) {
	t.Helper()
	b, err := png.Decode(bytes.NewReader(encoded))
	if err != nil {
		t.Fatal(err)
	}
	if a.Bounds() != b.Bounds() {
		t.Fatalf("image size %v, want %v", b.Bounds(), a.Bounds())
	}
	for y := range a.Bounds().Dy() {
		for x := range a.Bounds().Dx() {
			if color.NRGBAModel.Convert(a.At(x, y)) != color.NRGBAModel.Convert(b.At(x, y)) {
				t.Fatalf("pixel %d,%d differs", x, y)
			}
		}
	}
}

const swedish = "Räksmörgås €@{}\\ 日本 🙂\nrad två\n"

// The Windows half: real Win32 clipboard calls, no VM.
func TestWindowsClipboard(t *testing.T) {
	hwnd := privateClipboard(t)
	put := func(i clipItem) {
		if err := writeClipboard(hwnd, i); err != nil {
			t.Fatal(err)
		}
	}
	put(clipItem{kind: "text", data: []byte(swedish)})
	if g := readBack(t, hwnd); g.kind != "text" || string(g.data) != swedish {
		t.Fatalf("text: %q", g.data)
	}
	img, enc := testImage()
	put(clipItem{kind: "image", data: enc})
	if g := readBack(t, hwnd); g.kind != "image" {
		t.Fatal("no image")
	} else {
		sameImage(t, img, g.data)
	}
	if openClipboard(hwnd) != nil {
		t.Fatal("open")
	}
	dib := clipBytes(cfDIB)
	procCloseClipboard.Call()
	d, err := decodeDIB(dib)
	if err != nil {
		t.Fatal(err)
	}
	var b bytes.Buffer
	png.Encode(&b, d)
	sameImage(t, img, b.Bytes())

	files := []string{`C:\Windows\win.ini`, `C:\Temp\Räk smörgås.txt`}
	put(clipItem{kind: "files", files: files})
	if g := readBack(t, hwnd); g.kind != "files" || strings.Join(g.files, "|") != strings.Join(files, "|") {
		t.Fatalf("files: %v", g.files)
	}
	// Entries a password manager marks as private must not be read.
	put(clipItem{kind: "text", data: []byte("secret")})
	openClipboard(hwnd)
	putClip(clipFormat("ExcludeClipboardContentFromMonitorProcessing"), []byte{1, 0, 0, 0})
	procCloseClipboard.Call()
	if get, err := readClipboard(hwnd); err != nil || get != nil {
		t.Fatal("a private entry was read")
	}
}

// Both halves with a real VM, without a window:
//
//	COMPACT_E2E_ROOT=<data folder> COMPACT_E2E_VM=<id of a stopped test VM>
func TestClipboardWithVM(t *testing.T) {
	root, id := os.Getenv("COMPACT_E2E_ROOT"), os.Getenv("COMPACT_E2E_VM")
	if root == "" {
		t.Skip("COMPACT_E2E_ROOT is not set")
	}
	hwnd := privateClipboard(t)
	s := &Store{root: root}
	vm, err := s.load(id)
	if err != nil {
		t.Fatal(err)
	}
	unlock, err := s.lock(id)
	if err != nil {
		t.Fatal("the test VM must be stopped: ", err)
	}
	defer unlock()
	vm.Network = false
	r := &Runner{store: s, vm: vm, headless: true, state: "starting", guest: newGuestControl()}
	r.bridge = newBridge(r)
	for name, serve := range map[string]func(net.Conn){"control.sock": r.guest.serve, "bridge.sock": r.bridge.serve} {
		l, err := listenUnix(filepath.Join(s.runDir(id), name))
		if err != nil {
			t.Fatal(err)
		}
		defer l.Close()
		go acceptAll(l, serve)
	}
	done := make(chan error, 1)
	go func() { _, err := r.runQEMU(); done <- err }()
	defer func() {
		r.shutdown()
		select {
		case err := <-done:
			if err != nil {
				t.Error(err)
			}
		case <-time.After(40 * time.Second):
			r.command("quit", nil)
			t.Error("the VM did not shut down")
		}
	}()
	for end := time.Now().Add(40 * time.Second); ; time.Sleep(200 * time.Millisecond) {
		if in, _ := r.bridge.directions(); in {
			break
		}
		if time.Now().After(end) {
			t.Fatal("no desktop bridge")
		}
	}
	time.Sleep(time.Second)

	guest := func(script string) string {
		t.Helper()
		var out strings.Builder
		raw, err := r.guest.call(map[string]any{"op": "exec", "user": "lxqt", "cmd": script}, func(s string) { out.WriteString(s) })
		var rep reply
		json.Unmarshal(raw, &rep)
		if err != nil {
			t.Fatalf("%v: %s", err, out.String())
		}
		return out.String()
	}
	guest(`mkdir -p /tmp/e2e; cat > /tmp/e2e/clip.py <<'P'
import json, sys
from PyQt6.QtCore import QMimeData, QTimer, QUrl
from PyQt6.QtGui import QColor, QGuiApplication, QImage
a = QGuiApplication(sys.argv); c = a.clipboard(); what = sys.argv[1]
if what == "read":
    def go():
        m = c.mimeData(); i = c.image()
        print(json.dumps({"text": c.text(), "urls": [u.toLocalFile() for u in m.urls()], "formats": m.formats(),
              "w": i.width(), "h": i.height(), "px": i.pixelColor(60, 36).getRgb() if i.width() > 60 else None})); a.quit()
    QTimer.singleShot(300, go)
elif what == "text": c.setText(open(sys.argv[2], encoding="utf-8").read())
elif what == "image": c.setImage(QImage(sys.argv[2]))
elif what == "files":
    m = QMimeData(); m.setUrls([QUrl.fromLocalFile(p) for p in sys.argv[2:]]); c.setMimeData(m)
if what != "read": QTimer.singleShot(4000, a.quit)
a.exec()
P`)
	type view struct {
		Text    string
		Urls    []string
		Formats []string
		W, H    int
		Px      []int
	}
	look := func() (v view) {
		t.Helper()
		out := guest("python3 /tmp/e2e/clip.py read 2>/dev/null")
		if err := json.Unmarshal([]byte(out), &v); err != nil {
			t.Fatalf("%v: %s", err, out)
		}
		return
	}
	toVM := func(item clipItem) {
		t.Helper()
		if err := writeClipboard(hwnd, item); err != nil {
			t.Fatal(err)
		}
		u := &ui{r: r, hwnd: hwnd}
		get, err := readClipboard(hwnd)
		if err != nil || get == nil {
			t.Fatal("nothing to send")
		}
		u.sendClipboard(get)
		time.Sleep(700 * time.Millisecond)
	}
	fromVM := func(args string) clipItem {
		t.Helper()
		lastFocus.Store(time.Now().Add(time.Minute).UnixMilli())
		select {
		case <-r.bridge.receive:
		default:
		}
		guest("(setsid python3 /tmp/e2e/clip.py " + args + " >/dev/null 2>&1 &)")
		select {
		case item := <-r.bridge.receive:
			if err := writeClipboard(hwnd, item); err != nil {
				t.Fatal(err)
			}
			return readBack(t, hwnd)
		case <-time.After(8 * time.Second):
			t.Fatal("nothing arrived for ", args)
			panic("")
		}
	}

	img, enc := testImage()
	src := filepath.Join(t.TempDir(), "Mapp åäö")
	os.MkdirAll(filepath.Join(src, "under", "tom"), 0o700)
	big := bytes.Repeat([]byte("0123456789abcdef"), 3<<16) // 3 MB, many frames
	os.WriteFile(filepath.Join(src, "under", "stor.bin"), big, 0o600)
	single := filepath.Join(filepath.Dir(src), "ensam fil.txt")
	os.WriteFile(single, []byte("hej"), 0o600)

	toVM(clipItem{kind: "text", data: []byte(swedish)})
	if v := look(); v.Text != swedish {
		t.Errorf("text to the VM: %q", v.Text)
	}
	toVM(clipItem{kind: "image", data: enc})
	if v := look(); v.W != 61 || v.H != 37 || len(v.Px) != 4 || v.Px[0] != 240 || v.Px[1] != 216 || v.Px[2] != 60^36 {
		t.Errorf("image to the VM: %+v", v)
	}
	toVM(clipItem{kind: "files", files: []string{src, single}})
	v := look()
	if len(v.Urls) != 2 {
		t.Fatalf("files to the VM: %+v", v)
	}
	out := guest(`cd ~/.cache/compact-clipboard/in-*/ && find . | LC_ALL=C sort && md5sum "Mapp åäö/under/stor.bin" && cat "ensam fil.txt"`)
	for _, want := range []string{"./Mapp åäö/under/tom", "hej"} {
		if !strings.Contains(out, want) {
			t.Errorf("files to the VM: missing %q in %s", want, out)
		}
	}

	// ... and the same things back, from the VM.
	guest(`printf 'Från gästen: åäö €\nrad 2' > /tmp/e2e/t.txt`)
	if g := fromVM("text /tmp/e2e/t.txt"); string(g.data) != "Från gästen: åäö €\nrad 2" {
		t.Errorf("text from the VM: %q", g.data)
	}
	guest(`python3 - <<'P'
from PyQt6.QtGui import QColor, QImage
i = QImage(61, 37, QImage.Format.Format_RGB32)
for y in range(37):
    for x in range(61): i.setPixelColor(x, y, QColor(x * 4, y * 6, x ^ y))
i.save("/tmp/e2e/i.png")
P`)
	if g := fromVM("image /tmp/e2e/i.png"); g.kind != "image" {
		t.Error("image from the VM: got ", g.kind)
	} else {
		sameImage(t, img, g.data)
	}
	guest(`mkdir -p "/tmp/e2e/Från VM/djup"; cp ~/.cache/compact-clipboard/in-*/Mapp*/under/stor.bin "/tmp/e2e/Från VM/djup/"; ln -sf /etc/passwd "/tmp/e2e/Från VM/länk"; echo x > "/tmp/e2e/con.txt"`)
	g := fromVM(`files "/tmp/e2e/Från VM" /tmp/e2e/con.txt`)
	if g.kind != "files" || len(g.files) != 2 {
		t.Fatalf("files from the VM: %+v", g)
	}
	if b, err := os.ReadFile(filepath.Join(g.files[0], "djup", "stor.bin")); err != nil || !bytes.Equal(b, big) {
		t.Errorf("file content from the VM differs: %v, %d bytes", err, len(b))
	}
	if _, err := os.Lstat(filepath.Join(g.files[0], "länk")); err == nil {
		t.Error("a link from the VM reached Windows")
	}
	if filepath.Base(g.files[1]) != "_con.txt" {
		t.Errorf("reserved name came through as %s", g.files[1])
	}

	// Not in front, or switched off: nothing may arrive.
	quiet := func(why string) {
		t.Helper()
		guest("(setsid python3 /tmp/e2e/clip.py text /tmp/e2e/clip.py >/dev/null 2>&1 &)")
		select {
		case <-r.bridge.receive:
			t.Error("the VM changed the clipboard while ", why)
		case <-time.After(2 * time.Second):
		}
	}
	lastFocus.Store(0)
	quiet("its window was not in front")
	lastFocus.Store(time.Now().Add(time.Minute).UnixMilli())
	vm.ClipboardOut = false
	r.bridge.configure(vm)
	quiet("that direction was off")
}
