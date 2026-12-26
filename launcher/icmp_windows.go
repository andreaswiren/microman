package main

import (
	"encoding/binary"
	"net/netip"
	"runtime"
	"unsafe"

	"golang.org/x/sys/windows"
	"gvisor.dev/gvisor/pkg/tcpip/header"
)

// Ping and traceroute for the VM. Windows lets ordinary users send echo
// requests through IcmpSendEcho2Ex, so each request from the guest becomes one
// such call, after the same policy check as every connection. tracepath and
// traceroute send UDP with a small TTL instead; the path is then probed with
// an echo request of that TTL and the answer is translated back.
//
// Routers with a local address, normally the first hop on the LAN, are not
// shown to the guest.

const (
	maxPings = 128

	icmpEchoReply, icmpUnreachable, icmpEcho, icmpTimeExceeded = 0, 3, 8, 11

	ipSuccess, ipNetUnreachable, ipHostUnreachable, ipTooBig, ipTTLExpired = 0, 11002, 11003, 11009, 11013
)

var (
	iphlpapi            = windows.NewLazySystemDLL("iphlpapi.dll")
	procIcmpCreateFile  = iphlpapi.NewProc("IcmpCreateFile")
	procIcmpCloseHandle = iphlpapi.NewProc("IcmpCloseHandle")
	procIcmpSendEcho2Ex = iphlpapi.NewProc("IcmpSendEcho2Ex")
)

type ipOptions struct {
	TTL, TOS, Flags, Size uint8
	Data                  uintptr
}

type echoResult struct {
	Address, Status, RTT uint32
	DataSize, _          uint16
	Data                 uintptr
	Options              ipOptions
}

// sendEcho waits for the answer. status is an IP_STATUS code.
func sendEcho(dst netip.Addr, ttl, tos uint8, dontFragment bool, data []byte) (from netip.Addr, status uint32, ok bool) {
	h, _, _ := procIcmpCreateFile.Call()
	if h == 0 || h == ^uintptr(0) {
		return
	}
	defer procIcmpCloseHandle.Call(h)
	o := ipOptions{TTL: ttl, TOS: tos}
	if dontFragment {
		o.Flags = 2
	}
	a := dst.As4()
	payload := append(append([]byte(nil), data...), 0) // never empty
	buf := make([]echoResult, 2+(len(data)+64)/int(unsafe.Sizeof(echoResult{})))
	n, _, _ := procIcmpSendEcho2Ex.Call(h, 0, 0, 0, 0, uintptr(*(*uint32)(unsafe.Pointer(&a))),
		uintptr(unsafe.Pointer(&payload[0])), uintptr(len(data)), uintptr(unsafe.Pointer(&o)),
		uintptr(unsafe.Pointer(&buf[0])), uintptr(len(buf))*unsafe.Sizeof(buf[0]), 4000)
	runtime.KeepAlive(payload)
	if n == 0 {
		return
	}
	return netip.AddrFrom4(*(*[4]byte)(unsafe.Pointer(&buf[0].Address))), buf[0].Status, true
}

func isTraceProbe(ip header.IPv4) bool {
	if ip.TransportProtocol() != header.UDPProtocolNumber || ip.TTL() > 32 || len(ip.Payload()) < 8 {
		return false
	}
	return binary.BigEndian.Uint16(ip.Payload()[2:]) >= 33434
}

// onProbe answers an echo request or a traceroute packet to a remote address.
func (n *nat) onProbe(ip header.IPv4, reply func([]byte)) {
	dst, echo := ip.DestinationAddress(), ip.TransportProtocol() == header.ICMPv4ProtocolNumber
	body := append([]byte(nil), ip.Payload()...)
	if ip.More() || ip.FragmentOffset() != 0 || len(body) < 8 || echo && (body[0] != icmpEcho || body[1] != 0) {
		return
	}
	// What an ICMP error quotes: the IP header and the first 8 bytes after it.
	quoted := append([]byte(nil), ip[:int(ip.HeaderLength())+8]...)
	fail := func(from netip.Addr, kind, code byte) {
		m := make([]byte, 8, 8+len(quoted))
		m[0], m[1] = kind, code
		reply(icmpPacket(from, append(m, quoted...)))
	}
	if _, err := checkDestination(dst, n.lookup); err != nil {
		n.refuse("icmp", dst.String(), err)
		fail(gatewayIP, icmpUnreachable, 13)
		return
	}
	ttl, tos, df := ip.TTL(), ip[1], ip.Flags()&header.IPv4FlagDontFragment != 0
	if ttl <= 1 {
		fail(gatewayIP, icmpTimeExceeded, 0)
		return
	}
	select {
	case n.pings <- struct{}{}:
	default:
		return
	}
	go func() {
		defer func() { <-n.pings }()
		from, status, ok := sendEcho(dst, ttl-1, tos, df, body[8:])
		if !ok {
			return
		}
		if status == ipSuccess && from == dst {
			if echo {
				body[0], body[2], body[3] = icmpEchoReply, 0, 0
				reply(icmpPacket(dst, body))
			} else {
				fail(dst, icmpUnreachable, 3) // how a trace knows it has arrived
			}
			return
		}
		if _, err := checkDestination(from, n.lookup); err != nil {
			return
		}
		switch status {
		case ipTTLExpired:
			fail(from, icmpTimeExceeded, 0)
		case ipNetUnreachable:
			fail(from, icmpUnreachable, 0)
		case ipHostUnreachable:
			fail(from, icmpUnreachable, 1)
		}
	}()
}

// icmpPacket wraps an ICMP message in an IPv4 packet for the guest.
func icmpPacket(from netip.Addr, message []byte) []byte {
	binary.BigEndian.PutUint16(message[2:], 0)
	binary.BigEndian.PutUint16(message[2:], onesComplement(message))
	p := make([]byte, 20, 20+len(message))
	src, dst := from.As4(), guestIP.As4()
	p[0], p[8], p[9] = 0x45, 64, 1
	binary.BigEndian.PutUint16(p[2:], uint16(20+len(message)))
	copy(p[12:], src[:])
	copy(p[16:], dst[:])
	binary.BigEndian.PutUint16(p[10:], onesComplement(p))
	return append(p, message...)
}

func onesComplement(b []byte) uint16 {
	var sum uint32
	for i := 0; i+1 < len(b); i += 2 {
		sum += uint32(binary.BigEndian.Uint16(b[i:]))
	}
	if len(b)%2 == 1 {
		sum += uint32(b[len(b)-1]) << 8
	}
	for sum > 0xffff {
		sum = sum>>16 + sum&0xffff
	}
	return ^uint16(sum)
}
