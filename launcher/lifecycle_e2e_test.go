package main

import (
	"encoding/json"
	"os"
	"os/exec"
	"strings"
	"testing"
	"time"
)

// Goes through the manager's own requests with a throwaway VM:
//
//	COMPACT_E2E_ROOT=<data folder> COMPACT_E2E_EXE=<launcher.exe>
func TestVMLifecycle(t *testing.T) {
	root, exe := os.Getenv("COMPACT_E2E_ROOT"), os.Getenv("COMPACT_E2E_EXE")
	if root == "" || exe == "" {
		t.Skip("COMPACT_E2E_ROOT and COMPACT_E2E_EXE are not set")
	}
	s := &Store{root: root}
	m := &manager{s: s, fixed: true, updating: map[string]string{}, results: map[string]string{}}
	try := func(method string, args map[string]any) (json.RawMessage, error) {
		raw, _ := json.Marshal(args)
		res, err := m.handle(method, raw)
		out, _ := json.Marshal(res)
		return out, err
	}
	do := func(method string, args map[string]any) json.RawMessage {
		t.Helper()
		out, err := try(method, args)
		if err != nil {
			t.Fatalf("%s: %v", method, err)
		}
		return out
	}
	id := func(raw json.RawMessage) string { var v VM; json.Unmarshal(raw, &v); return v.ID }
	run := func(vm string, cmds ...string) string {
		t.Helper()
		p := exec.Command(exe, "--root", root, "--run-headless", vm)
		if err := p.Start(); err != nil {
			t.Fatal(err)
		}
		for end := time.Now().Add(40 * time.Second); ; time.Sleep(200 * time.Millisecond) {
			if st, err := s.status(vm); err == nil && st.Ready {
				break
			}
			if time.Now().After(end) {
				p.Process.Kill()
				t.Fatal("not ready")
			}
		}
		var b strings.Builder
		for _, c := range cmds {
			if _, err := s.ctlCall(vm, ctlRequest{"exec", map[string]any{"cmd": c, "user": "root"}}, time.Minute, func(x string) { b.WriteString(x) }); err != nil {
				t.Error(err)
			}
		}
		if _, err := try("reset", map[string]any{"id": vm}); err == nil {
			t.Error("a running VM could be reset")
		}
		if err := s.shutdownAndWait(vm); err != nil {
			t.Fatal(err)
		}
		p.Wait()
		return b.String()
	}
	name := "Throwaway " + time.Now().Format("150405")
	vm := id(do("create", map[string]any{"name": name, "vm": map[string]any{"memoryMiB": 2048, "cpus": 2, "shareEnabled": false, "packages": defaultPackages()}}))
	made := []string{vm}
	defer func() {
		for _, v := range made {
			do("remove", map[string]any{"id": v})
			if _, err := os.Stat(s.vmDir(v)); err == nil {
				t.Error("files left after deleting ", v)
			}
		}
	}()
	if _, err := try("create", map[string]any{"name": name}); err == nil {
		t.Error("two VMs may not have the same name")
	}
	const show = "cat /root/mark 2>/dev/null || echo none; df -BG --output=size / | tail -1"
	run(vm, "echo one > /root/mark; sync")
	do("snapshotCreate", map[string]any{"id": vm, "name": "före ändring"})
	do("save", map[string]any{"id": vm, "vm": map[string]any{"diskGiB": 90}})
	if got := run(vm, show, "echo two > /root/mark; sync"); !strings.HasPrefix(got, "one") || !strings.Contains(got, "88G") && !strings.Contains(got, "89G") && !strings.Contains(got, "87G") {
		t.Errorf("after growing the disk: %q", got)
	}
	if _, err := try("save", map[string]any{"id": vm, "vm": map[string]any{"diskGiB": 20}}); err == nil {
		t.Error("a disk could be shrunk")
	}
	copied := id(do("duplicate", map[string]any{"id": vm, "name": name + " copy"}))
	made = append(made, copied)
	if got := run(copied, show, "echo copy > /root/mark"); !strings.HasPrefix(got, "two") {
		t.Errorf("copy: %q", got)
	}
	do("snapshotRestore", map[string]any{"id": vm, "name": "före ändring"})
	if got := run(vm, show); !strings.HasPrefix(got, "one") {
		t.Errorf("after going back: %q", got)
	}
	do("snapshotDelete", map[string]any{"id": vm, "name": "före ändring"})
	do("reset", map[string]any{"id": vm})
	if got := run(vm, show); !strings.HasPrefix(got, "none") {
		t.Errorf("after reset: %q", got)
	}
}
