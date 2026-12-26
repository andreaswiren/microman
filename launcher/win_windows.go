package main

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"unsafe"

	"golang.org/x/sys/windows"
)

var (
	user32   = windows.NewLazySystemDLL("user32.dll")
	kernel32 = windows.NewLazySystemDLL("kernel32.dll")
	shell32  = windows.NewLazySystemDLL("shell32.dll")

	procSendMessage          = user32.NewProc("SendMessageW")
	procSendMessageTimeout   = user32.NewProc("SendMessageTimeoutW")
	procPostMessage          = user32.NewProc("PostMessageW")
	procDefWindowProc        = user32.NewProc("DefWindowProcW")
	procRegisterClassEx      = user32.NewProc("RegisterClassExW")
	procCreateWindowEx       = user32.NewProc("CreateWindowExW")
	procGetMessage           = user32.NewProc("GetMessageW")
	procDispatchMessage      = user32.NewProc("DispatchMessageW")
	procTranslateMessage     = user32.NewProc("TranslateMessage")
	procPostQuitMessage      = user32.NewProc("PostQuitMessage")
	procSetTimer             = user32.NewProc("SetTimer")
	procGetForegroundWindow  = user32.NewProc("GetForegroundWindow")
	procSetForegroundWindow  = user32.NewProc("SetForegroundWindow")
	procShowWindow           = user32.NewProc("ShowWindow")
	procIsIconic             = user32.NewProc("IsIconic")
	procIsWindowVisible      = user32.NewProc("IsWindowVisible")
	procGetWindowThreadPID   = user32.NewProc("GetWindowThreadProcessId")
	procEnumWindows          = user32.NewProc("EnumWindows")
	procGetWindowText        = user32.NewProc("GetWindowTextW")
	procSetWindowText        = user32.NewProc("SetWindowTextW")
	procLoadIcon             = user32.NewProc("LoadIconW")
	procCreatePopupMenu      = user32.NewProc("CreatePopupMenu")
	procAppendMenu           = user32.NewProc("AppendMenuW")
	procTrackPopupMenu       = user32.NewProc("TrackPopupMenu")
	procDestroyMenu          = user32.NewProc("DestroyMenu")
	procGetCursorPos         = user32.NewProc("GetCursorPos")
	procSetWindowsHookEx     = user32.NewProc("SetWindowsHookExW")
	procCallNextHookEx       = user32.NewProc("CallNextHookEx")
	procWindowFromPoint      = user32.NewProc("WindowFromPoint")
	procGetAncestor          = user32.NewProc("GetAncestor")
	procGetKeyboardLayout    = user32.NewProc("GetKeyboardLayout")
	procRegisterWindowMsg    = user32.NewProc("RegisterWindowMessageW")
	procGlobalMemoryStatusEx = kernel32.NewProc("GlobalMemoryStatusEx")
	procShellNotifyIcon      = shell32.NewProc("Shell_NotifyIconW")
)

func u16(s string) *uint16 {
	p, err := windows.UTF16PtrFromString(s)
	if err != nil {
		p, _ = windows.UTF16PtrFromString(strings.ReplaceAll(s, "\x00", ""))
	}
	return p
}

func ptr[T any](p *T) uintptr { return uintptr(unsafe.Pointer(p)) }

func messageBox(owner uintptr, text string, flags uint32) int32 {
	r, _ := windows.MessageBox(windows.HWND(owner), u16(text), u16(appName), flags|windows.MB_SETFOREGROUND)
	return r
}

func totalMemoryMiB() uint64 {
	var m struct {
		Length, Load                                                       uint32
		TotalPhys, AvailPhys, TotalPage, AvailPage, TotalV, AvailV, AvailE uint64
	}
	m.Length = uint32(unsafe.Sizeof(m))
	procGlobalMemoryStatusEx.Call(ptr(&m))
	return m.TotalPhys >> 20
}

func freeBytes(dir string) uint64 {
	var free uint64
	windows.GetDiskFreeSpaceEx(u16(dir), &free, nil, nil)
	return free
}

// lock marks a VM as in use. It is held by the process that runs the VM and
// briefly for disk operations. Windows drops it when the process ends.
func (s *Store) lock(id string) (func(), error) {
	if err := os.MkdirAll(s.runDir(id), 0o700); err != nil {
		return nil, err
	}
	h, err := windows.CreateFile(u16(filepath.Join(s.runDir(id), "lock")), windows.GENERIC_READ|windows.GENERIC_WRITE,
		0, nil, windows.OPEN_ALWAYS, windows.FILE_ATTRIBUTE_NORMAL, 0)
	if err != nil {
		return nil, fmt.Errorf("the VM is running or busy: %w", err)
	}
	return func() { windows.CloseHandle(h) }, nil
}

// modify changes a VM's settings file safely against the other processes.
func (s *Store) modify(id string, change func(*VM) error) error {
	name := strings.NewReplacer(`\`, "/", ":", "").Replace(strings.ToLower(s.vmDir(id)))
	h, err := windows.CreateMutex(nil, false, u16(`Local\CompactLXQt/`+name))
	if h == 0 {
		return err
	}
	defer windows.CloseHandle(h)
	windows.WaitForSingleObject(h, 10000)
	defer windows.ReleaseMutex(h)
	vm, err := s.load(id)
	if err != nil {
		return err
	}
	if err := change(vm); err != nil {
		return err
	}
	return s.save(vm)
}

// makePrivateDir creates a folder that only this user, SYSTEM and
// administrators can open, wherever it is placed.
func makePrivateDir(dir string) error {
	if _, err := os.Stat(dir); err == nil {
		return nil
	}
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return err
	}
	user, err := windows.GetCurrentProcessToken().GetTokenUser()
	if err != nil {
		return err
	}
	sd, err := windows.SecurityDescriptorFromString("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;" + user.User.Sid.String() + ")")
	if err != nil {
		return err
	}
	dacl, _, err := sd.DACL()
	if err != nil {
		return err
	}
	return windows.SetNamedSecurityInfo(dir, windows.SE_FILE_OBJECT,
		windows.DACL_SECURITY_INFORMATION|windows.PROTECTED_DACL_SECURITY_INFORMATION, nil, nil, dacl, nil)
}

// hypervisorPresent asks the API QEMU will use, not the feature list: with
// Memory Integrity on, the hypervisor runs even without the optional feature.
func hypervisorPresent() bool {
	dll := windows.NewLazySystemDLL("WinHvPlatform.dll")
	if dll.Load() != nil {
		return false
	}
	var present, written uint32
	r, _, _ := dll.NewProc("WHvGetCapability").Call(0, ptr(&present), 4, ptr(&written))
	return r == 0 && present != 0
}

// enableHypervisor turns on Windows Hypervisor Platform after a UAC prompt.
func enableHypervisor() error {
	sys, _ := windows.GetSystemDirectory()
	return windows.ShellExecute(0, u16("runas"), u16(filepath.Join(sys, "dism.exe")),
		u16("/online /enable-feature /featurename:HypervisorPlatform /all /norestart"), nil, windows.SW_SHOWNORMAL)
}

func openInExplorer(path string) error {
	dir, _ := windows.GetWindowsDirectory()
	return windows.ShellExecute(0, u16("open"), u16(filepath.Join(dir, "explorer.exe")), u16(`"`+path+`"`), nil, windows.SW_SHOWNORMAL)
}

func windowPID(hwnd uintptr) uint32 {
	var pid uint32
	procGetWindowThreadPID.Call(hwnd, ptr(&pid))
	return pid
}

var enumCallback = syscall.NewCallback(func(hwnd, l uintptr) uintptr {
	q := *(**windowQuery)(unsafe.Pointer(&l))
	if v, _, _ := procIsWindowVisible.Call(hwnd); v != 0 && windowPID(hwnd) == q.pid {
		q.found = hwnd
		return 0
	}
	return 1
})

type windowQuery struct {
	pid   uint32
	found uintptr
}

func mainWindowOf(pid uint32) uintptr {
	q := &windowQuery{pid: pid}
	procEnumWindows.Call(enumCallback, ptr(q))
	return q.found
}

func windowTitle(hwnd uintptr) string {
	var b [256]uint16
	procGetWindowText.Call(hwnd, ptr(&b[0]), uintptr(len(b)))
	return windows.UTF16ToString(b[:])
}

func focusWindow(hwnd uintptr) {
	if i, _, _ := procIsIconic.Call(hwnd); i != 0 {
		procShowWindow.Call(hwnd, 9) // SW_RESTORE
	}
	procSetForegroundWindow.Call(hwnd)
}

// windowsLayout maps the layout Windows uses now to one of the guest's two.
func windowsLayout() string {
	fg, _, _ := procGetForegroundWindow.Call()
	tid, _, _ := procGetWindowThreadPID.Call(fg, 0)
	hkl, _, _ := procGetKeyboardLayout.Call(tid)
	if hkl == 0 {
		hkl, _, _ = procGetKeyboardLayout.Call(0)
	}
	switch hkl >> 16 & 0x3ff { // primary language of the layout itself
	case 0x09:
		return "us"
	}
	return "se"
}

func appIcon() uintptr {
	icon, _, _ := procLoadIcon.Call(moduleHandle(), 1)
	if icon == 0 {
		icon, _, _ = procLoadIcon.Call(0, 32512)
	}
	return icon
}

func moduleHandle() uintptr {
	var h windows.Handle
	windows.GetModuleHandleEx(0, nil, &h)
	return uintptr(h)
}

// newJob limits what QEMU could do if a guest ever broke out of it: no child
// processes and no access to the Windows clipboard.
func newJob() (windows.Handle, error) {
	job, err := windows.CreateJobObject(nil, nil)
	if err != nil {
		return 0, err
	}
	limits := windows.JOBOBJECT_BASIC_LIMIT_INFORMATION{LimitFlags: windows.JOB_OBJECT_LIMIT_ACTIVE_PROCESS, ActiveProcessLimit: 1}
	_, e1 := windows.SetInformationJobObject(job, windows.JobObjectBasicLimitInformation, ptr(&limits), uint32(unsafe.Sizeof(limits)))
	ui := windows.JOBOBJECT_BASIC_UI_RESTRICTIONS{UIRestrictionsClass: windows.JOB_OBJECT_UILIMIT_READCLIPBOARD | windows.JOB_OBJECT_UILIMIT_WRITECLIPBOARD |
		windows.JOB_OBJECT_UILIMIT_EXITWINDOWS | windows.JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS | windows.JOB_OBJECT_UILIMIT_DESKTOP}
	_, e2 := windows.SetInformationJobObject(job, windows.JobObjectBasicUIRestrictions, ptr(&ui), uint32(unsafe.Sizeof(ui)))
	return job, errors.Join(e1, e2)
}

// inheritableSelf returns a handle QEMU can use to notice that the launcher
// is gone; the runtime then shuts the guest down cleanly.
func inheritableSelf() (windows.Handle, error) {
	var h windows.Handle
	me := windows.CurrentProcess()
	err := windows.DuplicateHandle(me, me, me, &h, windows.SYNCHRONIZE, true, 0)
	return h, err
}
