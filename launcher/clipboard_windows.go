package main

import (
	"bytes"
	"encoding/binary"
	"errors"
	"fmt"
	"image"
	"image/png"
	"strings"
	"time"
	"unicode/utf16"
	"unsafe"
)

var (
	procOpenClipboard     = user32.NewProc("OpenClipboard")
	procCloseClipboard    = user32.NewProc("CloseClipboard")
	procEmptyClipboard    = user32.NewProc("EmptyClipboard")
	procGetClipboardData  = user32.NewProc("GetClipboardData")
	procSetClipboardData  = user32.NewProc("SetClipboardData")
	procIsFormatAvailable = user32.NewProc("IsClipboardFormatAvailable")
	procRegisterFormat    = user32.NewProc("RegisterClipboardFormatW")
	procClipboardSequence = user32.NewProc("GetClipboardSequenceNumber")
	procGlobalAlloc       = kernel32.NewProc("GlobalAlloc")
	procGlobalFree        = kernel32.NewProc("GlobalFree")
	procGlobalLock        = kernel32.NewProc("GlobalLock")
	procGlobalUnlock      = kernel32.NewProc("GlobalUnlock")
	procGlobalSize        = kernel32.NewProc("GlobalSize")
)

const (
	cfDIB, cfUnicodeText, cfHDrop = 8, 13, 15
	maxPixels                     = 100 << 20
)

func clipboardSequence() uint32 { n, _, _ := procClipboardSequence.Call(); return uint32(n) }

func clipFormat(name string) uintptr { f, _, _ := procRegisterFormat.Call(ptr(u16(name))); return f }

func hasFormat(f uintptr) bool { r, _, _ := procIsFormatAvailable.Call(f); return r != 0 }

func openClipboard(hwnd uintptr) error {
	for i := 0; i < 5; i++ {
		if r, _, _ := procOpenClipboard.Call(hwnd); r != 0 {
			return nil
		}
		time.Sleep(10 * time.Millisecond)
	}
	return errors.New("another program is using the clipboard")
}

func clipBytes(format uintptr) []byte {
	h, _, _ := procGetClipboardData.Call(format)
	if h == 0 {
		return nil
	}
	p, _, _ := procGlobalLock.Call(h)
	if p == 0 {
		return nil
	}
	defer procGlobalUnlock.Call(h)
	n, _, _ := procGlobalSize.Call(h)
	return bytes.Clone(unsafe.Slice((*byte)(*(*unsafe.Pointer)(unsafe.Pointer(&p))), n))
}

// readClipboard copies what is on the clipboard. The returned function does
// the slow conversion, away from the UI thread. nil means nothing to send.
func readClipboard(hwnd uintptr) (func() (clipItem, error), error) {
	if err := openClipboard(hwnd); err != nil {
		return nil, err
	}
	defer procCloseClipboard.Call()
	// Password managers mark their entries with these.
	if hasFormat(clipFormat("ExcludeClipboardContentFromMonitorProcessing")) || hasFormat(clipFormat("Clipboard Viewer Ignore")) {
		return nil, nil
	}
	if f := clipFormat("CanIncludeInClipboardHistory"); hasFormat(f) {
		if b := clipBytes(f); len(b) >= 4 && binary.LittleEndian.Uint32(b) == 0 {
			return nil, nil
		}
	}
	pngFormat := clipFormat("PNG")
	switch {
	case hasFormat(cfHDrop):
		files := parseDropFiles(clipBytes(cfHDrop))
		if len(files) == 0 {
			return nil, nil
		}
		return func() (clipItem, error) { return clipItem{kind: "files", files: files}, nil }, nil
	case hasFormat(cfUnicodeText):
		text := decodeUTF16(clipBytes(cfUnicodeText))
		if text == "" {
			return nil, nil
		}
		return func() (clipItem, error) {
			return clipItem{kind: "text", data: []byte(strings.ReplaceAll(text, "\r\n", "\n"))}, nil
		}, nil
	case hasFormat(pngFormat):
		b := clipBytes(pngFormat)
		return func() (clipItem, error) { return clipItem{kind: "image", data: b}, nil }, nil
	case hasFormat(cfDIB):
		b := clipBytes(cfDIB)
		return func() (clipItem, error) {
			img, err := decodeDIB(b)
			if err != nil {
				return clipItem{}, err
			}
			var out bytes.Buffer
			enc := png.Encoder{CompressionLevel: png.BestSpeed}
			err = enc.Encode(&out, img)
			return clipItem{kind: "image", data: out.Bytes()}, err
		}, nil
	}
	return nil, nil
}

func decodeUTF16(b []byte) string {
	u := make([]uint16, 0, len(b)/2)
	for i := 0; i+1 < len(b); i += 2 {
		c := binary.LittleEndian.Uint16(b[i:])
		if c == 0 {
			break
		}
		u = append(u, c)
	}
	return string(utf16.Decode(u))
}

func encodeUTF16(s string) []byte {
	var out []byte
	for _, c := range utf16.Encode([]rune(s)) {
		out = binary.LittleEndian.AppendUint16(out, c)
	}
	return append(out, 0, 0)
}

// parseDropFiles reads a DROPFILES structure: offset, point, flags, names.
func parseDropFiles(b []byte) (files []string) {
	if len(b) < 20 || binary.LittleEndian.Uint32(b[16:]) == 0 {
		return nil
	}
	off := int(binary.LittleEndian.Uint32(b))
	for off >= 20 && off+1 < len(b) {
		s := decodeUTF16(b[off:])
		if s == "" {
			break
		}
		files = append(files, s)
		off += len(utf16.Encode([]rune(s)))*2 + 2
	}
	return files
}

func buildDropFiles(files []string) []byte {
	b := make([]byte, 20)
	binary.LittleEndian.PutUint32(b, 20)
	binary.LittleEndian.PutUint32(b[16:], 1)
	for _, f := range files {
		b = append(b, encodeUTF16(f)...)
	}
	return append(b, 0, 0)
}

// decodeDIB handles the 24 and 32 bit bitmaps Windows programs put on the clipboard.
func decodeDIB(b []byte) (image.Image, error) {
	if len(b) < 40 {
		return nil, errors.New("unknown image format")
	}
	le := binary.LittleEndian
	head := int(le.Uint32(b))
	w, h := int(int32(le.Uint32(b[4:]))), int(int32(le.Uint32(b[8:])))
	bits, compression := int(le.Uint16(b[14:])), le.Uint32(b[16:])
	up := h > 0
	if !up {
		h = -h
	}
	if w <= 0 || h <= 0 || w > maxPixels/h || (bits != 24 && bits != 32) || head < 40 || head > len(b) {
		return nil, fmt.Errorf("unsupported %d-bit image", bits)
	}
	off := head
	switch {
	case compression == 0:
	case compression == 3 && bits == 32:
		masks := 40 // V4 and V5 headers carry the masks, a V3 header is followed by them
		if head == 40 {
			off += 12
		}
		if len(b) < masks+12 || le.Uint32(b[masks:]) != 0xff0000 || le.Uint32(b[masks+4:]) != 0xff00 || le.Uint32(b[masks+8:]) != 0xff {
			return nil, errors.New("unsupported image colour layout")
		}
	default:
		return nil, errors.New("unsupported image compression")
	}
	stride := (w*bits + 31) / 32 * 4
	if len(b) < off+stride*h {
		return nil, errors.New("incomplete image")
	}
	img := image.NewNRGBA(image.Rect(0, 0, w, h))
	for y := 0; y < h; y++ {
		src := y
		if up {
			src = h - 1 - y
		}
		row := b[off+src*stride:]
		dst := img.Pix[y*img.Stride:]
		for x := 0; x < w; x++ {
			p := row[x*bits/8:]
			dst[x*4], dst[x*4+1], dst[x*4+2], dst[x*4+3] = p[2], p[1], p[0], 255
		}
	}
	return img, nil
}

func encodeDIB(img image.Image) []byte {
	r := img.Bounds()
	w, h := r.Dx(), r.Dy()
	b := make([]byte, 40+w*h*4)
	le := binary.LittleEndian
	le.PutUint32(b, 40)
	le.PutUint32(b[4:], uint32(w))
	le.PutUint32(b[8:], uint32(h))
	le.PutUint16(b[12:], 1)
	le.PutUint16(b[14:], 32)
	le.PutUint32(b[20:], uint32(w*h*4))
	for y := 0; y < h; y++ {
		row := b[40+(h-1-y)*w*4:]
		for x := 0; x < w; x++ {
			cr, cg, cb, a := img.At(r.Min.X+x, r.Min.Y+y).RGBA()
			white := 0xffff - a // this format has no transparency: put it on white
			row[x*4], row[x*4+1], row[x*4+2], row[x*4+3] = byte((cb+white)>>8), byte((cg+white)>>8), byte((cr+white)>>8), 255
		}
	}
	return b
}

func putClip(format uintptr, data []byte) error {
	h, _, err := procGlobalAlloc.Call(2, uintptr(len(data)))
	if h == 0 {
		return err
	}
	p, _, err := procGlobalLock.Call(h)
	if p == 0 {
		return err
	}
	copy(unsafe.Slice((*byte)(*(*unsafe.Pointer)(unsafe.Pointer(&p))), len(data)), data)
	procGlobalUnlock.Call(h)
	if r, _, err := procSetClipboardData.Call(format, h); r == 0 {
		procGlobalFree.Call(h)
		return err
	}
	return nil // Windows owns the memory now
}

// writeClipboard puts an item from the VM on the Windows clipboard.
func writeClipboard(hwnd uintptr, item clipItem) error {
	type entry struct {
		format uintptr
		data   []byte
	}
	var entries []entry
	switch item.kind {
	case "text":
		s := strings.ReplaceAll(strings.ToValidUTF8(string(item.data), "\ufffd"), "\x00", "")
		s = strings.ReplaceAll(strings.ReplaceAll(s, "\r\n", "\n"), "\n", "\r\n")
		entries = []entry{{cfUnicodeText, encodeUTF16(s)}}
	case "image":
		cfg, err := png.DecodeConfig(bytes.NewReader(item.data))
		if err != nil || cfg.Width <= 0 || cfg.Height <= 0 || cfg.Width > maxPixels/cfg.Height {
			return errors.New("the VM sent an unusable image")
		}
		img, err := png.Decode(bytes.NewReader(item.data))
		if err != nil {
			return err
		}
		// Encode it again: Windows programs get our PNG, not the guest's bytes.
		var clean bytes.Buffer
		if err := (&png.Encoder{CompressionLevel: png.BestSpeed}).Encode(&clean, img); err != nil {
			return err
		}
		entries = []entry{{clipFormat("PNG"), clean.Bytes()}, {cfDIB, encodeDIB(img)}}
	case "files":
		entries = []entry{{cfHDrop, buildDropFiles(item.files)}, {clipFormat("Preferred DropEffect"), []byte{1, 0, 0, 0}}}
	}
	if err := openClipboard(hwnd); err != nil {
		return err
	}
	defer procCloseClipboard.Call()
	if r, _, err := procEmptyClipboard.Call(); r == 0 {
		return err
	}
	for _, e := range entries {
		if err := putClip(e.format, e.data); err != nil {
			return err
		}
	}
	return nil
}
