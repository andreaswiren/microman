package main

import (
	"archive/zip"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"
	"time"
)

// The release exe is this program with a ZIP archive appended:
//
//	manifest.json     what is inside
//	base.qcow2        the Debian system image
//	runtime/...       QEMU (WINQ-EMU) and its licences
//
// A development build without the archive reads payload.zip next to the exe.
type Manifest struct {
	Version     string    `json:"version"`
	Built       time.Time `json:"built"`
	Image       string    `json:"image"` // first 12 hex digits of imageSHA256
	ImageSHA256 string    `json:"imageSHA256"`
	Runtime     string    `json:"runtime"`
	Debian      string    `json:"debian"`
}

func openPayload() (*zip.ReadCloser, error) {
	exe, err := os.Executable()
	if err != nil {
		return nil, err
	}
	if z, err := zip.OpenReader(exe); err == nil {
		return z, nil
	}
	return zip.OpenReader(filepath.Join(filepath.Dir(exe), "payload.zip"))
}

func readPayloadManifest(z *zip.ReadCloser) (*Manifest, error) {
	f, err := z.Open("manifest.json")
	if err != nil {
		return nil, err
	}
	defer f.Close()
	m := &Manifest{}
	return m, json.NewDecoder(io.LimitReader(f, 1<<20)).Decode(m)
}

// manifest describes the installed system image and runtime.
func (s *Store) manifest() (*Manifest, error) {
	b, err := os.ReadFile(filepath.Join(s.root, "manifest.json"))
	if err != nil {
		return nil, errors.New("the data folder has not been set up yet")
	}
	m := &Manifest{}
	return m, json.Unmarshal(b, m)
}

// needsInstall reports whether this exe brings something newer than the data folder has.
func (s *Store) needsInstall() bool {
	have, haveErr := s.manifest()
	z, err := openPayload()
	if err != nil {
		return haveErr != nil
	}
	defer z.Close()
	m, err := readPayloadManifest(z)
	if err != nil {
		return haveErr != nil
	}
	return haveErr != nil || (m.Built.After(have.Built) && (m.Image != have.Image || m.Runtime != have.Runtime))
}

// install unpacks the runtime and system image. Existing VMs keep the image
// they were created from; only new and reset VMs use the new one.
func (s *Store) install(progress func(done, total int64)) error {
	z, err := openPayload()
	if err != nil {
		return fmt.Errorf("this copy of the program has no system image in it (%w)", err)
	}
	defer z.Close()
	m, err := readPayloadManifest(z)
	if err != nil {
		return fmt.Errorf("damaged program file: %w", err)
	}
	for _, d := range []string{"images", "runtime", "vms", "packages.d"} {
		if err := os.MkdirAll(filepath.Join(s.root, d), 0o700); err != nil {
			return err
		}
	}
	var total, done int64
	for _, f := range z.File {
		total += int64(f.UncompressedSize64)
	}
	if free := freeBytes(s.root); free < uint64(total)+2<<30 {
		return fmt.Errorf("%s needs %d GB free, %d GB is available", s.root, (total+2<<30)>>30+1, free>>30)
	}
	step := func(n int) { done += int64(n); progress(done, total) }
	rt := filepath.Join(s.root, "runtime", m.Runtime)
	base := s.basePath(m.Image)
	for _, f := range z.File {
		switch {
		case f.Name == "base.qcow2":
			if _, err := os.Stat(base); err == nil {
				step(int(f.UncompressedSize64))
				continue
			}
			sum, err := extract(f, base+".part", step)
			if err != nil {
				return err
			}
			if sum != m.ImageSHA256 {
				os.Remove(base + ".part")
				return errors.New("the system image in this program file is damaged; copy or build it again")
			}
			if err := os.Rename(base+".part", base); err != nil {
				return err
			}
			os.Chmod(base, 0o400)
		case strings.HasPrefix(f.Name, "runtime/") && !strings.HasSuffix(f.Name, "/"):
			name := strings.TrimPrefix(f.Name, "runtime/")
			if !filepath.IsLocal(name) {
				return fmt.Errorf("unexpected path %q in the program file", f.Name)
			}
			target := filepath.Join(rt, name)
			if st, err := os.Stat(target); err == nil && st.Size() == int64(f.UncompressedSize64) {
				step(int(f.UncompressedSize64))
				continue
			}
			if err := os.MkdirAll(filepath.Dir(target), 0o700); err != nil {
				return err
			}
			if _, err := extract(f, target, step); err != nil {
				return err
			}
		}
	}
	b, _ := json.MarshalIndent(m, "", "  ")
	if err := os.WriteFile(filepath.Join(s.root, "manifest.json"), b, 0o600); err != nil {
		return err
	}
	s.pruneImages()
	return nil
}

func extract(f *zip.File, target string, step func(int)) (string, error) {
	in, err := f.Open()
	if err != nil {
		return "", err
	}
	defer in.Close()
	out, err := os.Create(target)
	if err != nil {
		return "", err
	}
	h := sha256.New()
	buf := make([]byte, 4<<20)
	for {
		n, rerr := in.Read(buf)
		h.Write(buf[:n])
		if _, err := out.Write(buf[:n]); err != nil {
			out.Close()
			return "", err
		}
		step(n)
		if rerr == io.EOF {
			break
		}
		if rerr != nil {
			out.Close()
			return "", fmt.Errorf("%s: %w", f.Name, rerr)
		}
	}
	return hex.EncodeToString(h.Sum(nil)), out.Close()
}
