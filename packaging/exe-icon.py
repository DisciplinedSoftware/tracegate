"""Checks that a Windows program carries the Tracegate icon: an icon group in its resources with
every size of packaging/icons/tracegate.ico (16 to 256), and a version naming Tracegate.
    python packaging/exe-icon.py tracegate.exe
Reads the file only (it runs on any system); says what is missing and exits with 1."""
import struct
import sys

SIZES = [16, 24, 32, 48, 64, 128, 256]
GROUP_ICON, VERSION = 14, 16


def resources(path):
    with open(path, "rb") as f:
        data = f.read()
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe:pe + 4] != b"PE\0\0":
        sys.exit(f"{path} is not a Windows program")
    count, = struct.unpack_from("<H", data, pe + 6)
    optional, = struct.unpack_from("<H", data, pe + 20)
    for i in range(count):
        name, _, address, size, offset = struct.unpack_from("<8sIIII", data, pe + 24 + optional + 40 * i)
        if name.rstrip(b"\0") == b".rsrc":
            return data[offset:offset + size], address
    sys.exit(f"{path} has no resources: no icon")


def entries(section, at):
    named, numbered = struct.unpack_from("<HH", section, at + 12)
    return [struct.unpack_from("<II", section, at + 16 + 8 * i) for i in range(named + numbered)]


def data_of(section, base, at):
    """The bytes of every resource under the directory at `at` (its names, then its languages)."""
    for _, name in entries(section, at & 0x7FFFFFFF):
        for _, leaf in entries(section, name & 0x7FFFFFFF):
            address, size = struct.unpack_from("<II", section, leaf)
            yield section[address - base:address - base + size]


def main(path):
    section, base = resources(path)
    kinds = dict(entries(section, 0))
    if GROUP_ICON not in kinds:
        sys.exit(f"{path} carries no icon")
    groups = list(data_of(section, base, kinds[GROUP_ICON]))
    sizes = sorted(g[6 + 14 * i] or 256 for g in groups for i in range(struct.unpack_from("<H", g, 4)[0]))
    if sizes != SIZES:
        sys.exit(f"{path} carries an icon of sizes {sizes}, not {SIZES}")
    if VERSION not in kinds or not any("Tracegate" in v.decode("utf-16-le", "ignore") for v in data_of(section, base, kinds[VERSION])):
        sys.exit(f"{path} does not say it is Tracegate")
    print(f"{path}: the Tracegate icon, {len(SIZES)} sizes from 16 to 256, and its name")


if __name__ == "__main__":
    main(sys.argv[1])
