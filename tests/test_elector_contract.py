"""The elector contract evernode bundles: TON's source with Everscale's changes, and TON's licence.

The folder holds TON's files at UPSTREAM_COMMIT. elector-code.fc carries Everscale's
changes, under a dated notice; undoing them must give TON's file byte for byte. The
folder pins no code hash, since a validator may replace the source; tests/test_compilers.py
compiles the bundled one with the shared toolchain.
"""

import hashlib
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
ELECTOR = ROOT / "evernode" / "vendor" / "elector"
# TON's commit the files come from, and the sha256 of its elector-code.fc, stdlib.fc and LICENSE.LGPL.
UPSTREAM_COMMIT = "99143587e6babb2e577eadea0fc741cb1b413fab"
UPSTREAM_DIGEST = "7b2d4811a43049d2cef33788a5a91d90e7ff69e80915d30755f382cfd221b534"
STDLIB_DIGEST = "2522b7757d2429a1bc647985817e853d699b86f8662aa957d6cbb1724b3611eb"
LICENSE_DIGEST = "2078bb075031b57f41ec1ade34f7efd69aee0b96d3e8b5c772c032f5653a0895"
# The licence asks a changed file to say that it was changed, and when (LGPL v2, section 2b).
NOTICE_LINES = (
    ";; Changed for Everscale on 2026-12-06: TON's crypto/smartcont/elector-code.fc (ton-blockchain/ton 99143587)\n"
    ";; with Everscale's changes, to process_new_stake, parse_complaint_prices and unpack_validator_descr.\n"
)
# Everscale's changes, as (TON's text, vendored text): a bid whose signature cell is not
# exactly 512 bits gets its stake back with reason 1, and two helpers are inline_ref.
EVERSCALE_CHANGES = (
    ("(int, int, int) parse_complaint_prices(cell info) inline {\n",
     "(int, int, int) parse_complaint_prices(cell info) inline_ref {\n"),
    ("(int, int) unpack_validator_descr(slice cs) inline {\n",
     "(int, int) unpack_validator_descr(slice cs) inline_ref {\n"),
    ("  var signature = cs~load_ref().begin_parse().preload_bits(512);\n"
     "  cs.end_parse();\n",
     "  var signature = cs~load_ref().begin_parse();\n"
     "  cs.end_parse();\n"
     "  if (signature.slice_bits() != 512) {\n"
     "    ;; malformed signature, return stake\n"
     "    return return_stake(s_addr, query_id, 1);\n"
     "  }\n"
     "  signature = signature.preload_bits(512);\n"),
)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


class ElectorContractTests(unittest.TestCase):
    def test_the_folder_is_tons_two_sources_and_pins_nothing(self):
        self.assertEqual(sorted(path.name for path in (ELECTOR / "contracts").iterdir()), ["elector-code.fc", "stdlib.fc"])
        self.assertEqual(digest(ELECTOR / "contracts" / "stdlib.fc"), STDLIB_DIGEST)
        self.assertFalse((ELECTOR / "PINNED.json").exists())

    def test_the_marked_changes_are_the_only_changes_from_tons_file(self):
        source = (ELECTOR / "contracts" / "elector-code.fc").read_text()
        self.assertTrue(source.startswith(NOTICE_LINES))
        upstream = source[len(NOTICE_LINES):]
        for original, changed in EVERSCALE_CHANGES:
            with self.subTest(change=changed.splitlines()[0]):
                self.assertEqual(upstream.count(changed), 1)
                upstream = upstream.replace(changed, original)
        self.assertEqual(hashlib.sha256(upstream.encode()).hexdigest(), UPSTREAM_DIGEST)

    def test_tons_licence_and_notice_go_with_the_code(self):
        self.assertEqual(digest(ELECTOR / "LICENSE"), LICENSE_DIGEST)
        notice = (ELECTOR / "NOTICE").read_text()
        for needed in (UPSTREAM_COMMIT, "Copyright 2017-2020 Telegram Systems LLP", "changed for Everscale",
                       "GNU Library General Public", "WITHOUT ANY WARRANTY", "not under evernode's GPL-3"):
            with self.subTest(needed=needed):
                self.assertIn(needed, " ".join(notice.split()))

    def test_the_package_ships_the_folder(self):
        self.assertIn("graft evernode/vendor/elector\n", (ROOT / "MANIFEST.in").read_text())


if __name__ == "__main__":
    unittest.main()
