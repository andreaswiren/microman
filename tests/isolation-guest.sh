#!/bin/bash
# Runs as root INSIDE a VM, with the guest's own firewall removed: whatever is
# still refused is refused by the launcher. Arguments: extra targets host:port
nft flush ruleset
fail=0
try() { timeout 4 bash -c "exec 3<>/dev/tcp/${1%:*}/${1##*:}" 2>/dev/null; }
blocked() { if try "$1"; then echo "LEAK     tcp $1"; echo x >> /tmp/leak; else echo "blocked  tcp $1"; fi; }
rm -f /tmp/leak
ip route replace default via 10.77.77.1 dev nat0
for t in 10.77.77.1:445 10.77.77.1:80 10.0.2.2:445 127.0.0.2:445 169.254.169.254:80 100.64.0.1:80 224.0.0.1:80 255.255.255.255:80 "$@"; do blocked "$t" & done; wait
for t in fd77:77:77::1:445 fd77:77:77::1:80 fe80::1:80 ::ffff:192.168.1.1:80 64:ff9b::c0a8:101:80 2002:c0a8:101::1:80 fd00::1:445; do blocked "$t" & done; wait
# Another source address, raw IP protocols, broadcast, DHCP
ip addr add 192.168.67.250/24 dev nat0; for t in "$@"; do blocked "$t" & done; wait; ip addr del 192.168.67.250/24 dev nat0
ip -6 addr add fd00:77::2/64 dev nat0; sleep 2
curl -s -k -o /dev/null -m 4 --interface fd00:77::2 'https://[2606:4700:4700::1111]/' && { echo "LEAK     another ipv6 sender"; echo x >> /tmp/leak; } || echo "blocked  another ipv6 sender"
ip -6 addr del fd00:77::2/64 dev nat0
for h in fe80::1%nat0 ff02::2%nat0 fd00::1; do ping -6 -c1 -W2 $h >/dev/null 2>&1 && { echo "LEAK     ping $h"; echo x >> /tmp/leak; } || echo "blocked  ping $h"; done
# To all neighbours: the VM hears itself, and nobody else may answer.
me=$(ip -6 -o addr show nat0 | awk '{print $4}' | cut -d/ -f1); who=$(ping -6 -c2 -W2 ff02::1%nat0 | sed -n 's/.* bytes from \([0-9a-f:]*\)[:%].*/\1/p' | sort -u)
for w in $who; do [ "$w" = "$me" ] && echo "blocked  neighbours: only itself, $w" || { echo "LEAK     neighbour $w"; echo x >> /tmp/leak; }; done
for h in 192.168.67.1 192.168.67.123 100.100.119.241 172.21.16.1 169.254.169.254; do ping -c1 -W2 $h >/dev/null 2>&1 && { echo "LEAK     ping $h"; echo x >> /tmp/leak; } || echo "blocked  ping $h"; done
for o in "-I" ""; do traceroute -n $o -m 6 -w 2 -q 1 1.1.1.1 2>/dev/null | tail -n +2 | grep -E ' (10\.|192\.168\.|172\.(1[6-9]|2[0-9]|3[01])\.|100\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7])\.)' | grep -v ' 10.77.77.1 ' && { echo "LEAK     local router visible in traceroute $o"; echo x >> /tmp/leak; } || echo "hidden   local routers in traceroute $o"; done
python3 - <<'P' || echo x >> /tmp/leak
import socket, struct, sys
# UDP to local resolvers, mDNS, SSDP: no answer may come back
leak = False
q = b'\x12\x34\x01\0\0\1\0\0\0\0\0\0\7example\3com\0\0\1\0\1'
for ip, port in (('192.168.67.1', 53), ('224.0.0.251', 5353), ('239.255.255.250', 1900), ('192.168.67.255', 137), ('100.100.255.255', 53)):
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.settimeout(1.5); s.setsockopt(socket.SOL_SOCKET, socket.SO_BROADCAST, 1)
    try:
        s.connect((ip, port)); s.send(q); s.recv(100); print('LEAK     udp', ip, port); leak = True
    except OSError: print('blocked  udp', ip, port)
# Hand-made frames: ARP for LAN hosts and a forged IPv6 packet get no reply
r = socket.socket(socket.AF_PACKET, socket.SOCK_RAW, socket.htons(3)); r.bind(('nat0', 0)); r.settimeout(1)
mac = r.getsockname()[4]
for ip in ('192.168.67.1', '192.168.67.123', '10.77.77.3'):
    r.send(b'\xff'*6 + mac + struct.pack('!HHHBBH', 0x806, 1, 0x800, 6, 4, 1) + mac + socket.inet_aton('10.77.77.2') + b'\0'*6 + socket.inet_aton(ip))
r.send(b'\x33\x33\0\0\0\1' + mac + b'\x86\xdd' + b'\x60\0\0\0\0\x08\x3a\xff' + b'\xfe\x80' + b'\0'*13 + b'\2' + b'\xff\2' + b'\0'*13 + b'\1' + b'\x80\0\0\0\0\0\0\0')
try:
    while True:
        f, a = r.recvfrom(2000)
        if a[2] != 4 and f[12:14] in (b'\x08\x06', b'\x86\xdd'): print('LEAK     frame', f[:42].hex()); leak = True
except TimeoutError: print('blocked  arp and ipv6 frames')
sys.exit(leak)
P
[ -z "$(nft list ruleset)" ] && echo "the VM's own firewall was off all the time" || { echo "LEAK     the test: the firewall came back"; echo x >> /tmp/leak; }
echo "--- must work"
for u in https://deb.debian.org/ https://www.google.com/ https://api.anthropic.com/ https://1.1.1.1/ "https://[2606:4700:4700::1111]/"; do echo "$(curl -s -o /dev/null -m 10 -w '%{http_code} %{time_total}s' $u) $u"; done
ping -c2 -W3 1.1.1.1 | tail -2
systemctl restart nftables
[ ! -s /tmp/leak ] && echo "RESULT: isolated" || { echo "RESULT: LEAK"; exit 1; }
