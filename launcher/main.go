// Compact LXQt: a manager for isolated Debian workstations on Windows.
package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"syscall"
	"time"

	"golang.org/x/sys/windows"
)

var version = "dev"

const usage = `Compact LXQt ` + `
Without arguments the PAW manager opens.

  --root DIR            use another data folder (before any command)
  --list                list the VMs
  --create NAME         create a VM with default settings
  --run VM              start a VM in a window
  --run-headless VM     start a VM without a window
  --shutdown VM         shut a VM down
  --update VM|all       update; stopped VMs are started without a window for it
  --packages VM [+ID|-ID ...]
                        list the optional packages, or add and remove some
  --exec VM COMMAND     run a shell command in a running VM (--root-exec: as root)
  --status VM           print a running VM's state as JSON
  --qmp VM CMD [JSON]   send a command to the VM's QEMU
  --setup               unpack the system image and exit
  --version

VM is the id or the name shown by --list.
`

func main() {
	args := os.Args[1:]
	root := ""
	if len(args) >= 2 && args[0] == "--root" {
		root, args = args[1], args[2:]
	}
	if len(args) == 0 {
		if err := runManager(root); err != nil {
			messageBox(0, err.Error(), windows.MB_ICONERROR)
			os.Exit(1)
		}
		return
	}
	s := &Store{root: root}
	if root == "" {
		s.root = savedRoot()
	}
	s.root, _ = filepath.Abs(s.root)
	if err := cli(s, args); err != nil {
		fmt.Fprintln(os.Stderr, "error:", err)
		if args[0] == "--run" && os.Getenv("COMPACT_QUIET") == "" {
			messageBox(0, err.Error(), windows.MB_ICONERROR)
		}
		var code exitCode
		if errors.As(err, &code) {
			os.Exit(int(code))
		}
		os.Exit(1)
	}
}

type exitCode int

func (e exitCode) Error() string { return fmt.Sprintf("exit code %d", int(e)) }

func (s *Store) find(name string) (string, error) {
	for _, vm := range s.list() {
		if vm.ID == name || strings.EqualFold(vm.Name, name) {
			return vm.ID, nil
		}
	}
	return "", fmt.Errorf("no VM named %q", name)
}

func cli(s *Store, args []string) error {
	stdout := func(t string) { fmt.Print(t) }
	need := func(n int) (string, error) {
		if len(args) < n+1 {
			return "", errors.New("missing argument\n\n" + usage)
		}
		return s.find(args[1])
	}
	switch args[0] {
	case "--version":
		fmt.Println(version)
	case "--setup":
		return s.setup(func(done, total int64) {})
	case "--list":
		for _, vm := range s.list() {
			state := "stopped"
			if st, err := s.status(vm.ID); err == nil {
				state = st.State
			}
			fmt.Printf("%-26s %-9s %s\n", vm.ID, state, vm.Name)
		}
	case "--create":
		if len(args) < 2 {
			return errors.New(usage)
		}
		vm := s.defaults(args[1])
		if err := s.create(vm); err != nil {
			return err
		}
		fmt.Println(vm.ID)
	case "--run", "--run-headless":
		id, err := need(1)
		if err != nil {
			return err
		}
		return runVM(s, id, args[0] == "--run-headless")
	case "--shutdown":
		id, err := need(1)
		if err != nil {
			return err
		}
		return s.shutdownAndWait(id)
	case "--update":
		if len(args) == 2 && args[1] == "all" {
			var errs []error
			for _, vm := range s.list() {
				fmt.Printf("== %s\n", vm.Name)
				if err := s.updateVM(vm.ID, stdout); err != nil {
					errs = append(errs, fmt.Errorf("%s: %w", vm.Name, err))
				}
			}
			return errors.Join(errs...)
		}
		id, err := need(1)
		if err != nil {
			return err
		}
		return s.updateVM(id, stdout)
	case "--packages":
		id, err := need(1)
		if err != nil {
			return err
		}
		vm, err := s.load(id)
		if err != nil {
			return err
		}
		ids := slices.Clone(vm.Packages)
		for _, a := range args[2:] {
			name := strings.TrimLeft(a, "+-")
			ids = slices.DeleteFunc(ids, func(x string) bool { return x == name })
			if !strings.HasPrefix(a, "-") {
				ids = append(ids, name)
			}
		}
		if len(args) > 2 {
			return s.setPackages(id, ids)
		}
		for _, p := range s.catalog() {
			mark := " "
			if slices.Contains(ids, p.ID) {
				mark = "+"
			}
			fmt.Printf("%s %-16s %s\n", mark, p.ID, p.Name)
		}
	case "--exec", "--root-exec":
		id, err := need(2)
		if err != nil {
			return err
		}
		user := "lxqt"
		if args[0] == "--root-exec" {
			user = "root"
		}
		raw, err := s.ctlCall(id, ctlRequest{"exec", map[string]any{"cmd": strings.Join(args[2:], " "), "user": user}}, 0, stdout)
		if err != nil {
			return err
		}
		var r reply
		json.Unmarshal(raw, &r)
		if r.RC != nil && *r.RC != 0 {
			return exitCode(*r.RC)
		}
	case "--status":
		id, err := need(1)
		if err != nil {
			return err
		}
		raw, err := s.ctlCall(id, ctlRequest{Op: "status"}, 5*time.Second, nil)
		fmt.Println(string(raw))
		return err
	case "--qmp":
		id, err := need(2)
		if err != nil {
			return err
		}
		a := map[string]any{"command": args[2]}
		if len(args) > 3 {
			var v any
			if err := json.Unmarshal([]byte(args[3]), &v); err != nil {
				return err
			}
			a["arguments"] = v
		}
		raw, err := s.ctlCall(id, ctlRequest{"qmp", a}, 20*time.Second, nil)
		fmt.Println(string(raw))
		return err
	default:
		return errors.New(usage)
	}
	return nil
}

// setup prepares the data folder and unpacks what this exe carries, if newer.
func (s *Store) setup(progress func(done, total int64)) error {
	if err := makePrivateDir(s.root); err != nil {
		return err
	}
	if !s.needsInstall() {
		return nil
	}
	return s.install(progress)
}

func (s *Store) qemuImg(args ...string) ([]byte, error) {
	m, err := s.manifest()
	if err != nil {
		return nil, err
	}
	cmd := exec.Command(filepath.Join(s.root, "runtime", m.Runtime, "bin", "qemu-img.exe"), args...)
	cmd.SysProcAttr = &syscall.SysProcAttr{CreationFlags: windows.CREATE_NO_WINDOW}
	var stderr strings.Builder
	cmd.Stderr = &stderr
	out, err := cmd.Output()
	if err != nil {
		return nil, fmt.Errorf("qemu-img %s: %s", args[0], strings.TrimSpace(stderr.String()))
	}
	return out, nil
}

// startSelf runs another copy of this program on its own.
func startSelf(args ...string) error {
	exe, err := os.Executable()
	if err != nil {
		return err
	}
	cmd := exec.Command(exe, args...)
	cmd.SysProcAttr = &syscall.SysProcAttr{CreationFlags: windows.CREATE_NEW_PROCESS_GROUP}
	if err := cmd.Start(); err != nil {
		return err
	}
	return cmd.Process.Release()
}

func (s *Store) status(id string) (*Status, error) {
	raw, err := s.ctlCall(id, ctlRequest{Op: "status"}, 3*time.Second, nil)
	if err != nil {
		return nil, err
	}
	st := &Status{}
	return st, json.Unmarshal(raw, st)
}

func (s *Store) start(id string, headless bool) error {
	flag := "--run"
	if headless {
		flag = "--run-headless"
	}
	return startSelf("--root", s.root, flag, id)
}

func (s *Store) stopped(id string) bool {
	unlock, err := s.lock(id)
	if err != nil {
		return false
	}
	unlock()
	return true
}

func (s *Store) shutdownAndWait(id string) error {
	if s.stopped(id) {
		return nil
	}
	if _, err := s.ctlCall(id, ctlRequest{Op: "shutdown"}, 20*time.Second, nil); err != nil {
		return err
	}
	for end := time.Now().Add(3 * time.Minute); time.Now().Before(end); time.Sleep(300 * time.Millisecond) {
		if s.stopped(id) {
			return nil
		}
	}
	return errors.New("the VM did not shut down within 3 minutes")
}

// updateVM updates one VM. A stopped VM is started without a window and shut
// down again; a new kernel is then in use the next time it starts.
func (s *Store) updateVM(id string, out func(string)) error {
	wasStopped := s.stopped(id)
	if wasStopped {
		if err := s.start(id, true); err != nil {
			return err
		}
	}
	ready := false
	for end := time.Now().Add(3 * time.Minute); time.Now().Before(end) && !ready; time.Sleep(500 * time.Millisecond) {
		st, err := s.status(id)
		ready = err == nil && st.Ready
	}
	if !ready {
		if wasStopped {
			s.shutdownAndWait(id)
		}
		return errors.New("the VM did not become ready")
	}
	_, err := s.ctlCall(id, ctlRequest{Op: "update"}, 0, out)
	if wasStopped {
		err = errors.Join(err, s.shutdownAndWait(id))
	}
	return err
}

// setPackages records the wanted packages; a running VM applies them at once,
// a stopped one the next time it starts.
func (s *Store) setPackages(id string, ids []string) error {
	known := s.catalog()
	for _, id := range ids {
		i := slices.IndexFunc(known, func(p Package) bool { return p.ID == id })
		if i < 0 {
			return fmt.Errorf("unknown package %q", id)
		}
		for _, c := range known[i].Conflicts {
			if slices.Contains(ids, c) {
				return fmt.Errorf("%s cannot be combined with another version of itself", known[i].Name)
			}
		}
	}
	if err := s.modify(id, func(v *VM) error { v.Packages = ids; return nil }); err != nil {
		return err
	}
	s.ctlCall(id, ctlRequest{Op: "reload"}, 5*time.Second, nil)
	return nil
}
