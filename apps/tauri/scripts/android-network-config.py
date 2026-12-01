#!/usr/bin/env python3
"""After `tauri android init`: configure network security and normalize AndroidManifest.

Allows cleartext HTTP so Android clients can reach LAN Desktop Server Mode
(`http://192.168.x.x:4939`, `http://10.x.x.x:4939`, `http://172.16-31.x.x:4939`),
Android emulator host (`http://10.0.2.2:4939`), self-hosted servers, and loopback
gateway tunnels (`http://127.0.0.1:<port>`). Android's `network_security_config.xml`
does not support RFC1918 IP CIDR ranges in `<domain-config>`, so base cleartext is
enabled while the UI surfaces a security hint when connecting over non-LAN `http://`.

Also ensures `allowBackup="false"` and `<activity android:windowSoftInputMode="adjustResize">`
so `WindowInsetsCompat.Type.ime()` and `WindowInsetsAnimationCompat` fire reliably on API 28-35+.
"""
import pathlib
import re
import sys

root = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "src-tauri/gen/android/app/src/main")
xml_dir = root / "res" / "xml"
xml_dir.mkdir(parents=True, exist_ok=True)
(xml_dir / "network_security_config.xml").write_text(
    """<?xml version="1.0" encoding="utf-8"?>
<network-security-config>
    <base-config cleartextTrafficPermitted="true">
        <trust-anchors>
            <certificates src="system" />
        </trust-anchors>
    </base-config>
</network-security-config>
""",
    encoding="utf-8",
)
manifest = root / "AndroidManifest.xml"
text = manifest.read_text(encoding="utf-8")
if "android:networkSecurityConfig" not in text:
    text, n = re.subn(
        r"<application(?=\s|>)",
        '<application android:networkSecurityConfig="@xml/network_security_config"',
        text,
        count=1,
    )
    if n != 1:
        sys.exit("no <application> element in AndroidManifest.xml")
if "android:allowBackup" in text:
    text = re.sub(r'android:allowBackup="(?:true|false)"', 'android:allowBackup="false"', text, count=1)
else:
    text, n = re.subn(
        r"<application(?=\s|>)",
        '<application android:allowBackup="false"',
        text,
        count=1,
    )
    if n != 1:
        sys.exit("no <application> element in AndroidManifest.xml")

activity_matches = list(re.finditer(r"<activity(?=\s|>)[^>]*>", text, re.DOTALL))
if not activity_matches:
    sys.exit("no <activity> element in AndroidManifest.xml")

target_match = next(
    (m for m in activity_matches if "MainActivity" in m.group(0)),
    activity_matches[0],
)
activity_tag = target_match.group(0)
if "android:windowSoftInputMode" in activity_tag:
    updated_tag = re.sub(
        r'android:windowSoftInputMode="[^"]*"',
        'android:windowSoftInputMode="adjustResize"',
        activity_tag,
        count=1,
    )
else:
    updated_tag = re.sub(
        r"^<activity(?=\s|>)",
        '<activity android:windowSoftInputMode="adjustResize"',
        activity_tag,
        count=1,
    )
text = text[: target_match.start()] + updated_tag + text[target_match.end() :]

manifest.write_text(text, encoding="utf-8")
print(f"network security config written under {root}")
