package main

import (
	"crypto/rand"
	_ "embed"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/netip"
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"strings"
	"time"
)

const appName = "Compact LXQt"

//go:embed assets/catalog.json
var builtinCatalog []byte

// Store is the data folder:
//
//	images/base-<id>.qcow2   read-only system images, shared by VMs
//	runtime/<id>/            QEMU
//	vms/<id>/                one folder per VM: vm.json, disk.qcow2, run/, logs/, clipboard/
//	packages.d/*.json        extra package catalog entries
type Store struct{ root string }

// VM is one privileged-access workstation. Saved as vm.json.
type VM struct {
	ID            string    `json:"id"`
	Name          string    `json:"name"`
	Created       time.Time `json:"created"`
	Base          string    `json:"base"`
	CPUs          int       `json:"cpus"`
	MemoryMiB     int       `json:"memoryMiB"`
	DiskGiB       int       `json:"diskGiB"`
	Fullscreen    bool      `json:"fullscreen"`
	Graphics      string    `json:"graphics"` // auto, gpu, cpu
	Keyboard      string    `json:"keyboard"` // auto, se, us
	ClipboardIn   bool      `json:"clipboardIn"`
	ClipboardOut  bool      `json:"clipboardOut"`
	ShareEnabled  bool      `json:"shareEnabled"`
	SharePath     string    `json:"sharePath"`
	ShareReadOnly bool      `json:"shareReadOnly"`
	Microphone    bool      `json:"microphone"`
	Network       bool      `json:"network"`
	DNS           []string  `json:"dns"`
	Packages      []string  `json:"packages"`       // what the user wants
	Synced        []string  `json:"syncedPackages"` // what the guest last confirmed
	LastUpdate    time.Time `json:"lastUpdate,omitzero"`
}

type Package struct {
	ID          string          `json:"id"`
	Name        string          `json:"name"`
	Category    string          `json:"category"`
	Description string          `json:"description"`
	Builtin     bool            `json:"builtin,omitempty"`
	Conflicts   []string        `json:"conflicts,omitempty"`
	Packages    []string        `json:"packages"`
	// How the guest gets it; read by compact-control inside the VM.
	Repo     json.RawMessage `json:"repo,omitempty"`     // signed apt repository
	Release  json.RawMessage `json:"release,omitempty"`  // GitHub release or manifest
	Archive  json.RawMessage `json:"archive,omitempty"`  // files in a tar and their commands
	Defaults json.RawMessage `json:"defaults,omitempty"` // files in /etc/default
	Setup    json.RawMessage `json:"setup,omitempty"`    // commands to run afterwards
}

var vmIDPattern = regexp.MustCompile(`^[a-z0-9-]{1,40}$`)

func (s *Store) vmDir(id string) string { return filepath.Join(s.root, "vms", id) }
func (s *Store) vmFile(id string, p ...string) string {
	return filepath.Join(append([]string{s.vmDir(id)}, p...)...)
}
func (s *Store) basePath(id string) string {
	return filepath.Join(s.root, "images", "base-"+id+".qcow2")
}
func (s *Store) runDir(id string) string { return s.vmFile(id, "run") }

func (s *Store) load(id string) (*VM, error) {
	if !vmIDPattern.MatchString(id) {
		return nil, fmt.Errorf("invalid VM id %q", id)
	}
	b, err := os.ReadFile(s.vmFile(id, "vm.json"))
	if err != nil {
		return nil, fmt.Errorf("no VM %q: %w", id, err)
	}
	vm := &VM{}
	if err := json.Unmarshal(b, vm); err != nil {
		return nil, fmt.Errorf("%s: %w", s.vmFile(id, "vm.json"), err)
	}
	vm.ID = id
	return vm, nil
}

func (s *Store) save(vm *VM) error {
	b, _ := json.MarshalIndent(vm, "", "  ")
	path := s.vmFile(vm.ID, "vm.json")
	if err := os.WriteFile(path+".new", b, 0o600); err != nil {
		return err
	}
	return os.Rename(path+".new", path)
}

func (s *Store) list() []*VM {
	entries, _ := os.ReadDir(filepath.Join(s.root, "vms"))
	var out []*VM
	for _, e := range entries {
		if vm, err := s.load(e.Name()); err == nil {
			out = append(out, vm)
		}
	}
	slices.SortFunc(out, func(a, b *VM) int { return a.Created.Compare(b.Created) })
	return out
}

func (s *Store) catalog() []Package {
	var out []Package
	if err := json.Unmarshal(builtinCatalog, &out); err != nil {
		panic(err)
	}
	files, _ := filepath.Glob(filepath.Join(s.root, "packages.d", "*.json"))
	for _, f := range files {
		var extra []Package
		b, err := os.ReadFile(f)
		if err == nil {
			err = json.Unmarshal(b, &extra)
		}
		if err != nil {
			logf("package catalog %s: %v", f, err)
			continue
		}
		for _, p := range extra {
			p.Builtin = false
			if i := slices.IndexFunc(out, func(q Package) bool { return q.ID == p.ID }); i >= 0 {
				logf("package catalog %s: %s already exists, skipped", f, p.ID)
				continue
			}
			out = append(out, p)
		}
	}
	return out
}

func defaultPackages() (ids []string) {
	var all []Package
	json.Unmarshal(builtinCatalog, &all)
	for _, p := range all {
		if p.Builtin {
			ids = append(ids, p.ID)
		}
	}
	return ids
}

func (vm *VM) validate() error {
	vm.Name = strings.TrimSpace(vm.Name)
	if vm.Name == "" || len(vm.Name) > 60 || strings.ContainsFunc(vm.Name, func(r rune) bool { return r < ' ' }) {
		return errors.New("the name must have 1 to 60 characters")
	}
	if vm.CPUs < 1 || vm.CPUs > runtime.NumCPU() {
		return fmt.Errorf("processors must be between 1 and %d", runtime.NumCPU())
	}
	if vm.MemoryMiB < 2048 || vm.MemoryMiB > int(totalMemoryMiB()) {
		return fmt.Errorf("memory must be between 2048 and %d MiB", totalMemoryMiB())
	}
	if vm.DiskGiB < 64 || vm.DiskGiB > 2048 {
		return errors.New("the disk must be between 64 and 2048 GiB")
	}
	if !slices.Contains([]string{"auto", "gpu", "cpu"}, vm.Graphics) || !slices.Contains([]string{"auto", "se", "us"}, vm.Keyboard) {
		return errors.New("unknown graphics or keyboard setting")
	}
	if _, err := vm.resolvers(); err != nil {
		return err
	}
	if vm.ShareEnabled {
		return checkSharePath(vm.SharePath)
	}
	return nil
}

func (vm *VM) resolvers() (out []netip.AddrPort, err error) {
	for _, d := range vm.DNS {
		ip, err := netip.ParseAddr(strings.TrimSpace(d))
		if err != nil || !ip.Is4() {
			return nil, fmt.Errorf("DNS server %q is not an IPv4 address", d)
		}
		for _, n := range blockedNets {
			if n.Contains(ip) {
				return nil, fmt.Errorf("DNS server %s is a local address, which VMs must not reach", d)
			}
		}
		out = append(out, netip.AddrPortFrom(ip, 53))
	}
	if len(out) == 0 {
		return nil, errors.New("at least one DNS server is needed")
	}
	return out, nil
}

// checkSharePath keeps people from handing a VM their whole profile or drive.
func checkSharePath(p string) error {
	if !filepath.IsAbs(p) || strings.HasPrefix(p, `\\`) {
		return errors.New("the shared folder must be a local folder with a full path")
	}
	home, _ := os.UserHomeDir()
	p = filepath.Clean(p)
	if filepath.Dir(p) == p || isWithin(p, home) || isWithin(p, os.Getenv("SystemRoot")) || isWithin(os.Getenv("SystemRoot"), p) {
		return errors.New("choose a folder of its own, not a drive, your whole profile or Windows")
	}
	return nil
}

// isWithin reports whether child is parent or lies below it.
func isWithin(parent, child string) bool {
	rel, err := filepath.Rel(strings.ToLower(parent), strings.ToLower(child))
	return err == nil && rel != ".." && !strings.HasPrefix(rel, `..\`)
}

func newVMID(name string) string {
	id := strings.Trim(regexp.MustCompile(`[^a-z0-9]+`).ReplaceAllString(strings.ToLower(name), "-"), "-")
	if len(id) > 20 {
		id = strings.Trim(id[:20], "-")
	}
	if id == "" {
		id = "vm"
	}
	b := make([]byte, 2)
	rand.Read(b)
	return id + "-" + hex.EncodeToString(b)
}

func (s *Store) defaults(name string) *VM {
	home, _ := os.UserHomeDir()
	mem := min(8192, int(totalMemoryMiB()/2)/1024*1024)
	return &VM{
		ID: newVMID(name), Name: name, Created: time.Now().UTC().Truncate(time.Second),
		CPUs: max(1, min(8, runtime.NumCPU()/2)), MemoryMiB: max(2048, mem), DiskGiB: 64,
		Graphics: "auto", Keyboard: "auto", ClipboardIn: true, ClipboardOut: true,
		ShareEnabled: true, SharePath: filepath.Join(home, appName, safeFileName(name)),
		Network: true, DNS: []string{"9.9.9.9", "1.1.1.1"},
		Packages: defaultPackages(), Synced: defaultPackages(),
	}
}

func (s *Store) create(vm *VM) error {
	if err := vm.validate(); err != nil {
		return err
	}
	for _, other := range s.list() {
		if strings.EqualFold(other.Name, vm.Name) {
			return fmt.Errorf("there is already a VM named %q", vm.Name)
		}
	}
	m, err := s.manifest()
	if err != nil {
		return err
	}
	vm.Base = m.Image
	vm.Synced = defaultPackages()
	if len(s.vmFile(vm.ID, "run", "control.sock")) > 100 {
		return errors.New("the data folder's path is too long; choose a shorter one")
	}
	if err := os.MkdirAll(s.runDir(vm.ID), 0o700); err != nil {
		return err
	}
	if _, err := s.qemuImg("create", "-q", "-f", "qcow2", "-F", "qcow2", "-o", "lazy_refcounts=on",
		"-b", "../../images/base-"+vm.Base+".qcow2", s.vmFile(vm.ID, "disk.qcow2"), fmt.Sprintf("%dG", vm.DiskGiB)); err != nil {
		os.RemoveAll(s.vmDir(vm.ID))
		return err
	}
	return s.save(vm)
}

// update saves edited settings. The disk only ever grows.
func (s *Store) update(vm *VM) error {
	old, err := s.load(vm.ID)
	if err != nil {
		return err
	}
	vm.Base, vm.Created, vm.Synced, vm.LastUpdate = old.Base, old.Created, old.Synced, old.LastUpdate
	if err := vm.validate(); err != nil {
		return err
	}
	if vm.DiskGiB < old.DiskGiB {
		return errors.New("a disk can grow but not shrink")
	}
	if vm.DiskGiB > old.DiskGiB {
		unlock, err := s.lock(vm.ID)
		if err != nil {
			return errors.New("shut the VM down before changing its disk size")
		}
		defer unlock()
		if _, err := s.qemuImg("resize", "-q", s.vmFile(vm.ID, "disk.qcow2"), fmt.Sprintf("%dG", vm.DiskGiB)); err != nil {
			return err
		}
	}
	return s.save(vm)
}

func (s *Store) remove(id string) error {
	vm, err := s.load(id) // also validates the id before anything is deleted
	if err != nil {
		return err
	}
	unlock, err := s.lock(id)
	if err != nil {
		return errors.New("shut the VM down first")
	}
	unlock()
	if err := os.RemoveAll(s.vmDir(vm.ID)); err != nil {
		return err
	}
	s.pruneImages()
	return nil
}

// reset returns the VM to the installed state and removes its snapshots.
func (s *Store) reset(id string) error {
	vm, err := s.load(id)
	if err != nil {
		return err
	}
	unlock, err := s.lock(id)
	if err != nil {
		return errors.New("shut the VM down first")
	}
	defer unlock()
	m, err := s.manifest()
	if err != nil {
		return err
	}
	disk := s.vmFile(id, "disk.qcow2")
	if _, err := s.qemuImg("create", "-q", "-f", "qcow2", "-F", "qcow2", "-o", "lazy_refcounts=on",
		"-b", "../../images/base-"+m.Image+".qcow2", disk+".new", fmt.Sprintf("%dG", vm.DiskGiB)); err != nil {
		return err
	}
	if err := os.Rename(disk+".new", disk); err != nil {
		return err
	}
	vm.Base, vm.Synced, vm.LastUpdate = m.Image, defaultPackages(), time.Time{}
	if err := s.save(vm); err != nil {
		return err
	}
	s.pruneImages()
	return nil
}

func (s *Store) duplicate(id, name string) (*VM, error) {
	vm, err := s.load(id)
	if err != nil {
		return nil, err
	}
	unlock, err := s.lock(id)
	if err != nil {
		return nil, errors.New("shut the VM down first")
	}
	defer unlock()
	fresh := s.defaults(name)
	vm.ID, vm.Name, vm.Created, vm.SharePath = fresh.ID, name, fresh.Created, fresh.SharePath
	if err := vm.validate(); err != nil {
		return nil, err
	}
	if err := os.MkdirAll(s.runDir(vm.ID), 0o700); err != nil {
		return nil, err
	}
	if err := copyFile(s.vmFile(id, "disk.qcow2"), s.vmFile(vm.ID, "disk.qcow2")); err != nil {
		os.RemoveAll(s.vmDir(vm.ID))
		return nil, err
	}
	return vm, s.save(vm)
}

// pruneImages deletes system images no VM is built on, except the current one.
func (s *Store) pruneImages() {
	keep := map[string]bool{}
	if m, err := s.manifest(); err == nil {
		keep[m.Image] = true
	} else {
		return
	}
	entries, _ := os.ReadDir(filepath.Join(s.root, "vms"))
	for _, e := range entries {
		vm, err := s.load(e.Name())
		if err != nil { // unreadable: it might need any image
			return
		}
		keep[vm.Base] = true
	}
	files, _ := filepath.Glob(s.basePath("*"))
	for _, f := range files {
		id := strings.TrimSuffix(strings.TrimPrefix(filepath.Base(f), "base-"), ".qcow2")
		if !keep[id] {
			os.Remove(f)
		}
	}
}

type Snapshot struct {
	Name string    `json:"name"`
	Date time.Time `json:"date"`
}

func (s *Store) snapshots(id string) ([]Snapshot, error) {
	out, err := s.qemuImg("info", "-U", "--output=json", s.vmFile(id, "disk.qcow2"))
	if err != nil {
		return nil, err
	}
	var info struct {
		Snapshots []struct {
			Name string `json:"name"`
			Sec  int64  `json:"date-sec"`
		} `json:"snapshots"`
	}
	if err := json.Unmarshal(out, &info); err != nil {
		return nil, err
	}
	list := []Snapshot{}
	for _, x := range info.Snapshots {
		list = append(list, Snapshot{x.Name, time.Unix(x.Sec, 0)})
	}
	return list, nil
}

// snapshot runs qemu-img's create (-c), apply (-a) or delete (-d).
func (s *Store) snapshot(id, op, name string) error {
	name = strings.TrimSpace(name)
	if name == "" || len(name) > 60 || strings.HasPrefix(name, "-") {
		return errors.New("the snapshot needs a name of 1 to 60 characters")
	}
	vm, err := s.load(id)
	if err != nil {
		return err
	}
	unlock, err := s.lock(id)
	if err != nil {
		return errors.New("shut the VM down first")
	}
	defer unlock()
	have, err := s.snapshots(id)
	if err != nil {
		return err
	}
	exists := slices.ContainsFunc(have, func(x Snapshot) bool { return x.Name == name })
	if op == "-c" && exists {
		return fmt.Errorf("there is already a snapshot named %q", name)
	}
	if op != "-c" && !exists {
		return fmt.Errorf("no snapshot named %q", name)
	}
	if _, err := s.qemuImg("snapshot", op, name, s.vmFile(id, "disk.qcow2")); err != nil {
		return err
	}
	if op == "-a" { // the disk may hold other packages now; compare again at next start
		vm.Synced = nil
		return s.save(vm)
	}
	return nil
}

func copyFile(src, dst string) error {
	in, err := os.Open(src)
	if err != nil {
		return err
	}
	defer in.Close()
	out, err := os.OpenFile(dst, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o600)
	if err != nil {
		return err
	}
	_, err = io.Copy(out, in)
	return errors.Join(err, out.Close())
}
