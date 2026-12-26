package main

import (
	"net/netip"
	"syscall"
	"unsafe"

	"golang.org/x/sys/windows"
)

var procGetBestRoute2 = windows.NewLazySystemDLL("iphlpapi.dll").NewProc("GetBestRoute2")

func windowsRoute(ip netip.Addr) (route, error) {
	var dst, src windows.RawSockaddrInet6 // same size as SOCKADDR_INET
	d4 := (*windows.RawSockaddrInet4)(unsafe.Pointer(&dst))
	d4.Family = windows.AF_INET
	d4.Addr = ip.As4()
	var row windows.MibIpForwardRow2
	if r, _, _ := procGetBestRoute2.Call(0, 0, 0, uintptr(unsafe.Pointer(&dst)), 0,
		uintptr(unsafe.Pointer(&row)), uintptr(unsafe.Pointer(&src))); r != 0 {
		return route{}, syscall.Errno(r)
	}
	return route{prefixLen: int(row.DestinationPrefix.PrefixLength), ifIndex: row.InterfaceIndex, loopback: row.Loopback != 0}, nil
}

// bindToInterface makes Windows send the connection out through the interface
// the policy looked at, even if the routing table changes in between.
func bindToInterface(c syscall.RawConn, ifIndex uint32) error {
	const ipUnicastIf = 31
	var err error
	v := int(ifIndex>>24 | ifIndex>>8&0xff00 | ifIndex<<8&0xff0000 | ifIndex<<24) // network byte order
	if cerr := c.Control(func(fd uintptr) {
		err = windows.SetsockoptInt(windows.Handle(fd), windows.IPPROTO_IP, ipUnicastIf, int(int32(v)))
	}); cerr != nil {
		return cerr
	}
	return err
}
