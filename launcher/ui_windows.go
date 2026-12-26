package main

import (
	"fmt"
	"runtime"
	"sync/atomic"
	"syscall"
	"time"
	"unsafe"

	"golang.org/x/sys/windows"
)

// The runner's user interface: a tray icon, the clipboard, and a guard on the
// VM window's close button, so a click cannot cut a running system's power.

const (
	wmDestroy, wmClose, wmQueryEndSession, wmEndSession = 0x0002, 0x0010, 0x0011, 0x0016
	wmTimer, wmCommand, wmNCHitTest, wmSetIcon          = 0x0113, 0x0111, 0x0084, 0x0080
	wmLButtonDown, wmLButtonUp, wmRButtonUp             = 0x0201, 0x0202, 0x0205
	wmTray                                              = 0x8001
	htClose                                             = 20

	menuShow, menuShare, menuIn, menuOut, menuUpdate, menuManager, menuOff, menuKill, menuContinue = 1, 2, 3, 4, 5, 6, 7, 8, 9
)

type wndClassEx struct {
	Size, Style                        uint32
	WndProc                            uintptr
	ClsExtra, WndExtra                 int32
	Instance, Icon, Cursor, Background uintptr
	MenuName, ClassName                *uint16
	IconSm                             uintptr
}

type point struct{ X, Y int32 }

type message struct {
	Hwnd           uintptr
	Message        uint32
	WParam, LParam uintptr
	Time           uint32
	Pt             point
	_              uint32
}

type notifyIconData struct {
	Size             uint32
	Hwnd             uintptr
	ID, Flags        uint32
	CallbackMessage  uint32
	Icon             uintptr
	Tip              [128]uint16
	State, StateMask uint32
	Info             [256]uint16
	Version          uint32
	InfoTitle        [64]uint16
	InfoFlags        uint32
	GUID             windows.GUID
	BalloonIcon      uintptr
}

type ui struct {
	r         *Runner
	hwnd      uintptr
	icon      notifyIconData
	qemuWnd   uintptr
	iconSet   uintptr
	clipSeq   uint32
	taskbar   uint32
	lastError string
}

var (
	theUI     atomic.Pointer[ui]
	uiDone    = make(chan struct{})
	lastFocus atomic.Int64 // when the VM window was last in front, Unix ms
	quitBox   atomic.Bool
)

// recentlyFocused: the VM may only set the Windows clipboard while its window
// is in front, or just after, for the copy that was made right before leaving.
func recentlyFocused() bool { return time.Now().UnixMilli()-lastFocus.Load() < 3000 }

func (r *Runner) runUI() {
	runtime.LockOSThread()
	defer close(uiDone)
	u := &ui{r: r}
	class := wndClassEx{WndProc: syscall.NewCallback(u.proc), Instance: moduleHandle(), ClassName: u16("CompactLXQtRunner")}
	class.Size = uint32(unsafe.Sizeof(class))
	procRegisterClassEx.Call(ptr(&class))
	u.hwnd, _, _ = procCreateWindowEx.Call(0, ptr(class.ClassName), ptr(u16(appName)), 0, 0, 0, 0, 0, 0, 0, class.Instance, 0)
	if u.hwnd == 0 {
		logf("no tray window")
		return
	}
	tb, _, _ := procRegisterWindowMsg.Call(ptr(u16("TaskbarCreated")))
	u.taskbar = uint32(tb)
	u.icon = notifyIconData{Hwnd: u.hwnd, ID: 1, Flags: 1 | 2 | 4, CallbackMessage: wmTray, Icon: appIcon()}
	u.icon.Size = uint32(unsafe.Sizeof(u.icon))
	copy(u.icon.Tip[:127], windows.StringToUTF16(r.vm.Name+" - "+appName))
	procShellNotifyIcon.Call(0, ptr(&u.icon))
	defer procShellNotifyIcon.Call(2, ptr(&u.icon))
	theUI.Store(u)
	go guardCloseButton(r)
	procSetTimer.Call(u.hwnd, 1, 200, 0)
	var m message
	for {
		if ok, _, _ := procGetMessage.Call(ptr(&m), 0, 0, 0); int32(ok) <= 0 {
			return
		}
		procTranslateMessage.Call(ptr(&m))
		procDispatchMessage.Call(ptr(&m))
	}
}

func closeUI() {
	if u := theUI.Load(); u != nil {
		procPostMessage.Call(u.hwnd, wmClose, 0, 0)
		select {
		case <-uiDone:
		case <-time.After(3 * time.Second):
		}
	}
}

func (u *ui) proc(hwnd, msg, w, l uintptr) uintptr {
	switch uint32(msg) {
	case wmTimer:
		u.tick()
		return 0
	case wmTray:
		switch uint32(l) {
		case wmLButtonUp:
			u.command(menuShow)
		case wmRButtonUp:
			u.menu()
		}
		return 0
	case wmQueryEndSession:
		user32.NewProc("ShutdownBlockReasonCreate").Call(hwnd, ptr(u16("Shutting down "+u.r.vm.Name)))
		return 1
	case wmEndSession:
		if w != 0 {
			u.r.shutdown()
			for end := time.Now().Add(60 * time.Second); time.Now().Before(end) && u.r.running(); {
				time.Sleep(100 * time.Millisecond)
			}
		}
		user32.NewProc("ShutdownBlockReasonDestroy").Call(hwnd)
		return 0
	case wmDestroy:
		procPostQuitMessage.Call(0)
		return 0
	case u.taskbar: // Explorer restarted
		if u.taskbar != 0 {
			procShellNotifyIcon.Call(0, ptr(&u.icon))
		}
		return 0
	}
	r, _, _ := procDefWindowProc.Call(hwnd, msg, w, l)
	return r
}

func (r *Runner) running() bool { r.mu.Lock(); defer r.mu.Unlock(); return r.pid != 0 }

func (u *ui) tick() {
	r := u.r
	r.mu.Lock()
	pid, state, lastErr := r.pid, r.state, r.lastErr
	r.mu.Unlock()
	if lastErr != u.lastError {
		u.lastError = lastErr
		if lastErr != "" {
			u.balloon(lastErr)
		}
	}
	if pid == 0 {
		u.qemuWnd = 0
		return
	}
	if u.qemuWnd == 0 || windowPID(u.qemuWnd) != pid {
		u.qemuWnd = mainWindowOf(pid)
	}
	if u.qemuWnd != 0 {
		title := r.vm.Name + " - " + appName
		if state == "stopping" {
			title += " (shutting down)"
		}
		if windowTitle(u.qemuWnd) != title {
			procSetWindowText.Call(u.qemuWnd, ptr(u16(title)))
		}
		if u.iconSet != u.qemuWnd {
			u.iconSet = u.qemuWnd
			procPostMessage.Call(u.qemuWnd, wmSetIcon, 0, u.icon.Icon)
			procPostMessage.Call(u.qemuWnd, wmSetIcon, 1, u.icon.Icon)
		}
	}
	fg, _, _ := procGetForegroundWindow.Call()
	focused := fg != 0 && windowPID(fg) == pid
	if focused {
		lastFocus.Store(time.Now().UnixMilli())
	}
	select {
	case item := <-r.bridge.receive:
		if err := writeClipboard(u.hwnd, item); err != nil {
			logf("clipboard: %v", err)
		}
		u.clipSeq = clipboardSequence()
	default:
	}
	// Windows -> VM only when the user goes to the VM, so passwords and
	// other things copied for Windows programs do not stream into it.
	if in, _ := r.bridge.directions(); in && focused {
		if seq := clipboardSequence(); seq != u.clipSeq {
			item, err := readClipboard(u.hwnd)
			if err != nil {
				return // another program has it open; try again next tick
			}
			u.clipSeq = seq
			if item != nil {
				go u.sendClipboard(item)
			}
		}
	}
}

func (u *ui) sendClipboard(read func() (clipItem, error)) {
	item, err := read()
	if err == nil && item.kind == "files" {
		_, err = treeSize(item.files)
	}
	if err == nil && (item.kind == "text" && len(item.data) > maxText || item.kind == "image" && len(item.data) > maxImage) {
		err = fmt.Errorf("the copied %s is too large; use the shared folder instead", item.kind)
	}
	if err != nil {
		u.r.setError("Clipboard: " + err.Error())
		return
	}
	u.r.bridge.send(item)
}

func (u *ui) balloon(text string) {
	d := u.icon
	d.Flags |= 0x10
	copy(d.Info[:255], windows.StringToUTF16(text))
	copy(d.InfoTitle[:63], windows.StringToUTF16(u.r.vm.Name))
	d.InfoFlags = 2
	procShellNotifyIcon.Call(1, ptr(&d))
}

func (u *ui) menu() {
	m, _, _ := procCreatePopupMenu.Call()
	defer procDestroyMenu.Call(m)
	u.r.bridge.mu.Lock()
	in, out := u.r.bridge.in, u.r.bridge.out
	u.r.bridge.mu.Unlock()
	add := func(id uintptr, text string, flags uintptr) { procAppendMenu.Call(m, flags, id, ptr(u16(text))) }
	check := func(b bool) uintptr {
		if b {
			return 8
		}
		return 0
	}
	const sep = 0x800
	add(menuShow, "Show "+u.r.vm.Name, 0)
	if u.r.vm.ShareEnabled {
		add(menuShare, "Open shared folder", 0)
	}
	add(0, "", sep)
	add(menuIn, "Clipboard: Windows to VM", check(in))
	add(menuOut, "Clipboard: VM to Windows", check(out))
	add(0, "", sep)
	add(menuUpdate, "Update now", 0)
	add(menuManager, "PAW manager...", 0)
	add(0, "", sep)
	if u.lastError != "" {
		add(menuContinue, "Continue after a problem", 0)
	}
	add(menuOff, "Shut down", 0)
	add(menuKill, "Turn off without shutting down...", 0)
	var p point
	procGetCursorPos.Call(ptr(&p))
	procSetForegroundWindow.Call(u.hwnd)
	id, _, _ := procTrackPopupMenu.Call(m, 0x100|0x2, uintptr(p.X), uintptr(p.Y), 0, u.hwnd, 0)
	u.command(int(id))
}

func (u *ui) command(id int) {
	r := u.r
	switch id {
	case menuShow:
		if u.qemuWnd != 0 {
			focusWindow(u.qemuWnd)
		}
	case menuShare:
		openInExplorer(r.vm.SharePath)
	case menuIn, menuOut:
		r.store.modify(r.vm.ID, func(v *VM) error {
			if id == menuIn {
				v.ClipboardIn = !v.ClipboardIn
			} else {
				v.ClipboardOut = !v.ClipboardOut
			}
			go r.bridge.configure(v)
			return nil
		})
	case menuUpdate:
		go r.update(nil)
	case menuManager:
		startSelf("--root", r.store.root)
	case menuContinue:
		r.setError("")
		go r.command("cont", nil)
	case menuOff:
		go r.shutdown()
	case menuKill:
		go func() {
			if messageBox(0, "Turn off "+r.vm.Name+" without shutting it down?\n\nThis is like pulling the plug. Unsaved work in the VM is lost.", windows.MB_YESNO|windows.MB_ICONWARNING|windows.MB_DEFBUTTON2) == 6 {
				r.mu.Lock()
				r.stopping = true
				r.mu.Unlock()
				r.command("quit", nil)
			}
		}()
	}
}

// guardCloseButton watches for clicks on the X of the VM window. It has its
// own thread because a slow low-level hook would make the mouse lag.
func guardCloseButton(r *Runner) {
	runtime.LockOSThread()
	var hook uintptr
	callback := syscall.NewCallback(func(code, w, l uintptr) uintptr {
		if int32(code) >= 0 && w == wmLButtonDown {
			pt := *(*point)(*(*unsafe.Pointer)(unsafe.Pointer(&l)))
			hwnd, _, _ := procWindowFromPoint.Call(uintptr(uint64(uint32(pt.Y))<<32 | uint64(uint32(pt.X))))
			r.mu.Lock()
			pid := r.pid
			r.mu.Unlock()
			if hwnd != 0 && pid != 0 && windowPID(hwnd) == pid {
				var hit uintptr
				procSendMessageTimeout.Call(hwnd, wmNCHitTest, 0, uintptr(uint32(pt.X)&0xffff|uint32(pt.Y)<<16), 2, 100, ptr(&hit))
				if hit == htClose {
					go confirmShutdown(r, hwnd)
					return 1
				}
			}
		}
		n, _, _ := procCallNextHookEx.Call(hook, code, w, l)
		return n
	})
	hook, _, _ = procSetWindowsHookEx.Call(14, callback, moduleHandle(), 0)
	var m message
	for {
		if ok, _, _ := procGetMessage.Call(ptr(&m), 0, 0, 0); int32(ok) <= 0 {
			return
		}
	}
}

func confirmShutdown(r *Runner, hwnd uintptr) {
	if quitBox.Swap(true) {
		return
	}
	defer quitBox.Store(false)
	r.mu.Lock()
	task := r.task
	r.mu.Unlock()
	text := "Shut down " + r.vm.Name + "?\n\nEverything saved in the VM is kept."
	if task != "" {
		text += "\n\nIt is busy: " + task + "."
	}
	if messageBox(hwnd, text, windows.MB_YESNO|windows.MB_ICONQUESTION) == 6 {
		if err := r.shutdown(); err != nil {
			messageBox(hwnd, err.Error(), windows.MB_ICONERROR)
		}
	}
}
