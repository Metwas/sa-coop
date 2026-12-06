"""Minimal VCDIFF (RFC 3284) decoder with xdelta3 extensions:
LZMA secondary compression (id 2), adler32 window checksum, app header."""
import lzma
import mmap
import zlib

# ---- default code table (RFC 3284 section 5.6) ----
NOOP, ADD, RUN, COPY = 0, 1, 2, 3


def build_table():
    t = []
    t.append(((RUN, 0, 0), (NOOP, 0, 0)))
    t.append(((ADD, 0, 0), (NOOP, 0, 0)))
    for s in range(1, 18):
        t.append(((ADD, s, 0), (NOOP, 0, 0)))
    for mode in range(9):
        t.append(((COPY, 0, mode), (NOOP, 0, 0)))
        for s in range(4, 19):
            t.append(((COPY, s, mode), (NOOP, 0, 0)))
    for mode in range(6):
        for a in range(1, 5):
            for c in range(4, 7):
                t.append(((ADD, a, 0), (COPY, c, mode)))
    for mode in range(6, 9):
        for a in range(1, 5):
            t.append(((ADD, a, 0), (COPY, 4, mode)))
    for mode in range(9):
        t.append(((COPY, 4, mode), (ADD, 1, 0)))
    assert len(t) == 256, len(t)
    return t


TABLE = build_table()


class Reader:
    __slots__ = ("b", "p")

    def __init__(self, b, p=0):
        self.b = b
        self.p = p

    def byte(self):
        v = self.b[self.p]
        self.p += 1
        return v

    def varint(self):
        v = 0
        while True:
            c = self.b[self.p]
            self.p += 1
            v = (v << 7) | (c & 0x7F)
            if not c & 0x80:
                return v

    def take(self, n):
        s = self.b[self.p:self.p + n]
        self.p += n
        return s


class Secondary:
    """xdelta3 keeps one LZMA (xz) stream per section type across windows."""

    def __init__(self, sec_id):
        if sec_id not in (0, 2):
            raise ValueError(f"unsupported secondary compressor {sec_id}")
        self.dec = {}

    def __call__(self, kind, data):
        r = Reader(data)
        size = r.varint()
        chunk = bytes(data[r.p:])
        if chunk[:6] == b"\xfd7zXZ\x00" or kind not in self.dec:
            self.dec[kind] = lzma.LZMADecompressor(format=lzma.FORMAT_XZ)
        out = self.dec[kind].decompress(chunk)
        if len(out) != size:
            raise ValueError(f"secondary size mismatch {len(out)} != {size}")
        return out


def decode(source_path, patch_bytes, out_file):
    src_f = open(source_path, "rb")
    src = mmap.mmap(src_f.fileno(), 0, access=mmap.ACCESS_READ)
    r = Reader(patch_bytes)
    if bytes(r.take(4)) != b"\xd6\xc3\xc4\x00":
        raise ValueError("not VCDIFF")
    hdr = r.byte()
    sec_id = r.byte() if hdr & 1 else 0
    if hdr & 2:
        raise ValueError("custom code tables unsupported")
    if hdr & 4:
        r.take(r.varint())
    sec = Secondary(sec_id)
    written = 0
    prev_target = b""  # for VCD_TARGET windows
    total_out = bytearray()
    while r.p < len(patch_bytes):
        win = r.byte()
        seg = b""
        if win & 3:
            seg_len = r.varint()
            seg_pos = r.varint()
            if win & 1:
                seg = src[seg_pos:seg_pos + seg_len]
            else:
                raise ValueError("VCD_TARGET windows unsupported")
        r.varint()  # delta encoding length
        tlen = r.varint()
        dind = r.byte()
        dlen, ilen, alen = r.varint(), r.varint(), r.varint()
        cksum = None
        if win & 4:
            cksum = int.from_bytes(bytes(r.take(4)), "big")
        data = r.take(dlen)
        inst = r.take(ilen)
        addr = r.take(alen)
        if dind & 1:
            data = sec('d', data)
        if dind & 2:
            inst = sec('i', inst)
        if dind & 4:
            addr = sec('a', addr)
        target = window(seg, tlen, data, inst, addr)
        if cksum is not None and (zlib.adler32(target) & 0xFFFFFFFF) != cksum:
            raise ValueError(f"window adler32 mismatch at output offset {written}")
        out_file.write(target)
        written += len(target)
    src.close()
    src_f.close()
    return written


def window(seg, tlen, data, inst, addr):
    S = len(seg)
    t = bytearray()
    near = [0, 0, 0, 0]
    next_slot = 0
    same = [0] * (3 * 256)
    di = Reader(data)
    ii = Reader(inst)
    ai = Reader(addr)
    table = TABLE
    ninst = len(inst)
    while ii.p < ninst:
        code = ii.byte()
        for typ, size, mode in table[code]:
            if typ == NOOP:
                continue
            if size == 0:
                size = ii.varint()
            if typ == ADD:
                t += data[di.p:di.p + size]
                di.p += size
            elif typ == RUN:
                t += bytes([data[di.p]]) * size
                di.p += 1
            else:
                here = S + len(t)
                if mode == 0:
                    a = ai.varint()
                elif mode == 1:
                    a = here - ai.varint()
                elif mode < 6:
                    a = near[mode - 2] + ai.varint()
                else:
                    a = same[(mode - 6) * 256 + ai.byte()]
                near[next_slot] = a
                next_slot = (next_slot + 1) & 3
                same[a % 768] = a
                if a + size <= S:
                    t += seg[a:a + size]
                else:
                    if a < S:
                        part = S - a
                        t += seg[a:S]
                        size -= part
                        a = S
                    # copy from the target window, possibly overlapping
                    off = a - S
                    while size > 0:
                        avail = len(t) - off
                        n = min(size, avail)
                        t += t[off:off + n]
                        off += n
                        size -= n
    if len(t) != tlen:
        raise ValueError(f"window size mismatch {len(t)} != {tlen}")
    return t
