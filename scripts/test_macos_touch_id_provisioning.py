import datetime
import json
import plistlib
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import macos_touch_id_provisioning as provisioning


class ProvisioningTest(unittest.TestCase):
    def setUp(self):
        self.now = datetime.datetime.now(datetime.timezone.utc)
        self.prefix = "PREFIX1234"
        self.app_id = f"{self.prefix}.{provisioning.BUNDLE_ID}"
        self.profile = {
            "TeamIdentifier": [provisioning.TEAM_ID],
            "ApplicationIdentifierPrefix": [self.prefix],
            "ProvisionsAllDevices": True,
            "ExpirationDate": self.now + datetime.timedelta(days=1),
            "Entitlements": {
                provisioning.APPLICATION_ID: self.app_id,
                provisioning.TEAM_ENTITLEMENT: provisioning.TEAM_ID,
                provisioning.KEYCHAIN_GROUPS: [f"{self.prefix}.*"],
            },
        }

    def test_derives_one_explicit_group_from_the_profile(self):
        expected = provisioning.release_entitlements(self.profile, self.now)
        self.assertEqual(expected[provisioning.KEYCHAIN_GROUPS], [self.app_id])
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            with patch.object(provisioning, "read_profile", return_value=(self.profile, expected)):
                provisioning.prepare(directory)
            config = json.loads((directory / "tauri.touch-id.conf.json").read_text())
            macos = config["bundle"]["macOS"]
            self.assertEqual(
                plistlib.loads(Path(macos["entitlements"]).read_bytes()), expected
            )
            self.assertEqual(
                macos["files"][provisioning.PROFILE_NAME],
                str(directory / provisioning.PROFILE_NAME),
            )

    def test_verifies_xml_entitlements_and_the_profile_signing_certificate(self):
        expected = provisioning.release_entitlements(self.profile, self.now)
        certificate = b"fixture certificate"
        self.profile["DeveloperCertificates"] = [certificate]
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            bundle = directory / "Arca.app"
            profile = directory / provisioning.PROFILE_NAME
            embedded = bundle / "Contents" / provisioning.PROFILE_NAME
            embedded.parent.mkdir(parents=True)
            profile.write_bytes(b"fixture profile")
            embedded.write_bytes(profile.read_bytes())

            def codesign(*command):
                option = command[2]
                if option.startswith("--extract-certificates="):
                    prefix = option.removeprefix("--extract-certificates=")
                    self.assertEqual(command[3:], (bundle,))
                    Path(f"{prefix}0").write_bytes(certificate)
                if "--entitlements" in command:
                    self.assertIn("--xml", command)
                    return plistlib.dumps(expected, fmt=plistlib.FMT_XML)
                return b""

            with (
                patch.object(provisioning, "read_profile", return_value=(self.profile, expected)),
                patch.object(provisioning, "tool_output", side_effect=codesign) as verify_command,
            ):
                provisioning.verify(directory, bundle)
                verify_command.assert_any_call(
                    "codesign", "--display", "--entitlements", "-", "--xml", bundle
                )
                self.profile["DeveloperCertificates"] = [b"different certificate"]
                with self.assertRaisesRegex(ValueError, "does not authorize the signing certificate"):
                    provisioning.verify(directory, bundle)

    def test_rejects_wrong_team_expired_profile_and_device_bound_profile(self):
        invalid_top_level = {
            "TeamIdentifier": ["OTHERTEAM1"],
            "ExpirationDate": self.now,
            "ProvisionedDevices": ["fixture-device"],
        }
        for key, value in invalid_top_level.items():
            with self.subTest(key=key), self.assertRaises(ValueError):
                provisioning.release_entitlements({**self.profile, key: value}, self.now)

    def test_rejects_wrong_app_wrong_group_and_debug_entitlements(self):
        invalid_entitlements = {
            provisioning.APPLICATION_ID: f"{self.prefix}.other",
            provisioning.KEYCHAIN_GROUPS: [f"{self.prefix}.other"],
            "com.apple.security.get-task-allow": True,
        }
        for key, value in invalid_entitlements.items():
            changed = {**self.profile["Entitlements"], key: value}
            with self.subTest(key=key), self.assertRaises(ValueError):
                provisioning.release_entitlements(
                    {**self.profile, "Entitlements": changed}, self.now
                )
