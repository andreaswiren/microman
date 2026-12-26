package main

import (
	"fmt"
	"net/netip"
)

// The network policy, in one place. A VM may only talk to addresses that are
//   - public IPv4, and
//   - reached through this PC's default route (the gateway).
// Everything else is refused here, outside the VM, so nothing that runs in the
// guest, root included, can change it.

// blockedNets are never reachable, whatever the routing table says.
var blockedNets = func() (out []netip.Prefix) {
	for _, s := range []string{
		"0.0.0.0/8",       // this network
		"10.0.0.0/8",      // RFC1918
		"100.64.0.0/10",   // carrier NAT, Tailscale, NetBird
		"127.0.0.0/8",     // this PC
		"169.254.0.0/16",  // link-local, cloud metadata
		"172.16.0.0/12",   // RFC1918 (also WSL and Docker)
		"192.0.0.0/24",    // protocol assignments
		"192.0.2.0/24",    // documentation
		"192.88.99.0/24",  // 6to4 relays
		"192.168.0.0/16",  // RFC1918
		"198.18.0.0/15",   // benchmarking
		"198.51.100.0/24", // documentation
		"203.0.113.0/24",  // documentation
		"224.0.0.0/4",     // multicast
		"240.0.0.0/4",     // reserved, broadcast
	} {
		out = append(out, netip.MustParsePrefix(s))
	}
	return out
}()

// route is what the operating system would do with a packet.
type route struct {
	prefixLen int    // length of the matching route's prefix
	ifIndex   uint32 // interface it leaves through
	loopback  bool
}

type routeLookup func(netip.Addr) (route, error)

// checkDestination returns the interface the connection must use, or why the
// destination is refused. It fails closed.
func checkDestination(ip netip.Addr, lookup routeLookup) (uint32, error) {
	if !ip.Is4() { // also refuses ::ffff:a.b.c.d
		return 0, fmt.Errorf("%s: only IPv4 is carried", ip)
	}
	for _, n := range blockedNets {
		if n.Contains(ip) {
			return 0, fmt.Errorf("%s is in %s, a local range", ip, n)
		}
	}
	r, err := lookup(ip)
	if err != nil {
		return 0, fmt.Errorf("%s: no route: %w", ip, err)
	}
	// Some networks use public addresses on the LAN, and VPNs add routes to
	// company networks. Both show up as routes more specific than the default.
	// /1 is allowed because full-tunnel VPNs split the default route in two.
	if r.loopback || r.prefixLen > 1 {
		return 0, fmt.Errorf("%s is not reached through the default gateway (/%d route)", ip, r.prefixLen)
	}
	return r.ifIndex, nil
}
