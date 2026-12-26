// pack appends the system image and QEMU to the launcher, giving one exe.
//
//	pack LAUNCHER BASE.qcow2 RUNTIME.zip VERSION OUT.exe
package main

import (
	"archive/zip"
	"compress/flate"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"strings"
	"time"
)

func check(err error) {
	if err != nil {
		fmt.Fprintln(os.Stderr, "pack:", err)
		os.Exit(1)
	}
}

func hashFile(path string) string {
	f, err := os.Open(path)
	check(err)
	defer f.Close()
	h := sha256.New()
	_, err = io.CopyBuffer(h, f, make([]byte, 4<<20))
	check(err)
	return hex.EncodeToString(h.Sum(nil))
}

func main() {
	if len(os.Args) != 6 {
		check(fmt.Errorf("usage: pack LAUNCHER BASE.qcow2 RUNTIME.zip VERSION OUT.exe"))
	}
	launcher, base, runtime, version, out := os.Args[1], os.Args[2], os.Args[3], os.Args[4], os.Args[5]
	image, rt := hashFile(base), hashFile(runtime)
	manifest, _ := json.MarshalIndent(map[string]any{
		"version": version, "built": time.Now().UTC().Truncate(time.Second),
		"image": image[:12], "imageSHA256": image, "runtime": rt[:12], "debian": "trixie",
	}, "", "  ")

	f, err := os.Create(out + ".part")
	check(err)
	l, err := os.Open(launcher)
	check(err)
	n, err := io.Copy(f, l)
	check(err)
	l.Close()
	z := zip.NewWriter(f)
	z.SetOffset(n)
	z.RegisterCompressor(zip.Deflate, func(w io.Writer) (io.WriteCloser, error) { return flate.NewWriter(w, flate.BestCompression) })
	w, err := z.Create("manifest.json")
	check(err)
	w.Write(manifest)
	r, err := zip.OpenReader(runtime)
	check(err)
	for _, e := range r.File {
		if strings.HasSuffix(e.Name, "/") {
			continue
		}
		src, err := e.Open()
		check(err)
		w, err := z.Create("runtime/" + e.Name)
		check(err)
		_, err = io.Copy(w, src)
		check(err)
		src.Close()
	}
	// Already compressed: stored as it is.
	w, err = z.CreateHeader(&zip.FileHeader{Name: "base.qcow2", Method: zip.Store})
	check(err)
	b, err := os.Open(base)
	check(err)
	_, err = io.CopyBuffer(struct{ io.Writer }{w}, b, make([]byte, 4<<20))
	check(err)
	check(z.Close())
	st, err := f.Stat()
	check(err)
	check(f.Close())
	if st.Size() >= 4<<30 {
		check(fmt.Errorf("%s would be %d bytes; Windows cannot start an exe of 4 GiB or more", out, st.Size()))
	}
	check(os.Rename(out+".part", out))
	fmt.Printf("%s  %.2f GiB  image %s\n", out, float64(st.Size())/(1<<30), image[:12])
}
