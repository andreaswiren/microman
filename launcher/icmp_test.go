package main

import (
	"errors"
	"net/netip"
	"testing"
	"time"

	"gvisor.dev/gvisor/pkg/tcpip/header"
)

func TestProbesFollowThePolicy(t *testing.T) {
	n := &nat{lookup: func(netip.Addr) (route, error) { return route{}, errors.New("must not be asked") },
		log: func(string, ...any) {}, pings: make(chan struct{}, 1)}
	n.refused = map[string]time.Time{}
	for _, dst := range []string{"192.168.67.1", "10.0.0.1", "127.0.0.1", "169.254.169.254"} {
		p := icmpPacket(guestIP, []byte{icmpEcho, 0, 0, 0, 1, 2, 3, 4, 'h', 'i'})
		a := netip.MustParseAddr(dst).As4()
		copy(p[16:], a[:])
		var got []byte
		n.onProbe(header.IPv4(p), func(b []byte) { got = b })
		if len(got) < 28 || got[20] != icmpUnreachable || len(n.pings) != 0 {
			t.Errorf("%s: %x", dst, got)
		}
		if onesComplement(got[:20]) != 0 || onesComplement(got[20:]) != 0 {
			t.Error("bad checksum")
		}
	}
}
