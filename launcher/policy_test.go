package main

import (
	"errors"
	"net/netip"
	"testing"
)

func viaDefault(netip.Addr) (route, error) { return route{prefixLen: 0, ifIndex: 7}, nil }

func TestLocalRangesAreRefusedWhateverTheRoute(t *testing.T) {
	for _, s := range []string{
		"10.0.0.1", "10.77.77.1", "10.255.255.255", "172.16.0.1", "172.31.255.254", "192.168.0.1", "192.168.67.1",
		"127.0.0.1", "169.254.169.254", "100.64.0.1", "100.100.119.241", "0.0.0.0", "224.0.0.251", "239.255.255.250",
		"255.255.255.255", "198.18.0.1",
		"::1", "fe80::1", "fd00::1", "2a07:1c82:1a8:1843::1", "2606:4700:4700::1111", "::ffff:192.168.1.1", "::ffff:1.1.1.1",
	} {
		if _, err := checkDestination(netip.MustParseAddr(s), viaDefault); err == nil {
			t.Errorf("%s was allowed", s)
		}
	}
}

func TestPublicThroughGatewayIsAllowed(t *testing.T) {
	for _, s := range []string{"1.1.1.1", "9.9.9.9", "151.101.2.132", "172.15.255.255", "172.32.0.1", "192.167.1.1", "11.0.0.1", "100.63.255.255"} {
		if i, err := checkDestination(netip.MustParseAddr(s), viaDefault); err != nil || i != 7 {
			t.Errorf("%s: %d %v", s, i, err)
		}
	}
}

func TestRoutesOtherThanTheDefaultAreRefused(t *testing.T) {
	ip := netip.MustParseAddr("8.8.8.8")
	for n, r := range map[string]route{"public LAN": {prefixLen: 24}, "own address": {prefixLen: 32, loopback: true}, "split VPN": {prefixLen: 8}, "loopback default": {loopback: true}} {
		if _, err := checkDestination(ip, func(netip.Addr) (route, error) { return r, nil }); err == nil {
			t.Errorf("%s was allowed", n)
		}
	}
	if _, err := checkDestination(ip, func(netip.Addr) (route, error) { return route{}, errors.New("no route") }); err == nil {
		t.Error("lookup failure was allowed")
	}
	if _, err := checkDestination(ip, func(netip.Addr) (route, error) { return route{prefixLen: 1}, nil }); err != nil {
		t.Error("split default route:", err)
	}
}
