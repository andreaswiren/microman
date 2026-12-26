package main

import (
	_ "embed"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"sync"
	"time"
	"unsafe"

	"github.com/jchv/go-webview2"
	"golang.org/x/sys/windows"
)

//go:embed assets/manager.html
var managerHTML string

func configFile() string {
	dir, _ := os.UserConfigDir()
	return filepath.Join(dir, "CompactLXQt", "location.txt")
}

// savedRoot finds the data folder: next to the exe (portable), then the
// chosen one, then the default.
func savedRoot() string {
	if exe, err := os.Executable(); err == nil {
		p := filepath.Join(filepath.Dir(exe), "CompactLXQt-data")
		if st, err := os.Stat(p); err == nil && st.IsDir() {
			return p
		}
	}
	if b, err := os.ReadFile(configFile()); err == nil && filepath.IsAbs(strings.TrimSpace(string(b))) {
		return strings.TrimSpace(string(b))
	}
	dir, _ := os.UserCacheDir()
	return filepath.Join(dir, "CompactLXQt")
}

type manager struct {
	s *Store

	mu       sync.Mutex
	fixed    bool // the data folder came from the command line
	progress float64
	setupErr string
	setupOn  bool
	updating map[string]string // VM id -> progress line
	results  map[string]string // VM id -> last error
}

type vmView struct {
	*VM
	Status    *Status `json:"status"`
	Running   bool    `json:"running"`
	Updating  string  `json:"updating"`
	LastError string  `json:"lastError"`
	DiskBytes int64   `json:"diskBytes"`
}

func (m *manager) state() (any, error) {
	m.mu.Lock()
	s := m.s
	m.mu.Unlock()
	list := s.list()
	views := make([]vmView, len(list))
	var wg sync.WaitGroup
	for i, vm := range list {
		wg.Go(func() {
			v := vmView{VM: vm, Running: !s.stopped(vm.ID)}
			if v.Running {
				v.Status, _ = s.status(vm.ID)
			}
			if st, err := os.Stat(s.vmFile(vm.ID, "disk.qcow2")); err == nil {
				v.DiskBytes = st.Size()
			}
			m.mu.Lock()
			v.Updating, v.LastError = m.updating[vm.ID], m.results[vm.ID]
			m.mu.Unlock()
			views[i] = v
		})
	}
	wg.Wait()
	man, _ := s.manifest()
	m.mu.Lock()
	defer m.mu.Unlock()
	return map[string]any{
		"version": version, "root": s.root, "fixedRoot": m.fixed, "freeBytes": freeBytes(existingParent(s.root)),
		"needsSetup": man == nil || (s.needsInstallCached() && !m.setupOn), "firstRun": man == nil,
		"setupRunning": m.setupOn, "progress": m.progress, "setupError": m.setupErr,
		"hypervisor": hypervisorPresent(), "hostCPUs": runtime.NumCPU(), "hostMemoryMiB": totalMemoryMiB(),
		"manifest": man, "vms": views, "catalog": s.catalog(),
	}, nil
}

var needsOnce struct {
	sync.Mutex
	root string
	at   time.Time
	val  bool
}

// needsInstallCached avoids opening the 2.5 GB exe on every refresh.
func (s *Store) needsInstallCached() bool {
	needsOnce.Lock()
	defer needsOnce.Unlock()
	if needsOnce.root != s.root || time.Since(needsOnce.at) > time.Minute {
		needsOnce.root, needsOnce.at, needsOnce.val = s.root, time.Now(), s.needsInstall()
	}
	return needsOnce.val
}

func existingParent(p string) string {
	for {
		if _, err := os.Stat(p); err == nil || filepath.Dir(p) == p {
			return p
		}
		p = filepath.Dir(p)
	}
}

func (m *manager) handle(method string, raw json.RawMessage) (any, error) {
	var a struct {
		ID    string          `json:"id"`
		Name  string          `json:"name"`
		Path  string          `json:"path"`
		VM    json.RawMessage `json:"vm"`
		IDs   []string        `json:"ids"`
		Log   string          `json:"log"`
		Image string          `json:"image"`
	}
	if err := json.Unmarshal(raw, &a); err != nil {
		return nil, err
	}
	m.mu.Lock()
	s := m.s
	m.mu.Unlock()
	if a.ID != "" {
		if _, err := s.load(a.ID); err != nil {
			return nil, err
		}
	}
	switch method {
	case "state":
		return m.state()
	case "pickFolder":
		return pickFolder(a.Name)
	case "setRoot":
		if m.fixed {
			return nil, errors.New("the data folder was given on the command line")
		}
		if !filepath.IsAbs(a.Path) || strings.HasPrefix(a.Path, `\\`) {
			return nil, errors.New("choose a folder on a local drive")
		}
		if entries, _ := os.ReadDir(a.Path); len(entries) > 0 {
			if _, err := (&Store{a.Path}).manifest(); err != nil {
				a.Path = filepath.Join(a.Path, "CompactLXQt") // never mix with other files
			}
		}
		os.MkdirAll(filepath.Dir(configFile()), 0o700)
		if err := os.WriteFile(configFile(), []byte(a.Path), 0o600); err != nil {
			return nil, err
		}
		m.mu.Lock()
		m.s = &Store{root: a.Path}
		m.mu.Unlock()
	case "setup":
		m.mu.Lock()
		if m.setupOn {
			m.mu.Unlock()
			return nil, nil
		}
		m.setupOn, m.progress, m.setupErr = true, 0, ""
		m.mu.Unlock()
		err := s.setup(func(done, total int64) { m.mu.Lock(); m.progress = float64(done) / float64(total); m.mu.Unlock() })
		needsOnce.Lock()
		needsOnce.at = time.Time{}
		needsOnce.Unlock()
		m.mu.Lock()
		m.setupOn = false
		if err != nil {
			m.setupErr = err.Error()
		}
		m.mu.Unlock()
		return nil, err
	case "enableHypervisor":
		return nil, enableHypervisor()
	case "defaults":
		return s.defaults(a.Name), nil
	case "create":
		vm := s.defaults(a.Name)
		if len(a.VM) > 0 {
			id, created := vm.ID, vm.Created
			if err := json.Unmarshal(a.VM, vm); err != nil {
				return nil, err
			}
			vm.ID, vm.Created = id, created
		}
		return vm, s.create(vm)
	case "save":
		vm, err := s.load(a.ID)
		if err != nil {
			return nil, err
		}
		pkgs := vm.Packages
		if err := json.Unmarshal(a.VM, vm); err != nil {
			return nil, err
		}
		vm.ID, vm.Packages = a.ID, pkgs
		if err := s.update(vm); err != nil {
			return nil, err
		}
		s.ctlCall(a.ID, ctlRequest{Op: "reload"}, 5*time.Second, nil)
	case "packages":
		return nil, s.setPackages(a.ID, a.IDs)
	case "start":
		m.setResult(a.ID, nil)
		return nil, s.start(a.ID, false)
	case "focus", "shutdown", "kill", "continue":
		_, err := s.ctlCall(a.ID, ctlRequest{Op: method}, 20*time.Second, nil)
		return nil, err
	case "info":
		var out any
		raw, err := s.ctlCall(a.ID, ctlRequest{Op: "info"}, 2*time.Minute, nil)
		if err == nil {
			err = json.Unmarshal(raw, &out)
		}
		return out, err
	case "update":
		return nil, m.update(s, a.IDs)
	case "remove":
		return nil, s.remove(a.ID)
	case "reset":
		return nil, s.reset(a.ID)
	case "duplicate":
		return s.duplicate(a.ID, a.Name)
	case "snapshots":
		return s.snapshots(a.ID)
	case "snapshotCreate":
		return nil, s.snapshot(a.ID, "-c", a.Name)
	case "snapshotRestore":
		return nil, s.snapshot(a.ID, "-a", a.Name)
	case "snapshotDelete":
		return nil, s.snapshot(a.ID, "-d", a.Name)
	case "openShare":
		vm, err := s.load(a.ID)
		if err != nil {
			return nil, err
		}
		if err := checkSharePath(vm.SharePath); err != nil {
			return nil, err
		}
		os.MkdirAll(vm.SharePath, 0o700)
		return nil, openInExplorer(vm.SharePath)
	case "openData":
		return nil, openInExplorer(s.root)
	case "log":
		if !slices.Contains([]string{"packages", "network", "launcher", "qemu", "serial"}, a.Log) {
			return nil, errors.New("unknown log")
		}
		b, err := os.ReadFile(s.vmFile(a.ID, "logs", a.Log+".log"))
		if errors.Is(err, os.ErrNotExist) {
			return "", nil
		}
		if len(b) > 40000 {
			b = b[len(b)-40000:]
		}
		return strings.ToValidUTF8(string(b), "?"), err
	default:
		return nil, fmt.Errorf("unknown method %q", method)
	}
	return nil, nil
}

func (m *manager) setResult(id string, err error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	delete(m.results, id)
	if err != nil {
		m.results[id] = err.Error()
	}
}

// update works through the VMs one at a time; memory may not fit them all.
func (m *manager) update(s *Store, ids []string) error {
	m.mu.Lock()
	for _, id := range ids {
		if m.updating[id] != "" {
			m.mu.Unlock()
			return errors.New("an update is already running")
		}
	}
	for _, id := range ids {
		m.updating[id] = "Waiting"
	}
	m.mu.Unlock()
	var errs []error
	for _, id := range ids {
		m.mu.Lock()
		m.updating[id] = "Updating"
		m.mu.Unlock()
		err := s.updateVM(id, nil)
		m.setResult(id, err)
		if err != nil {
			errs = append(errs, err)
		}
		m.mu.Lock()
		delete(m.updating, id)
		m.mu.Unlock()
	}
	return errors.Join(errs...)
}

func runManager(root string) error {
	runtime.LockOSThread()
	m := &manager{s: &Store{root: root}, fixed: root != "", updating: map[string]string{}, results: map[string]string{}}
	if root == "" {
		m.s.root = savedRoot()
	}
	m.s.root, _ = filepath.Abs(m.s.root)
	cache, _ := os.UserCacheDir()
	scale := float64(systemDPI()) / 96
	w := webview2.NewWithOptions(webview2.WebViewOptions{
		DataPath: filepath.Join(cache, "CompactLXQt-manager"), AutoFocus: true,
		WindowOptions: webview2.WindowOptions{Title: appName + " - PAW manager", Width: uint(1040 * scale), Height: uint(740 * scale), IconId: 1, Center: true},
	})
	if w == nil {
		return errors.New("the manager window needs Microsoft Edge WebView2, which is part of Windows 11.\n\nVMs can still be started with: CompactLXQt.exe --run NAME")
	}
	defer w.Destroy()
	// One entry point. Work happens off the UI thread; the answer comes back
	// through window.__reply.
	w.Bind("__call", func(id int, method string, args json.RawMessage) {
		go func() {
			res, err := m.handle(method, args)
			msg := map[string]any{"result": res}
			if err != nil {
				msg["error"] = err.Error()
			}
			b, _ := json.Marshal(msg) // Marshal escapes <, > and U+2028
			w.Dispatch(func() { w.Eval(fmt.Sprintf("window.__reply(%d,%s)", id, b)) })
		}()
	})
	w.SetHtml(managerHTML)
	w.Run()
	return nil
}

func systemDPI() uint32 {
	r, _, _ := user32.NewProc("GetDpiForSystem").Call()
	if r == 0 {
		return 96
	}
	return uint32(r)
}

// pickFolder shows the Windows folder picker. "" means cancelled.
func pickFolder(title string) (string, error) {
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()
	ole := windows.NewLazySystemDLL("ole32.dll")
	ole.NewProc("OleInitialize").Call(0)
	defer ole.NewProc("OleUninitialize").Call()
	owner, _, _ := procGetForegroundWindow.Call()
	if windowPID(owner) != windows.GetCurrentProcessId() {
		owner = 0
	}
	bi := struct {
		Owner, Root        uintptr
		DisplayName, Title *uint16
		Flags              uint32
		Callback, Param    uintptr
		Image              int32
	}{Owner: owner, Title: u16(title), Flags: 0x1 | 0x40}
	name := make([]uint16, 260)
	bi.DisplayName = &name[0]
	pidl, _, _ := shell32.NewProc("SHBrowseForFolderW").Call(uintptr(unsafe.Pointer(&bi)))
	if pidl == 0 {
		return "", nil
	}
	defer ole.NewProc("CoTaskMemFree").Call(pidl)
	path := make([]uint16, 32768)
	if r, _, _ := shell32.NewProc("SHGetPathFromIDListEx").Call(pidl, ptr(&path[0]), uintptr(len(path)), 0); r == 0 {
		return "", errors.New("that is not a normal folder")
	}
	return windows.UTF16ToString(path), nil
}
