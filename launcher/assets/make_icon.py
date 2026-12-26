"""Draws the program icon: a monitor inside a shield. Run once; the .ico is committed."""
import struct, zlib, sys

def draw(n):
    ss = 4; N = n * ss
    def shield(x, y, k):  # k shrinks the outline
        x = (x - .5) / k + .5; y = (y - .5) / k + .5
        if y < .06 or y > .96: return False
        half = .42 if y < .5 else .42 * (1 - ((y - .5) / .46) ** 2.2)
        return abs(x - .5) <= half
    out = bytearray()
    for py in range(n):
        out.append(0)
        for px in range(n):
            acc = [0, 0, 0, 0]
            for sy in range(ss):
                for sx in range(ss):
                    x = (px * ss + sx + .5) / N; y = (py * ss + sy + .5) / N
                    c = None
                    if shield(x, y, 1): c = (11, 99, 182)
                    if shield(x, y, .86): c = (18, 40, 62)
                    if .27 < x < .73 and .28 < y < .58: c = (230, 238, 246)
                    if .305 < x < .695 and .315 < y < .545: c = (54, 150, 226)
                    if (.47 < x < .53 and .58 <= y < .65) or (.39 < x < .61 and .65 <= y < .685): c = (230, 238, 246)
                    if c:
                        for i in range(3): acc[i] += c[i]
                        acc[3] += 1
            a = acc[3]
            out += bytes([v // a for v in acc[:3]] + [a * 255 // (ss * ss)]) if a else b'\0\0\0\0'
    chunk = lambda t, d: struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d))
    return b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', n, n, 8, 6, 0, 0, 0)) + chunk(b'IDAT', zlib.compress(bytes(out), 9)) + chunk(b'IEND', b'')

open(sys.argv[1], 'wb').write(draw(256))
