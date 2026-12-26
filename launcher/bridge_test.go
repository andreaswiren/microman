package main

import (
	"archive/tar"
	"bytes"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func tarOf(t *testing.T, hs ...tar.Header) *bytes.Buffer {
	var b bytes.Buffer
	w := tar.NewWriter(&b)
	for _, h := range hs {
		body := "x"
		if h.Typeflag == tar.TypeReg {
			h.Size = 1
		}
		if err := w.WriteHeader(&h); err != nil {
			t.Fatal(err)
		}
		if h.Typeflag == tar.TypeReg {
			w.Write([]byte(body))
		}
	}
	w.Close()
	return &b
}

func TestUnpackRefusesHostileArchives(t *testing.T) {
	for name, h := range map[string]tar.Header{
		"parent":   {Name: "../evil.txt", Typeflag: tar.TypeReg},
		"nested":   {Name: "a/../../evil.txt", Typeflag: tar.TypeReg},
		"symlink":  {Name: "l", Linkname: `C:\Windows`, Typeflag: tar.TypeSymlink},
		"hardlink": {Name: "h", Linkname: "a", Typeflag: tar.TypeLink},
		"device":   {Name: "d", Typeflag: tar.TypeChar},
	} {
		root := t.TempDir()
		dir := filepath.Join(root, "in")
		os.Mkdir(dir, 0o700)
		if _, err := unpackTar(tarOf(t, h), dir); err == nil {
			t.Errorf("%s was accepted", name)
		}
		if e, _ := os.ReadDir(root); len(e) != 1 {
			t.Errorf("%s wrote outside the folder", name)
		}
	}
}

func TestUnpackKeepsNamesInside(t *testing.T) {
	dir := t.TempDir()
	reg := func(n string) tar.Header { return tar.Header{Name: n, Typeflag: tar.TypeReg} }
	tops, err := unpackTar(tarOf(t, reg("/abs.txt"), reg(`C:\x\..\y.txt`), reg("folder/räksmörgås.txt"), reg("a.txt"), reg("A.txt"), reg("nul.txt"), reg("f.txt:ads")), dir)
	if err != nil {
		t.Fatal(err)
	}
	for _, p := range tops {
		if filepath.Dir(p) != dir {
			t.Errorf("%s is not directly in the folder", p)
		}
	}
	for _, n := range []string{"abs.txt", "C__x_.._y.txt", filepath.Join("folder", "räksmörgås.txt"), "_nul.txt", "f.txt_ads", "a.txt", "A (2).txt"} {
		if _, err := os.Stat(filepath.Join(dir, n)); err != nil {
			t.Error(err)
		}
	}
}

func TestSafeFileName(t *testing.T) {
	for in, want := range map[string]string{
		"ok.txt": "ok.txt", "CON": "_CON", "com1.log": "_com1.log", "COM¹": "_COM¹", "end. . ": "end", "...": "_", "a\u202etxt.exe": "a_txt.exe",
	} {
		if got := safeFileName(in); got != want {
			t.Errorf("%q: got %q, want %q", in, got, want)
		}
	}
	if got := safeFileName(strings.Repeat("å", 400) + ".docx"); len([]rune(got)) != 200 || !strings.HasSuffix(got, ".docx") {
		t.Errorf("long name: %q", got)
	}
}

func TestPackRoundTrip(t *testing.T) {
	src, dst := t.TempDir(), t.TempDir()
	os.MkdirAll(filepath.Join(src, "top", "empty"), 0o700)
	os.WriteFile(filepath.Join(src, "top", "åäö.txt"), []byte("hej"), 0o600)
	var b bytes.Buffer
	if err := packTar(&b, []string{filepath.Join(src, "top")}); err != nil {
		t.Fatal(err)
	}
	if _, err := unpackTar(&b, dst); err != nil {
		t.Fatal(err)
	}
	if c, _ := os.ReadFile(filepath.Join(dst, "top", "åäö.txt")); string(c) != "hej" {
		t.Errorf("content %q", c)
	}
	if st, err := os.Stat(filepath.Join(dst, "top", "empty")); err != nil || !st.IsDir() {
		t.Error("empty folder lost")
	}
}

func TestSharePathLimits(t *testing.T) {
	home, _ := os.UserHomeDir()
	for _, p := range []string{`C:\`, home, filepath.Dir(home), `C:\Windows\Temp`, `\\server\share`, "relative"} {
		if checkSharePath(p) == nil {
			t.Errorf("%s was allowed", p)
		}
	}
	if err := checkSharePath(filepath.Join(home, "Compact LXQt", "x")); err != nil {
		t.Error(err)
	}
}
