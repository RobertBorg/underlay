#!/usr/bin/env python3
"""Makes a pacman repository of Underlay's packages: copies them to OUT and
writes OUT/underlay.db, what repo-add would, from each package's .PKGINFO.
macOS has no repo-add; this needs only Python.

    dist/repo.py OUT PACKAGE...

Only the newest version of each package name is kept.
"""
import hashlib
import io
import os
import shutil
import sys
import tarfile
import time

# .PKGINFO key -> desc section, in repo-add's order.
FIELDS = [
    ("pkgname", "NAME"), ("pkgbase", "BASE"), ("pkgver", "VERSION"), ("pkgdesc", "DESC"),
    ("group", "GROUPS"), ("CSIZE", "CSIZE"), ("size", "ISIZE"), ("SHA256", "SHA256SUM"),
    ("url", "URL"), ("license", "LICENSE"), ("arch", "ARCH"), ("builddate", "BUILDDATE"),
    ("packager", "PACKAGER"), ("replaces", "REPLACES"), ("conflict", "CONFLICTS"),
    ("provides", "PROVIDES"), ("depend", "DEPENDS"), ("optdepend", "OPTDEPENDS"),
    ("makedepend", "MAKEDEPENDS"), ("checkdepend", "CHECKDEPENDS"),
]


def pkginfo(path):
    with tarfile.open(path) as t:
        text = t.extractfile(".PKGINFO").read().decode()
    info = {}
    for line in text.splitlines():
        if line.startswith("#") or " = " not in line:
            continue
        k, v = line.split(" = ", 1)
        info.setdefault(k, []).append(v)
    return info


def vercmp_key(v):
    # Good enough for our own versions: epoch:pkgver-pkgrel, numeric parts.
    epoch, _, rest = v.rpartition(":")
    ver, _, rel = rest.rpartition("-")
    parts = lambda s: [int(p) if p.isdigit() else p for p in s.replace("_", ".").split(".")]
    return (int(epoch or 0), parts(ver), parts(rel))


def main():
    out, pkgs = sys.argv[1], sys.argv[2:]
    newest = {}
    for p in pkgs:
        info = pkginfo(p)
        name, ver = info["pkgname"][0], info["pkgver"][0]
        if name not in newest or vercmp_key(ver) > vercmp_key(newest[name][1]["pkgver"][0]):
            newest[name] = (p, info)
    os.makedirs(out, exist_ok=True)
    for f in os.listdir(out):
        os.unlink(os.path.join(out, f))
    db = io.BytesIO()
    with tarfile.open(fileobj=db, mode="w:gz", format=tarfile.USTAR_FORMAT) as t:
        for name in sorted(newest):
            path, info = newest[name]
            data = open(path, "rb").read()
            info["CSIZE"] = [str(len(data))]
            info["SHA256"] = [hashlib.sha256(data).hexdigest()]
            filename = os.path.basename(path)
            shutil.copyfile(path, os.path.join(out, filename))
            desc = f"%FILENAME%\n{filename}\n\n"
            for key, section in FIELDS:
                if key in info:
                    desc += f"%{section}%\n" + "\n".join(info[key]) + "\n\n"
            entry = f"{name}-{info['pkgver'][0]}"
            d = tarfile.TarInfo(entry)
            d.type, d.mode, d.mtime = tarfile.DIRTYPE, 0o755, int(time.time())
            t.addfile(d)
            f = tarfile.TarInfo(f"{entry}/desc")
            f.size, f.mode, f.mtime = len(desc.encode()), 0o644, int(time.time())
            t.addfile(f, io.BytesIO(desc.encode()))
            print(f"{name} {info['pkgver'][0]}")
    data = db.getvalue()
    for n in ("underlay.db", "underlay.db.tar.gz"):
        open(os.path.join(out, n), "wb").write(data)


if __name__ == "__main__":
    main()
