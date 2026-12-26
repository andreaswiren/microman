package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"

	"golang.org/x/sys/windows"
)

// Runner owns one running VM. Every VM has its own launcher process, so two
// VMs share neither a NAT, nor a clipboard bridge, nor a crash.
type Runner struct {
	store    *Store
	headless bool

	mu       sync.Mutex
	vm       *VM
	state    string // starting, running, stopping
	task     string // what the guest is busy with
	lastErr  string
	gpu      bool
	reboot   bool
	pid      uint32
	qmp      *qmp
	guest    *guestControl
	bridge   *bridge
	syncing  sync.Mutex
	stopping bool
}

type Status struct {
	State          string `json:"state"`
	Ready          bool   `json:"ready"`
	Task           string `json:"task"`
	Error          string `json:"error"`
	GPU            bool   `json:"gpu"`
	Headless       bool   `json:"headless"`
	RebootRequired bool   `json:"rebootRequired"`
}

func runVM(s *Store, id string, headless bool) error {
	vm, err := s.load(id)
	if err != nil {
		return err
	}
	unlock, err := s.lock(id)
	if err != nil {
		if !headless {
			s.ctlCall(id, ctlRequest{Op: "focus"}, 5*time.Second, nil)
		}
		return err
	}
	defer unlock()
	os.MkdirAll(s.vmFile(id, "logs"), 0o700)
	setLog(s.vmFile(id, "logs", "launcher.log"))
	if !hypervisorPresent() {
		return errors.New("Windows Hypervisor Platform is not available")
	}
	r := &Runner{store: s, vm: vm, headless: headless, state: "starting", guest: newGuestControl()}
	r.bridge = newBridge(r)

	ctl, err := listenUnix(filepath.Join(s.runDir(id), "launcher.sock"))
	if err != nil {
		return err
	}
	defer ctl.Close()
	go acceptAll(ctl, r.serveControl)

	guestCtl, err := listenUnix(filepath.Join(s.runDir(id), "control.sock"))
	if err != nil {
		return err
	}
	defer guestCtl.Close()
	go acceptAll(guestCtl, func(c net.Conn) {
		r.mu.Lock()
		g := r.guest
		r.mu.Unlock()
		g.serve(c)
	})

	br, err := listenUnix(filepath.Join(s.runDir(id), "bridge.sock"))
	if err != nil {
		return err
	}
	defer br.Close()
	go acceptAll(br, r.bridge.serve)

	if vm.Network {
		dns, err := vm.resolvers()
		if err != nil {
			return err
		}
		n, err := newNAT(dns, windowsRoute, netLogger(s.vmFile(id, "logs", "network.log")))
		if err != nil {
			return err
		}
		l, err := listenUnix(filepath.Join(s.runDir(id), "net.sock"))
		if err != nil {
			return err
		}
		defer l.Close()
		go acceptAll(l, n.serve)
	}

	if !headless {
		go r.runUI()
	}
	defer closeUI()
	r.gpu = vm.Graphics != "cpu" && !headless
	for {
		started := time.Now()
		restart, err := r.runQEMU()
		if err != nil && r.gpu && vm.Graphics == "auto" && time.Since(started) < 30*time.Second {
			logf("GPU start failed (%v), using CPU rendering", err)
			r.gpu = false
			continue
		}
		if err != nil {
			return err
		}
		if !restart {
			return nil
		}
		logf("guest restarted")
		r.mu.Lock()
		r.state, r.guest, r.reboot = "starting", newGuestControl(), false
		r.mu.Unlock()
	}
}

func acceptAll(l net.Listener, handle func(net.Conn)) {
	for {
		c, err := l.Accept()
		if err != nil {
			return
		}
		go handle(c)
	}
}

func opt(v string) string { return strings.ReplaceAll(v, ",", ",,") }

func (r *Runner) qemuArgs() []string {
	s, vm := r.store, r.vm
	run := func(name string) string { return opt(filepath.ToSlash(filepath.Join(s.runDir(vm.ID), name))) }
	args := []string{
		"-nodefaults", "-no-user-config", "-no-reboot",
		"-name", opt(vm.Name),
		"-machine", "q35,accel=whpx,vmport=off", "-cpu", "host",
		"-smp", strconv.Itoa(vm.CPUs), "-m", fmt.Sprintf("%dM", vm.MemoryMiB),
		"-boot", "strict=on",
		"-object", "iothread,id=io0",
		"-drive", "if=none,id=d0,file=" + opt(s.vmFile(vm.ID, "disk.qcow2")) + ",format=qcow2,cache=writeback,aio=threads,discard=unmap,detect-zeroes=unmap,werror=stop",
		"-device", "virtio-blk-pci,drive=d0,iothread=io0,bootindex=0",
		"-device", "virtio-keyboard-pci", "-device", "virtio-tablet-pci",
		"-device", "virtio-rng-pci",
		"-global", "ICH9-LPC.disable_s3=1", "-global", "ICH9-LPC.disable_s4=1",
		"-device", "virtio-serial-pci",
		"-chardev", "socket,id=bridge,path=" + run("bridge.sock"),
		"-device", "virtserialport,chardev=bridge,name=dev.compactlxqt.bridge",
		"-chardev", "socket,id=control,path=" + run("control.sock"),
		"-device", "virtserialport,chardev=control,name=dev.compactlxqt.control",
		"-chardev", "socket,id=serial,path=" + run("serial.sock") + ",server=on,wait=off,logfile=" + opt(s.vmFile(vm.ID, "logs", "serial.log")),
		"-serial", "chardev:serial",
		"-qmp", "unix:" + run("qmp.sock") + ",server=on,wait=off",
	}
	if vm.Network {
		// The only network cable. "stream" carries bare frames to nat.go;
		// QEMU's own NAT (slirp), which would reach the LAN, is never used.
		args = append(args, "-netdev", "stream,id=n0,server=off,addr.type=unix,addr.path="+run("net.sock"),
			"-device", "virtio-net-pci,netdev=n0,romfile=,mac=52:54:00:4d:4d:02")
	}
	if vm.ShareEnabled {
		share := "local,id=share0,path=" + opt(vm.SharePath) + ",mount_tag=clxqtshare,security_model=none"
		if vm.ShareReadOnly {
			share += ",readonly=on"
		}
		args = append(args, "-virtfs", share)
	}
	switch {
	case r.headless:
		args = append(args, "-vga", "none", "-device", "virtio-gpu-pci", "-display", "none")
	case r.gpu:
		hostmem := "4G"
		if vm.MemoryMiB < 4096 {
			hostmem = "2G"
		}
		args = append(args, "-device", "virtio-vga-gl,blob=on,venus=on,hostmem="+hostmem,
			"-display", "sdl,gl=on,show-cursor=off,window-close=off")
	default:
		args = append(args, "-vga", "none", "-device", "virtio-gpu-pci", "-display", "sdl,gl=off,show-cursor=off,window-close=off")
	}
	if !r.headless {
		audio := "sdl,id=snd"
		if !vm.Microphone {
			audio += ",in.voices=0"
		}
		args = append(args, "-audiodev", audio, "-device", "virtio-sound-pci,audiodev=snd")
		if vm.Fullscreen {
			args = append(args, "-full-screen")
		}
	}
	return args
}

// runQEMU runs the VM once. restart is true when the guest asked to reboot.
func (r *Runner) runQEMU() (restart bool, err error) {
	s, vm := r.store, r.vm
	if vm.ShareEnabled {
		if err := checkSharePath(vm.SharePath); err != nil {
			return false, err
		}
		if err := os.MkdirAll(vm.SharePath, 0o700); err != nil {
			return false, fmt.Errorf("shared folder: %w", err)
		}
	}
	m, err := s.manifest()
	if err != nil {
		return false, err
	}
	bin := filepath.Join(s.root, "runtime", m.Runtime, "bin")
	for _, n := range []string{"qmp.sock", "serial.sock"} {
		os.Remove(filepath.Join(s.runDir(vm.ID), n))
	}
	stderr, err := os.Create(s.vmFile(vm.ID, "logs", "qemu.log"))
	if err != nil {
		return false, err
	}
	defer stderr.Close()

	cmd := exec.Command(filepath.Join(bin, "qemu-system-x86_64.exe"), r.qemuArgs()...)
	cmd.Dir, cmd.Stderr, cmd.Stdout = bin, stderr, stderr
	cmd.Env = append(os.Environ(), "OMARCHY_SDL_EXTERNAL_KEYBOARD_HOOK=1")
	cmd.SysProcAttr = &syscall.SysProcAttr{CreationFlags: windows.CREATE_NO_WINDOW}
	if self, err := inheritableSelf(); err == nil {
		defer windows.CloseHandle(self)
		cmd.SysProcAttr.AdditionalInheritedHandles = []syscall.Handle{syscall.Handle(self)}
		cmd.Env = append(cmd.Env, fmt.Sprintf("TRYOMARCHY_LAUNCHER_HANDLE=%d", self))
	}
	logf("starting %s", cmd.String())
	if err := cmd.Start(); err != nil {
		return false, err
	}
	if job, err := newJob(); err != nil {
		logf("job limits: %v", err)
	} else {
		defer windows.CloseHandle(job)
		h, err := windows.OpenProcess(windows.PROCESS_SET_QUOTA|windows.PROCESS_TERMINATE, false, uint32(cmd.Process.Pid))
		if err == nil {
			err = windows.AssignProcessToJobObject(job, h)
			windows.CloseHandle(h)
		}
		if err != nil {
			logf("job limits: %v", err)
		}
	}
	var cause struct {
		Guest  bool   `json:"guest"`
		Reason string `json:"reason"`
	}
	var causeMu sync.Mutex
	exited := make(chan error, 1)
	go func() { exited <- cmd.Wait() }()

	q, qerr := dialQMP(filepath.Join(s.runDir(vm.ID), "qmp.sock"), 15*time.Second, func(name string, data json.RawMessage) {
		switch name {
		case "SHUTDOWN":
			causeMu.Lock()
			json.Unmarshal(data, &cause)
			causeMu.Unlock()
		case "BLOCK_IO_ERROR":
			r.setError("Windows could not write to the VM's disk file. The VM is paused; free some disk space and choose Continue.")
		}
	})
	r.mu.Lock()
	r.qmp, r.pid = q, uint32(cmd.Process.Pid)
	guest := r.guest
	r.mu.Unlock()
	if qerr != nil {
		select {
		case <-exited:
		default:
			cmd.Process.Kill()
			<-exited
		}
		return false, fmt.Errorf("QEMU did not start: %s", tail(stderr.Name()))
	}
	go r.whenReady(guest)

	werr := <-exited
	r.mu.Lock()
	r.pid, r.qmp = 0, nil
	stopping := r.stopping
	r.mu.Unlock()
	time.Sleep(50 * time.Millisecond)
	causeMu.Lock()
	defer causeMu.Unlock()
	logf("QEMU ended: %v, %+v", werr, cause)
	if cause.Reason == "guest-reset" && !stopping {
		return true, nil
	}
	if werr != nil && !stopping {
		return false, fmt.Errorf("the VM stopped unexpectedly: %s", tail(stderr.Name()))
	}
	return false, nil
}

func (r *Runner) whenReady(g *guestControl) {
	<-g.ready
	r.mu.Lock()
	r.state = "running"
	r.mu.Unlock()
	logf("guest is ready")
	r.syncPackages()
}

func (r *Runner) setError(s string) {
	r.mu.Lock()
	r.lastErr = s
	r.mu.Unlock()
	if s != "" {
		logf("error: %s", s)
	}
}

func (r *Runner) begin(task string) *guestControl {
	r.syncing.Lock()
	r.mu.Lock()
	defer r.mu.Unlock()
	r.task, r.lastErr = task, ""
	return r.guest
}

func (r *Runner) end(err error) error {
	r.mu.Lock()
	r.task = ""
	r.mu.Unlock()
	if err != nil {
		r.setError(err.Error())
	}
	r.syncing.Unlock()
	return err
}

func sameSet(a, b []string) bool {
	a, b = slices.Clone(a), slices.Clone(b)
	slices.Sort(a)
	slices.Sort(b)
	return slices.Equal(slices.Compact(a), slices.Compact(b))
}

// syncPackages makes the guest match the package list chosen in the manager.
func (r *Runner) syncPackages() error {
	vm, err := r.store.load(r.vm.ID)
	if err != nil {
		return err
	}
	if sameSet(vm.Packages, vm.Synced) {
		return nil
	}
	var want, drop []Package
	for _, p := range r.store.catalog() {
		if slices.Contains(vm.Packages, p.ID) {
			want = append(want, p)
		} else {
			drop = append(drop, p)
		}
	}
	g := r.begin("Installing packages")
	log := openLog(r.store.vmFile(vm.ID, "logs", "packages.log"))
	defer log.Close()
	_, err = g.call(map[string]any{"op": "sync", "want": want, "drop": drop}, func(s string) { log.WriteString(s) })
	if err == nil {
		err = r.store.modify(vm.ID, func(v *VM) error { v.Synced = vm.Packages; return nil })
	}
	return r.end(err)
}

func (r *Runner) update(out func(string)) error {
	g := r.begin("Updating")
	log := openLog(r.store.vmFile(r.vm.ID, "logs", "packages.log"))
	defer log.Close()
	raw, err := g.call(map[string]any{"op": "update"}, func(s string) {
		log.WriteString(s)
		if out != nil {
			out(s)
		}
	})
	if err == nil {
		var res reply
		json.Unmarshal(raw, &res)
		r.mu.Lock()
		r.reboot = res.RebootRequired
		r.mu.Unlock()
		err = r.store.modify(r.vm.ID, func(v *VM) error { v.LastUpdate = time.Now().UTC(); return nil })
	}
	return r.end(err)
}

func (r *Runner) command(name string, args any) error {
	r.mu.Lock()
	q := r.qmp
	r.mu.Unlock()
	if q == nil {
		return errors.New("the VM is not running")
	}
	_, err := q.do(name, args)
	return err
}

// shutdown asks the guest to power off, like pressing a PC's power button.
func (r *Runner) shutdown() error {
	r.mu.Lock()
	r.state, r.stopping = "stopping", true
	g := r.guest
	r.mu.Unlock()
	// The desktop may claim the power button, so ask the root service first.
	select {
	case <-g.ready:
		go g.call(map[string]any{"op": "exec", "user": "root", "cmd": "systemctl poweroff"}, nil)
		return nil
	default:
		return r.command("system_powerdown", nil)
	}
}

func (r *Runner) status() Status {
	r.mu.Lock()
	defer r.mu.Unlock()
	return Status{State: r.state, Ready: r.state == "running", Task: r.task, Error: r.lastErr, GPU: r.gpu, Headless: r.headless, RebootRequired: r.reboot}
}

// serveControl answers the manager and the command line.
func (r *Runner) serveControl(c net.Conn) {
	defer c.Close()
	var req ctlRequest
	if json.NewDecoder(c).Decode(&req) != nil {
		return
	}
	enc := json.NewEncoder(c)
	var mu sync.Mutex
	out := func(s string) { mu.Lock(); enc.Encode(reply{Out: s}); mu.Unlock() }
	finish := func(result any, err error) {
		rc := 0
		p := reply{RC: &rc}
		if raw, ok := result.(json.RawMessage); ok {
			p.Result = raw
		} else if result != nil {
			p.Result, _ = json.Marshal(result)
		}
		if err != nil {
			rc, p.Error = 1, err.Error()
		}
		mu.Lock()
		enc.Encode(p)
		mu.Unlock()
	}
	str := func(k string) string { s, _ := req.Args[k].(string); return s }
	switch req.Op {
	case "status":
		finish(r.status(), nil)
	case "shutdown":
		finish(nil, r.shutdown())
	case "kill":
		r.mu.Lock()
		r.stopping = true
		r.mu.Unlock()
		finish(nil, r.command("quit", nil))
	case "continue":
		r.setError("")
		finish(nil, r.command("cont", nil))
	case "focus":
		r.mu.Lock()
		pid := r.pid
		r.mu.Unlock()
		if w := mainWindowOf(pid); w != 0 {
			focusWindow(w)
		}
		finish(nil, nil)
	case "reload": // settings that apply without a restart
		vm, err := r.store.load(r.vm.ID)
		if err == nil {
			r.bridge.configure(vm)
			go r.syncPackages()
		}
		finish(nil, err)
	case "update":
		finish(nil, r.update(out))
	case "info", "exec":
		r.mu.Lock()
		g := r.guest
		r.mu.Unlock()
		msg := map[string]any{"op": req.Op}
		if req.Op == "exec" {
			msg["cmd"], msg["user"] = str("cmd"), str("user")
		}
		raw, err := g.call(msg, out)
		finish(raw, err)
	case "qmp":
		r.mu.Lock()
		q := r.qmp
		r.mu.Unlock()
		if q == nil {
			finish(nil, errors.New("the VM is not running"))
			return
		}
		raw, err := q.do(str("command"), req.Args["arguments"])
		finish(raw, err)
	default:
		finish(nil, fmt.Errorf("unknown request %q", req.Op))
	}
}

func tail(path string) string {
	b, _ := os.ReadFile(path)
	if len(b) > 1500 {
		b = b[len(b)-1500:]
	}
	if s := strings.TrimSpace(string(b)); s != "" {
		return s
	}
	return "no message from QEMU"
}
