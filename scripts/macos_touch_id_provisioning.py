#!/usr/bin/env python3
"""Prepare and verify the Arca Developer ID Keychain bundle configuration."""

import argparse
import datetime
import json
import plistlib
import re
import subprocess
import tempfile
from pathlib import Path

BUNDLE_ID = "dev.akei9.arca"
TEAM_ID = "UC6V9T73H7"
APPLICATION_ID = "com.apple.application-identifier"
TEAM_ENTITLEMENT = "com.apple.developer.team-identifier"
KEYCHAIN_GROUPS = "keychain-access-groups"
PROFILE_NAME = "embedded.provisionprofile"
SIGNING_REQUIREMENT = (
    f'identifier "{BUNDLE_ID}" and anchor apple generic'
    " and certificate 1[field.1.2.840.113635.100.6.2.6] exists"
    " and certificate leaf[field.1.2.840.113635.100.6.1.13] exists"
    f' and certificate leaf[subject.OU] = "{TEAM_ID}"'
)


def release_entitlements(profile, now):
    if TEAM_ID not in profile.get("TeamIdentifier", []):
        raise ValueError("The provisioning profile belongs to a different Apple team.")
    expiration = profile.get("ExpirationDate")
    if not isinstance(expiration, datetime.datetime) or expiration.replace(
        tzinfo=datetime.timezone.utc
    ) <= now:
        raise ValueError("The provisioning profile is expired or has no expiration.")
    if not profile.get("ProvisionsAllDevices") or profile.get("ProvisionedDevices"):
        raise ValueError("Use a Developer ID distribution provisioning profile.")
    entitled = profile.get("Entitlements", {})
    app_id = entitled.get(APPLICATION_ID, "")
    match = re.fullmatch(rf"([A-Z0-9]{{10}})\.{re.escape(BUNDLE_ID)}", app_id)
    if not match or match[1] not in profile.get("ApplicationIdentifierPrefix", []):
        raise ValueError("The provisioning profile is for a different macOS App ID.")
    if entitled.get(TEAM_ENTITLEMENT) != TEAM_ID or entitled.get("com.apple.security.get-task-allow"):
        raise ValueError("The provisioning profile does not authorize the release identity.")
    groups = entitled.get(KEYCHAIN_GROUPS, [])
    if app_id not in groups and f"{match[1]}.*" not in groups:
        raise ValueError("The provisioning profile does not authorize Arca's Keychain group.")
    return {APPLICATION_ID: app_id, TEAM_ENTITLEMENT: TEAM_ID, KEYCHAIN_GROUPS: [app_id]}


def tool_output(*command):
    return subprocess.check_output(command, stderr=subprocess.DEVNULL)


def read_profile(path):
    profile = plistlib.loads(tool_output("security", "cms", "-D", "-i", path))
    entitlements = release_entitlements(profile, datetime.datetime.now(datetime.timezone.utc))
    return profile, entitlements


def prepare(directory):
    profile = directory / PROFILE_NAME
    _, entitlements = read_profile(profile)
    entitlements_path = directory / "Entitlements.plist"
    entitlements_path.write_bytes(plistlib.dumps(entitlements))
    macos = {"entitlements": str(entitlements_path), "files": {PROFILE_NAME: str(profile)}}
    (directory / "tauri.touch-id.conf.json").write_text(
        json.dumps({"bundle": {"macOS": macos}}), encoding="utf-8"
    )


def verify(directory, bundle):
    embedded = bundle / "Contents" / PROFILE_NAME
    if embedded.read_bytes() != (directory / PROFILE_NAME).read_bytes():
        raise ValueError("The app did not embed the requested provisioning profile.")
    profile, expected = read_profile(embedded)
    tool_output("codesign", "--verify", "--deep", "--strict", f"-R={SIGNING_REQUIREMENT}", bundle)
    signed = plistlib.loads(
        tool_output("codesign", "--display", "--entitlements", "-", "--xml", bundle)
    )
    if any(signed.get(key) != value for key, value in expected.items()) or signed.get(
        "com.apple.security.get-task-allow"
    ):
        raise ValueError("The signed app does not have the expected release entitlements.")
    with tempfile.TemporaryDirectory(dir=directory) as certificates:
        prefix = Path(certificates) / "signer"
        tool_output("codesign", "--display", f"--extract-certificates={prefix}", bundle)
        leaf = Path(f"{prefix}0").read_bytes()
        if leaf not in profile.get("DeveloperCertificates", []):
            raise ValueError("The provisioning profile does not authorize the signing certificate.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--verify-bundle", type=Path)
    args = parser.parse_args()
    directory = args.directory.resolve()
    try:
        if args.verify_bundle is None:
            prepare(directory)
        else:
            verify(directory, args.verify_bundle)
    except (OSError, ValueError, TypeError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"Touch ID bundle configuration failed. {error}\n")


if __name__ == "__main__":
    main()
