"""Bump only Nimbra's version in the tracked manifest and lock, preserving all other bytes."""
import re
import subprocess
import sys
from pathlib import Path


def bumped(original, section, version):
    sections = re.split(rb"(?m)(^\[+[^\r\n]+?\]+\r?$)", original)
    matches = [
        idx + 1 for idx in range(1, len(sections), 2)
        if sections[idx].rstrip(b"\r") == section
        and re.search(rb'^name = "nimbra"\r?$', sections[idx + 1], re.M)
    ]
    if len(matches) != 1:
        raise ValueError(f"Expected one Nimbra entry in {section!r}")
    idx = matches[0]
    sections[idx], count = re.subn(rb'(?m)^version = "[^"\r\n]+"(?=\r?$)',
                                   b'version = "' + version + b'"', sections[idx])
    if count != 1:
        raise ValueError("Expected one package version in the Nimbra entry")
    return b"".join(sections)


def main(action, version):
    if action not in ("set", "check") or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        raise ValueError("Expected set|check and a release version")
    updates = {}
    for name, section in (("Cargo.toml", b"[package]"), ("Cargo.lock", b"[[package]]")):
        path = Path(name)
        original = subprocess.check_output(["git", "show", f"HEAD:{name}"])
        expected = bumped(original, section, version.encode("ascii"))
        if path.read_bytes() != (original if action == "set" else expected):
            raise ValueError(f"{name} differs from the tracked release inputs")
        updates[path] = expected
    if action == "set":
        for path, data in updates.items():
            path.write_bytes(data)


if __name__ == "__main__":
    main(*sys.argv[1:])
