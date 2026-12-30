"""zlib for the Python that runs in WASI, which is built without it. Excel files need it.

The gateway does the work: `/dev/zlib/...` is a stream that takes data with `pwrite` and gives the result with
`pread` (see zlib.rs)."""
import os
from binascii import crc32

DEFLATED, MAX_WBITS, DEF_MEM_LEVEL, DEF_BUF_SIZE = 8, 15, 8, 16384
Z_NO_COMPRESSION, Z_BEST_SPEED, Z_BEST_COMPRESSION, Z_DEFAULT_COMPRESSION = 0, 1, 9, -1
Z_DEFAULT_STRATEGY, Z_FILTERED, Z_HUFFMAN_ONLY, Z_RLE, Z_FIXED = 0, 1, 2, 3, 4
Z_NO_FLUSH, Z_PARTIAL_FLUSH, Z_SYNC_FLUSH, Z_FULL_FLUSH, Z_FINISH, Z_BLOCK, Z_TREES = 0, 1, 2, 3, 4, 5, 6
ZLIB_VERSION = ZLIB_RUNTIME_VERSION = '1.3.1'

_CHUNK = 256 * 1024


class error(Exception):
    pass


def adler32(data, value=1, /):
    a, b = value & 0xffff, value >> 16 & 0xffff
    data = memoryview(data).cast('B')
    for start in range(0, len(data), 4096):
        for byte in data[start:start + 4096]:
            a += byte
            b += a
        a %= 65521
        b %= 65521
    return b << 16 | a


class _Stream:
    """A stream of the gateway, and the gzip envelope if it is asked for."""

    _fd = None

    def __init__(self, kind, wbits):
        if not (8 <= abs(wbits) <= 15 or 24 <= wbits <= 31 or wbits == 0 or 32 <= wbits <= 47):
            raise ValueError('Invalid initialization option')
        self._fd = os.open(f"/dev/zlib/{'raw' if wbits < 0 or 24 <= wbits <= 31 else 'zlib'}-{kind}", os.O_RDWR)

    def __del__(self):
        if self._fd is not None:
            os.close(self._fd)

    def _ended(self):
        return os.pread(self._fd, 1, 1) == b'1'

    def _step(self, data, how):
        try:
            used = os.pwrite(self._fd, data, how)
        except OSError:
            raise error('Error -3 while decompressing data: invalid data') from None
        return data[used:], os.pread(self._fd, _CHUNK, 0), used


class _Compress(_Stream):
    def __init__(self, level, wbits):
        if not -1 <= level <= 9:
            raise ValueError('Invalid initialization option')
        super().__init__(6 if level < 0 else level, wbits)
        self._gzip = wbits > 15
        self._head = b'\x1f\x8b\x08\0\0\0\0\0\0\xff' if self._gzip else b''
        self._crc = self._size = 0

    def _run(self, data, how):
        data = memoryview(data).cast('B')
        if self._gzip:
            self._crc, self._size = crc32(data, self._crc), self._size + len(data)
        out, self._head = [self._head], b''
        while True:
            data, part, _ = self._step(data, how)
            out.append(part)
            if not data and len(part) < _CHUNK:
                return b''.join(out)

    def compress(self, data, /):
        return self._run(data, Z_NO_FLUSH)

    def flush(self, mode=Z_FINISH, /):
        if mode == Z_NO_FLUSH:
            return b''
        out = self._run(b'', mode if mode <= Z_FINISH else Z_SYNC_FLUSH)
        if mode == Z_FINISH and self._gzip:
            out += self._crc.to_bytes(4, 'little') + (self._size & 0xffffffff).to_bytes(4, 'little')
        return out


class _Inflate(_Stream):
    """What the decompressors share. `limit` is the most it gives, or None."""

    def __init__(self, wbits):
        self._auto = wbits > 31
        self._gzip = 24 <= wbits <= 31
        super().__init__('inflate', wbits)
        self._head = b''
        self._crc = self._size = 0
        self.eof = False
        self.unused_data = b''

    def _header(self, data):
        """Takes the gzip header off, once it is complete. None: more data is needed."""
        data = self._head = self._head + bytes(data)
        if self._auto:
            if len(data) < 2:
                return None
            self._auto, self._gzip = False, data[:2] == b'\x1f\x8b'
            if self._gzip:
                os.close(self._fd)
                self._fd = None
                super().__init__('inflate', 31)
        if self._gzip:
            if data[:3] != b'\x1f\x8b\x08'[:len(data)]:
                raise error('Error -3 while decompressing data: incorrect header check')
            if len(data) < 10:
                return None
            flags, at = data[3], 10
            if flags & 4:
                if len(data) < at + 2:
                    return None
                at += 2 + int.from_bytes(data[at:at + 2], 'little')
            for flag in 8, 16:
                if flags & flag:
                    at = data.find(b'\0', at) + 1
                    if not at:
                        return None
            at += flags & 2
            if len(data) < at:
                return None
            data = data[at:]
        self._head = None
        return data

    def _inflate(self, data, limit):
        if self.eof:
            self.unused_data += bytes(data)
            return b'', b''
        if self._head is not None:
            data = self._header(data)
            if data is None:
                return b'', b''
        data, out, size = memoryview(data).cast('B'), [], 0
        while limit is None or size < limit:
            room = _CHUNK if limit is None else min(_CHUNK, limit - size)
            data, part, used = self._step(data, room)
            out.append(part)
            size += len(part)
            if self._ended():
                self.eof = True
                self.unused_data = bytes(data)
                data = b''
                break
            if not used and not part or not data and len(part) < room:
                break
        out = b''.join(out)
        if self._gzip:
            self._crc, self._size = crc32(out, self._crc), self._size + size
            if self.eof and len(self.unused_data) >= 8:
                tail, self.unused_data = self.unused_data[:8], self.unused_data[8:]
                if tail[:4] != self._crc.to_bytes(4, 'little'):
                    raise error('Error -3 while decompressing data: incorrect data check')
        return out, bytes(data)


class _Decompress(_Inflate):
    unconsumed_tail = b''

    def decompress(self, data, /, max_length=0):
        if max_length < 0:
            raise ValueError('max_length must be non-negative')
        out, self.unconsumed_tail = self._inflate(data, max_length or None)
        return out

    def flush(self, length=DEF_BUF_SIZE, /):
        if length <= 0:
            raise ValueError('length must be greater than zero')
        out, self.unconsumed_tail = self._inflate(self.unconsumed_tail, None)
        return out


class _ZlibDecompressor(_Inflate):
    def __init__(self, wbits=MAX_WBITS):
        super().__init__(wbits)
        self._left = b''
        self.needs_input = True

    def decompress(self, data, max_length=-1):
        if self.eof:
            raise EOFError('End of stream already reached')
        out, self._left = self._inflate(self._left + bytes(data), max_length if max_length >= 0 else None)
        self.needs_input = not self.eof and not self._left and (max_length < 0 or len(out) < max_length)
        return out


def _no_dictionary(zdict):
    if zdict is not None:
        raise error('preset dictionaries are not supported')


def compressobj(level=-1, method=DEFLATED, wbits=MAX_WBITS, memLevel=DEF_MEM_LEVEL, strategy=0, zdict=None):
    _no_dictionary(zdict)
    return _Compress(level, wbits)


def decompressobj(wbits=MAX_WBITS, zdict=None):
    _no_dictionary(zdict)
    return _Decompress(wbits)


def compress(data, /, level=-1, wbits=MAX_WBITS):
    stream = _Compress(level, wbits)
    return stream.compress(data) + stream.flush()


def decompress(data, /, wbits=MAX_WBITS, bufsize=DEF_BUF_SIZE):
    stream = _Decompress(wbits)
    out = stream.decompress(data)
    if not stream.eof:
        raise error('Error -5 while decompressing data: incomplete or truncated stream')
    return out
