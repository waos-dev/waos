#!/usr/bin/env python3
"""Writes WaOS's AltStore source, `altstore.json`, for one release: WaOS at that version, read from
its `.ipa`, as AltStore Classic and SideStore install it
(https://faq.altstore.io/developers/make-a-source).

People add the source by its URL, https://download.waos.app/altstore.json, which the release mirror
(`.github/workflows/mirror-release.yml`) keeps at the latest release's; each release's `.ipa` and
icon stay under its tag, where the source points.

The invariants an editor could break:
- `appPermissions` lists every entitlement the app's signature asks for and every usage
  description its Info.plist has: AltStore refuses to install an app whose source leaves one out
  (`VerifyAppOperation.swift` in altstoreio/AltStore).
- The source lists the latest version alone: AltStore compares the first version listed with the
  one installed, and needs no history (https://faq.altstore.io/developers/updating-apps).

    altstore_source.py --ipa WaOS.ipa --tag v0.9.0 --date 2026-12-01T10:00:00Z --out altstore.json

On macOS, whose `codesign` reads the entitlements; Python's standard library otherwise.
"""

import argparse
import json
import plistlib
import subprocess
import tempfile
import zipfile
from pathlib import Path

# Where each release's files are served (`mirror-release.yml`): <tag>/<file>.
DOWNLOADS = "https://download.waos.app/"
DESCRIPTION = (
    "Apps on demand. Secure. Fast. Efficient.\n\n"
    "WaOS runs apps that draw with the GPU and need nothing of a browser. Each app runs in its own "
    "sandbox with only what you allow it (files, network, camera, microphone), and one build runs "
    "on every platform WaOS runs on."
)


def main():
    arguments = parse_arguments()
    info, entitlements = read_app(arguments.ipa)
    version = info["CFBundleShortVersionString"]
    if arguments.tag != f"v{version}":
        raise SystemExit(f"{arguments.ipa} is WaOS {version}, not the release {arguments.tag}")
    release = f"{DOWNLOADS}{arguments.tag}/"
    source = {
        "name": "WaOS",
        # Read by AltStore before 2.0; later versions and SideStore name a source by its URL.
        "identifier": "dev.waos.altstore",
        "website": "https://waos.app",
        "iconURL": f"{release}{icon_name(version)}",
        "apps": [{
            "name": "WaOS",
            "bundleIdentifier": info["CFBundleIdentifier"],
            "developerName": "WaOS",
            "localizedDescription": DESCRIPTION,
            "iconURL": f"{release}{icon_name(version)}",
            "category": "utilities",
            "appPermissions": permissions(info, entitlements),
            "versions": [{
                "version": version,
                "buildVersion": info["CFBundleVersion"],
                "date": arguments.date,
                "downloadURL": f"{release}{ipa_name(version)}",
                "size": arguments.ipa.stat().st_size,
                "minOSVersion": info["MinimumOSVersion"],
            }],
        }],
    }
    arguments.out.write_text(json.dumps(source, indent=2, ensure_ascii=False) + "\n")


def parse_arguments():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--ipa", type=Path, required=True, help="WaOS's .ipa, as released")
    parser.add_argument("--tag", required=True, help="the release's tag, v<version>")
    parser.add_argument("--date", required=True, help="when it was released, in ISO 8601")
    parser.add_argument("--out", type=Path, required=True, help="the source file to write")
    return parser.parse_args()


def ipa_name(version):
    """The `.ipa`'s name on the release, as `release-app.yml` attaches it."""
    return f"WaOS-{version}-ios.ipa"


def icon_name(version):
    """The icon's name on the release, as `release-app.yml` attaches it."""
    return f"WaOS-{version}-icon.png"


def read_app(ipa):
    """The app's Info.plist, and the entitlements its signature asks for."""
    with tempfile.TemporaryDirectory() as folder, zipfile.ZipFile(ipa) as archive:
        archive.extractall(folder)
        (app,) = Path(folder, "Payload").glob("*.app")
        info = plistlib.loads((app / "Info.plist").read_bytes())
        return info, signed_entitlements(app)


def signed_entitlements(app):
    signed = subprocess.run(
        ["codesign", "--display", "--entitlements", "-", "--xml", str(app)],
        capture_output=True, check=True,
    ).stdout
    return plistlib.loads(signed) if signed.strip() else {}


def permissions(info, entitlements):
    """What AltStore checks the app against: each entitlement it asks for, and each usage
    description, by its Info.plist key, with the sentence the system shows."""
    return {
        "entitlements": sorted(entitlements),
        "privacy": {key: text for key, text in sorted(info.items())
                    if key.endswith("UsageDescription")},
    }


if __name__ == "__main__":
    main()
