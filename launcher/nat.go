package main

import (
	"bufio"
	"context"
	"encoding/binary"
	"fmt"
	"io"
	"net"
	"net/netip"
	"sync"
	"syscall"
	"time"

	"gvisor.dev/gvisor/pkg/buffer"
	"gvisor.dev/gvisor/pkg/tcpip"
	"gvisor.dev/gvisor/pkg/tcpip/adapters/gonet"
	"gvisor.dev/gvisor/pkg/tcpip/header"
	"gvisor.dev/gvisor/pkg/tcpip/link/channel"
	"gvisor.dev/gvisor/pkg/tcpip/network/ipv4"
	"gvisor.dev/gvisor/pkg/tcpip/stack"
	"gvisor.dev/gvisor/pkg/tcpip/transport/icmp"
	"gvisor.dev/gvisor/pkg/tcpip/transport/tcp"
	"gvisor.dev/gvisor/pkg/tcpip/transport/udp"
	"gvisor.dev/gvisor/pkg/waiter"
)

// nat is the other end of the VM's network cable. QEMU has no network of its
// own: it writes raw Ethernet frames to a private socket, and this userspace
// TCP/IP stack answers them. Each guest connection becomes an ordinary
// outgoing Windows socket, after checkDestination agreed. There is no code
// path for incoming connections.
const (
	natMTU      = 1500
	maxFrame    = 65536
	udpIdle     = 90 * time.Second
	dialTimeout = 15 * time.Second
	maxFlows    = 4096
)

var (
	gatewayIP  = netip.MustParseAddr("10.77.77.1")
	guestIP    = netip.MustParseAddr("10.77.77.2")
	gatewayMAC = [6]byte{0x52, 0x55, 0x0a, 0x4d, 0x4d, 0x01}
)

type nat struct {
	dns    []netip.AddrPort
	lookup routeLookup
	log    func(string, ...any)

	stack *stack.Stack
	link  *channel.Endpoint

	mu       sync.Mutex
	guestMAC [6]byte
	refused  map[string]time.Time
	flows    chan struct{}
	pings    chan struct{}
}

func newNAT(dns []netip.AddrPort, lookup routeLookup, logf func(string, ...any)) (*nat, error) {
	n := &nat{dns: dns, lookup: lookup, log: logf, refused: map[string]time.Time{}, flows: make(chan struct{}, maxFlows), pings: make(chan struct{}, maxPings)}
	n.stack = stack.New(stack.Options{
		NetworkProtocols:   []stack.NetworkProtocolFactory{ipv4.NewProtocol},
		TransportProtocols: []stack.TransportProtocolFactory{tcp.NewProtocol, udp.NewProtocol, icmp.NewProtocol4},
	})
	sack := tcpip.TCPSACKEnabled(true)
	n.stack.SetTransportProtocolOption(tcp.ProtocolNumber, &sack)
	rcv := tcpip.TCPReceiveBufferSizeRangeOption{Min: 4096, Default: 1 << 20, Max: 4 << 20}
	n.stack.SetTransportProtocolOption(tcp.ProtocolNumber, &rcv)
	snd := tcpip.TCPSendBufferSizeRangeOption{Min: 4096, Default: 1 << 20, Max: 4 << 20}
	n.stack.SetTransportProtocolOption(tcp.ProtocolNumber, &snd)

	n.link = channel.New(4096, natMTU, "")
	if err := n.stack.CreateNIC(1, n.link); err != nil {
		return nil, fmt.Errorf("nat: %s", err)
	}
	if err := n.stack.AddProtocolAddress(1, tcpip.ProtocolAddress{Protocol: ipv4.ProtocolNumber,
		AddressWithPrefix: netip.PrefixFrom(gatewayIP, 32)}, stack.AddressProperties{}); err != nil {
		return nil, fmt.Errorf("nat: %s", err)
	}
	// Accept packets for any address and answer in its name.
	n.stack.SetPromiscuousMode(1, true)
	n.stack.SetSpoofing(1, true)
	n.stack.SetRouteTable([]tcpip.Route{{Destination: header.IPv4EmptySubnet, NIC: 1}})
	n.stack.SetTransportProtocolHandler(tcp.ProtocolNumber, tcp.NewForwarder(n.stack, 0, 1024, n.onTCP).HandlePacket)
	n.stack.SetTransportProtocolHandler(udp.ProtocolNumber, udp.NewForwarder(n.stack, n.onUDP).HandlePacket)
	return n, nil
}

// serve handles one connection from QEMU ("-netdev stream": u32 length + frame).
func (n *nat) serve(conn net.Conn) {
	ctx, cancel := context.WithCancel(context.Background())
	out := make(chan []byte, 256)
	var wg sync.WaitGroup
	wg.Add(2)
	go func() { // stack -> frames
		defer wg.Done()
		for {
			pkt := n.link.ReadContext(ctx)
			if pkt == nil {
				return
			}
			v := pkt.ToView()
			pkt.DecRef()
			f := n.frame(v.AsSlice())
			v.Release()
			select {
			case out <- f:
			case <-ctx.Done():
				return
			}
		}
	}()
	go func() { // frames -> QEMU
		defer wg.Done()
		w := bufio.NewWriterSize(conn, 256<<10)
		for {
			select {
			case <-ctx.Done():
				return
			case f := <-out:
				binary.BigEndian.PutUint32(f, uint32(len(f)-4))
				if _, err := w.Write(f); err != nil {
					return
				}
				if len(out) == 0 {
					if err := w.Flush(); err != nil {
						return
					}
				}
			}
		}
	}()
	r := bufio.NewReaderSize(conn, 256<<10)
	var head [4]byte
	for {
		if _, err := io.ReadFull(r, head[:]); err != nil {
			break
		}
		size := binary.BigEndian.Uint32(head[:])
		if size > maxFrame {
			n.log("network: oversized frame, closing")
			break
		}
		frame := make([]byte, size)
		if _, err := io.ReadFull(r, frame); err != nil {
			break
		}
		n.onFrame(frame, out)
	}
	conn.Close()
	cancel()
	wg.Wait()
}

// onFrame lets through ARP for the gateway and IPv4 from the guest's own
// address. IPv6 and everything else ends here.
func (n *nat) onFrame(f []byte, out chan<- []byte) {
	if len(f) < 14 {
		return
	}
	switch binary.BigEndian.Uint16(f[12:]) {
	case 0x0806:
		if reply := arpReply(f); reply != nil {
			n.mu.Lock()
			copy(n.guestMAC[:], f[6:12])
			n.mu.Unlock()
			select {
			case out <- reply:
			default:
			}
		}
	case 0x0800:
		p := f[14:]
		ip := header.IPv4(p)
		if !ip.IsValid(len(p)) || ip.SourceAddress() != guestIP {
			return
		}
		dst := ip.DestinationAddress()
		switch ip.TransportProtocol() {
		case header.TCPProtocolNumber:
		case header.UDPProtocolNumber, header.ICMPv4ProtocolNumber:
			// The stack answers echo requests to any address itself, so only
			// those for the gateway may reach it.
			if dst != gatewayIP && (ip.TransportProtocol() == header.ICMPv4ProtocolNumber || isTraceProbe(ip)) {
				n.onProbe(ip, func(packet []byte) { n.toGuest(packet, out) })
				return
			}
		default:
			n.refuse(fmt.Sprintf("protocol %d", ip.TransportProtocol()), dst.String(), fmt.Errorf("not forwarded"))
			return
		}
		pkt := stack.NewPacketBuffer(stack.PacketBufferOptions{Payload: buffer.MakeWithData(p)})
		n.link.InjectInbound(ipv4.ProtocolNumber, pkt)
		pkt.DecRef()
	}
}

// frame puts an IP packet in an Ethernet frame for the guest, with room for
// the length prefix.
func (n *nat) frame(packet []byte) []byte {
	n.mu.Lock()
	mac := n.guestMAC
	n.mu.Unlock()
	f := make([]byte, 18, 18+len(packet))
	copy(f[4:], mac[:])
	copy(f[10:], gatewayMAC[:])
	binary.BigEndian.PutUint16(f[16:], 0x0800)
	return append(f, packet...)
}

func (n *nat) toGuest(packet []byte, out chan<- []byte) {
	select {
	case out <- n.frame(packet):
	default:
	}
}

// arpReply answers "who has 10.77.77.1", with room for the length prefix.
func arpReply(f []byte) []byte {
	gw := gatewayIP.As4()
	if len(f) < 42 || binary.BigEndian.Uint16(f[20:]) != 1 || [4]byte(f[38:42]) != gw {
		return nil
	}
	r := make([]byte, 4+60)
	e := r[4:]
	copy(e[0:], f[6:12])
	copy(e[6:], gatewayMAC[:])
	copy(e[12:], f[12:20])
	e[21] = 2
	copy(e[22:], gatewayMAC[:])
	copy(e[28:], gw[:])
	copy(e[32:], f[22:32])
	return r
}

// dial opens the Windows side of a connection, if the policy allows it.
func (n *nat) dial(network string, dst netip.AddrPort) (net.Conn, error) {
	ifIndex, err := checkDestination(dst.Addr(), n.lookup)
	if err != nil {
		return nil, err
	}
	d := net.Dialer{Timeout: dialTimeout, Control: func(_, _ string, c syscall.RawConn) error { return bindToInterface(c, ifIndex) }}
	return d.Dial(network+"4", dst.String())
}

func (n *nat) take() bool {
	select {
	case n.flows <- struct{}{}:
		return true
	default:
		return false
	}
}

func (n *nat) onTCP(r *tcp.ForwarderRequest) {
	id := r.ID()
	dst := id.Local
	if !n.take() {
		r.Complete(true)
		return
	}
	defer func() { <-n.flows }()
	var remote net.Conn
	var err error
	if dst.Addr() == gatewayIP {
		if dst.Port() != 53 {
			r.Complete(true)
			return
		}
		for _, server := range n.dns {
			if remote, err = n.dial("tcp", server); err == nil {
				break
			}
		}
	} else {
		remote, err = n.dial("tcp", dst)
	}
	if remote == nil {
		n.refuse("tcp", dst.String(), err)
		r.Complete(true)
		return
	}
	defer remote.Close()
	var wq waiter.Queue
	ep, terr := r.CreateEndpoint(&wq)
	if terr != nil {
		r.Complete(true)
		return
	}
	r.Complete(false)
	ep.SocketOptions().SetKeepAlive(true)
	guest := gonet.NewTCPConn(&wq, ep)
	defer guest.Close()
	done := make(chan struct{})
	go func() {
		io.Copy(remote, guest)
		remote.(*net.TCPConn).CloseWrite()
		close(done)
	}()
	if _, err := io.Copy(guest, remote); err != nil {
		remote.Close()
	}
	guest.CloseWrite()
	select {
	case <-done:
	case <-time.After(5 * time.Minute): // half-closed and forgotten
	}
}

func (n *nat) onUDP(r *udp.ForwarderRequest) bool {
	id := r.ID()
	dst := id.Local
	if dst.Addr() == gatewayIP && dst.Port() != 53 {
		return false
	}
	if dst.Addr() != gatewayIP {
		if _, err := checkDestination(dst.Addr(), n.lookup); err != nil {
			n.refuse("udp", dst.String(), err)
			return false // the stack answers "port unreachable"
		}
	}
	if !n.take() {
		return true
	}
	var wq waiter.Queue
	ep, terr := r.CreateEndpoint(&wq)
	if terr != nil {
		<-n.flows
		return true
	}
	guest := gonet.NewUDPConn(&wq, ep)
	go func() {
		defer func() { <-n.flows }()
		defer guest.Close()
		if dst.Addr() == gatewayIP {
			n.relayDNS(guest)
			return
		}
		remote, err := n.dial("udp", dst)
		if err != nil {
			n.refuse("udp", dst.String(), err)
			return
		}
		defer remote.Close()
		go pump(remote, guest, remote, guest)
		pump(guest, remote, remote, guest)
	}()
	return true
}

// pump copies datagrams until both directions have been silent for udpIdle.
func pump(dst, src net.Conn, a, b net.Conn) {
	buf := make([]byte, 65535)
	for {
		c, err := src.Read(buf)
		if err != nil {
			a.Close()
			b.Close()
			return
		}
		t := time.Now().Add(udpIdle)
		a.SetReadDeadline(t)
		b.SetReadDeadline(t)
		dst.Write(buf[:c])
	}
}

// relayDNS passes the guest's queries to the configured public resolvers. The
// PC's own resolver is not used: it is often the LAN router and knows local names.
func (n *nat) relayDNS(guest net.Conn) {
	buf := make([]byte, 4096)
	for {
		guest.SetReadDeadline(time.Now().Add(15 * time.Second))
		c, err := guest.Read(buf)
		if err != nil {
			return
		}
		q := append([]byte(nil), buf[:c]...)
		go func() {
			for _, server := range n.dns {
				if a := n.askDNS(server, q); a != nil {
					guest.Write(a)
					return
				}
			}
		}()
	}
}

func (n *nat) askDNS(server netip.AddrPort, q []byte) []byte {
	c, err := n.dial("udp", server)
	if err != nil {
		n.refuse("dns", server.String(), err)
		return nil
	}
	defer c.Close()
	c.SetDeadline(time.Now().Add(2 * time.Second))
	if _, err := c.Write(q); err != nil || len(q) < 2 {
		return nil
	}
	a := make([]byte, 65535)
	for {
		k, err := c.Read(a)
		if err != nil {
			return nil
		}
		if k >= 2 && a[0] == q[0] && a[1] == q[1] {
			return a[:k]
		}
	}
}

// refuse logs a refused destination, at most once a minute each.
func (n *nat) refuse(proto, dst string, err error) {
	key := proto + " " + dst
	n.mu.Lock()
	last, seen := n.refused[key]
	if len(n.refused) > 1000 {
		n.refused = map[string]time.Time{}
	}
	fresh := !seen || time.Since(last) > time.Minute
	if fresh {
		n.refused[key] = time.Now()
	}
	n.mu.Unlock()
	if fresh {
		n.log("refused %s: %v", key, err)
	}
}
