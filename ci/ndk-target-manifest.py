#!/usr/bin/env python3
"""Print a sha256 manifest of a webOS SDK's target side; the last line is its digest.

`ci/build-webos-ndk.sh` compares the digest with the Makefile's NDK_TARGET_DIGEST after building
the toolchain from source. It covers what native-stash-webos builds against: the whole sysroot, all
headers (including libstdc++'s c++config.h), and GCC's C target runtime (crt*.o, libgcc*, libgcov,
libgcc_s, libatomic). Left out:
- host-side files (the compiler binaries, GCC plugins): the source build checks its inputs by
  sha256 instead;
- the C++ runtime, the sanitizers and libitm (arm-webos-linux-gnueabi/lib/lib{stdc++,supc++,asan,
  ubsan,itm}*): nothing native-stash-webos ships links them, and they embed the build directory (assertion
  __FILE__ strings, the sanitizers' DT_RPATH), so they cannot match across build paths.

What varies between correct installs is normalised away:
- ELF files and archive members are hashed over their non-debug sections: debug info records the
  build directory;
- archives are hashed member by member, without the symbol index (member offsets) and the ar
  headers (dates, uids);
- relocate-sdk.sh writes the install path into text files (.la, .pc, ldscripts), so the path in
  share/buildroot/sdk-location is replaced by @SDK@ before hashing.

usage: ndk-target-manifest.py <sdk-dir> | --selftest
"""
import hashlib
import io
import os
import struct
import sys
import tempfile
from contextlib import redirect_stdout

TRIPLE = 'arm-webos-linux-gnueabi'
ROOTS = [f'{TRIPLE}/sysroot', f'lib/gcc/{TRIPLE}/12.2.0', f'{TRIPLE}/lib', f'{TRIPLE}/include']
SKIP = (f'lib/gcc/{TRIPLE}/12.2.0/plugin/',) + tuple(
    f'{TRIPLE}/lib/{lib}' for lib in ('libstdc++', 'libsupc++', 'libasan', 'libubsan', 'libitm'))
DEBUG = (b'.debug', b'.rel.debug', b'.rela.debug')


def elf_digest(data):
    """sha256 over every non-debug section's name, type, flags and contents (ELF32 LE: ARM)."""
    shoff, = struct.unpack_from('<I', data, 0x20)
    shentsize, shnum, shstrndx = struct.unpack_from('<HHH', data, 0x2e)
    headers = [struct.unpack_from('<10I', data, shoff + i * shentsize) for i in range(shnum)]
    names = headers[shstrndx][4]
    h = hashlib.sha256()
    for name_off, kind, flags, _, offset, size, *_ in headers[1:]:
        name = data[names + name_off:data.index(b'\0', names + name_off)]
        if name.startswith(DEBUG):
            continue
        h.update(name + struct.pack('<II', kind, flags))
        h.update(data[offset:offset + size] if kind != 8 else b'')  # 8: SHT_NOBITS
    return h.hexdigest()


def blob_digest(data):
    if data.startswith(b'\x7fELF\x01\x01'):
        return elf_digest(data)
    return hashlib.sha256(data).hexdigest()


def ar_digest(data):
    h = hashlib.sha256()
    i = 8
    while i < len(data):
        hdr = data[i:i + 60]
        size = int(hdr[48:58])
        name = hdr[:16].rstrip()
        if name not in (b'/', b'/SYM64/'):  # the symbol index holds member offsets
            h.update(name + blob_digest(data[i + 60:i + 60 + size]).encode())
        i += 60 + size + (size & 1)
    return h.hexdigest()


def digest(sdk):
    out = io.StringIO()
    with redirect_stdout(out):
        main(sdk)
    return out.getvalue().splitlines()[-1]


def selftest():
    """The digest ignores ar header dates and the install location, and sees content changes."""
    def ar(members, date):
        out = b'!<arch>\n'
        for name, data in members:
            out += f'{name:<16}{date:<12}{0:<6}{0:<6}{644:<8}{len(data):<10}`\n'.encode() + data
            out += b'\n' if len(data) & 1 else b''
        return out

    def sdk(base, date, member):
        loc = os.path.join(base, 'arm-webos-linux-gnueabi_sdk-buildroot')
        lib = os.path.join(loc, TRIPLE, 'lib')
        os.makedirs(lib)
        os.makedirs(os.path.join(loc, 'share/buildroot'))
        with open(os.path.join(loc, 'share/buildroot/sdk-location'), 'w') as f:
            f.write(loc + '\n')
        with open(os.path.join(lib, 'libfoo.la'), 'w') as f:
            f.write(f"libdir='{loc}/{TRIPLE}/lib'\n")
        with open(os.path.join(lib, 'libfoo.a'), 'wb') as f:
            f.write(ar([('a.o/', b'odd'), ('b.o/', member)], date))
        return loc

    with tempfile.TemporaryDirectory() as t:
        one = digest(sdk(os.path.join(t, '1'), 1700000000, b'even'))
        moved = digest(sdk(os.path.join(t, 'elsewhere/2'), 1800000000, b'even'))
        changed = digest(sdk(os.path.join(t, '3'), 1700000000, b'EVEN'))
    assert one == moved, 'install location or ar dates changed the digest'
    assert one != changed, 'an archive member change did not change the digest'
    print('ndk-target-manifest selftest: ok')


def main(sdk):
    with open(os.path.join(sdk, 'share/buildroot/sdk-location'), 'rb') as f:
        location = f.read().strip()
    lines = []
    for root in ROOTS:
        for dirpath, dirnames, filenames in os.walk(os.path.join(sdk, root)):
            dirnames.sort()
            for name in sorted(filenames):
                path = os.path.join(dirpath, name)
                rel = os.path.relpath(path, sdk)
                if rel.startswith(SKIP) or os.path.islink(path) or not os.path.isfile(path):
                    continue
                with open(path, 'rb') as f:
                    data = f.read()
                if data.startswith(b'!<arch>\n'):
                    digest = ar_digest(data)
                else:  # relocate-sdk.sh rewrites text files only; ELF is hashed as built
                    digest = blob_digest(data if data.startswith(b'\x7fELF') else data.replace(location, b'@SDK@'))
                lines.append(f'{digest}  {rel}\n')
    body = ''.join(lines)
    sys.stdout.write(body)
    print('DIGEST', hashlib.sha256(body.encode()).hexdigest())


if __name__ == '__main__':
    if len(sys.argv) != 2:
        sys.exit(__doc__.strip().splitlines()[-1])
    selftest() if sys.argv[1] == '--selftest' else main(sys.argv[1])
