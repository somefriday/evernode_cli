"""The elector contract evernode vendors: TON's source, with TON's licence and notice.

The folder holds TON's files at the pinned commit, unchanged, so every vendored file
must match its pinned digest. tests/test_compilers.py compiles it to the pinned code
hash with the shared toolchain.
"""

import hashlib
import json
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
ELECTOR = ROOT / "evernode" / "vendor" / "elector"
PINNED = json.loads((ELECTOR / "PINNED.json").read_text())
# TON's LICENSE.LGPL at the pinned commit.
LICENSE_DIGEST = "2078bb075031b57f41ec1ade34f7efd69aee0b96d3e8b5c772c032f5653a0895"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


class ElectorContractTests(unittest.TestCase):
    def test_every_source_is_the_pinned_one(self):
        self.assertEqual(sorted(PINNED["sourceDigests"]), sorted(PINNED["sources"]))
        for name, expected in PINNED["sourceDigests"].items():
            with self.subTest(source=name):
                self.assertEqual(digest(ELECTOR / name), expected)

    def test_the_elector_is_tons_unchanged(self):
        self.assertEqual(PINNED["sourceDigests"]["contracts/elector-code.fc"], PINNED["upstreamSourceDigest"])
        self.assertEqual(PINNED["upstreamCommit"], "99143587e6babb2e577eadea0fc741cb1b413fab")

    def test_tons_licence_and_notice_go_with_the_code(self):
        self.assertEqual(digest(ELECTOR / "LICENSE"), LICENSE_DIGEST)
        notice = (ELECTOR / "NOTICE").read_text()
        for needed in (PINNED["upstreamCommit"], "Copyright 2017-2020 Telegram Systems LLP",
                       "GNU Library General Public", "WITHOUT ANY WARRANTY", "not under evernode's GPL-3"):
            with self.subTest(needed=needed):
                self.assertIn(needed, " ".join(notice.split()))

    def test_the_package_ships_the_folder(self):
        self.assertIn("graft evernode/vendor/elector\n", (ROOT / "MANIFEST.in").read_text())


if __name__ == "__main__":
    unittest.main()
