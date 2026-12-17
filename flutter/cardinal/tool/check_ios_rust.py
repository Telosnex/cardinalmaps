#!/usr/bin/env python3
"""Check the Rust frameworks in a Cardinal IPA. Outside Xcode, set NM to llvm-nm."""

import argparse
import os
import re
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory
from zipfile import ZipFile


def symbols(binary, flags):
    nm = os.environ.get("NM", "nm")
    return set(subprocess.check_output([nm, flags, binary], text=True).splitlines())


def check(plugin, binary):
    exports = symbols(binary, "-gjU")
    internal = sum(name.startswith(("__R", "__ZN")) for name in exports)
    if internal:
        yield f"{internal} Rust symbols still exported"

    # Keep the shared dispatchers and every plugin-specific lookup in Dart.
    required = {
        "_frb_get_rust_content_hash",
        "_frb_pde_ffi_dispatcher_primary",
        "_frb_pde_ffi_dispatcher_sync",
        "_store_dart_post_cobject",
    }
    bindings = (
        Path(__file__).resolve().parents[2]
        / plugin
        / "lib/src/rust/frb_generated.io.dart"
    )
    lookups = re.findall(r"""['"](frbgen_\w+)['"]""", bindings.read_text())
    if not lookups:
        yield f"could not identify Dart lookups in {bindings}"
    required.update(f"_{name}" for name in lookups)
    for name in sorted(required - exports):
        yield f"missing {name}"

    # These unused rustix helpers survived in build 13. Routing uses statvfs
    # for free space, and Sparkle's bundled SQLite actually calls fstatfs.
    if plugin in ("geocoder", "routing"):
        for name in sorted(symbols(binary, "-uj") & {"_fstatfs", "_fstatvfs"}):
            yield f"still imports {name}"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ipa", type=Path)
    args = parser.parse_args()
    failed = False
    with ZipFile(args.ipa) as ipa, TemporaryDirectory() as directory:
        for plugin in ("geocoder", "routing", "sparkle", "speech"):
            name = f"{plugin}_flutter"
            binary = Path(directory) / name
            member = f"Payload/Runner.app/Frameworks/{name}.framework/{name}"
            if member not in ipa.namelist():
                print(f"Missing {member}")
                failed = True
                continue
            binary.write_bytes(ipa.read(member))
            issues = list(check(plugin, binary))
            print(
                f"{name} ({binary.stat().st_size:,} bytes): {', '.join(issues) or 'OK'}"
            )
            if issues:
                failed = True
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
