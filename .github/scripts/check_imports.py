"""Fails if the .exe needs a C runtime DLL that a clean PC might not have."""
import struct
import sys


def imported_dlls(data):
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    sections, optional_size = struct.unpack_from("<H", data, pe + 6)[0], struct.unpack_from("<H", data, pe + 20)[0]
    optional = pe + 24
    directories = optional + (112 if struct.unpack_from("<H", data, optional)[0] == 0x20B else 96)
    table = []
    for i in range(sections):
        header = optional + optional_size + 40 * i
        size, address, raw_size, raw = struct.unpack_from("<IIII", data, header + 8)
        table.append((address, max(size, raw_size), raw))

    def offset(rva):
        return next(raw + rva - address for address, size, raw in table if address <= rva < address + size)

    entry = offset(struct.unpack_from("<I", data, directories + 8)[0])
    while True:
        name = struct.unpack_from("<I", data, entry + 12)[0]
        if not name:
            return
        start = offset(name)
        yield data[start:data.index(b"\0", start)].decode("ascii")
        entry += 20


dlls = sorted(imported_dlls(open(sys.argv[1], "rb").read()), key=str.lower)
print("imports:", ", ".join(dlls))
runtime = [d for d in dlls if d.lower().startswith(("vcruntime", "msvcp", "msvcr", "ucrtbase", "api-ms-win-crt"))]
if runtime:
    sys.exit(f"the C runtime is not linked in: {runtime}")
