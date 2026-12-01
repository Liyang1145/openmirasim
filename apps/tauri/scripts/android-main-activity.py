#!/usr/bin/env python3
"""After `tauri android init`: replace the generated MainActivity with ours.

Keeps the generated package name; see apps/tauri/android/MainActivity.kt.in.
"""
import pathlib
import re
import sys

java_root = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "src-tauri/gen/android/app/src/main/java")
template = pathlib.Path(__file__).resolve().parent.parent / "android" / "MainActivity.kt.in"
found = list(java_root.rglob("MainActivity.kt"))
if len(found) != 1:
    sys.exit(f"expected one generated MainActivity.kt under {java_root}, found {len(found)}")
target = found[0]
match = re.search(r"^package\s+([\w.]+)", target.read_text(encoding="utf-8"), re.M)
if not match:
    sys.exit(f"no package line in {target}")
target.write_text(
    template.read_text(encoding="utf-8").replace("__PACKAGE__", match.group(1)),
    encoding="utf-8",
)
print(f"wrote {target} (package {match.group(1)})")
