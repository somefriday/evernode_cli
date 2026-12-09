"""A DePool is ticked only after the elector has released the stake of its ended round: the kit's
DP_Held_Ended_Round, which the election runs and depool terminate both ask (ELECT-10, SETUP-10)."""

import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parents[1] / "evernode/vendor/ever-validator/scripts"
CURRENT = 1796690400  # the current set's start
NEXT = 1796691600
ENDED = 1796689200  # an earlier set's start: the election of a round that has ended
RELEASE = ENDED + 2400 + 134


def round_(elected, step, reason=0, id_=1):
    return {"id": str(id_), "supposedElectedAt": str(elected), "step": str(step), "completionReason": str(reason)}


@unittest.skipUnless(shutil.which("bash") and shutil.which("jq"), "Requires bash and jq")
class HeldEndedRoundTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        text = (SCRIPTS / "functions.shinc").read_text()
        start = text.index("function DP_Held_Ended_Round() {")
        cls.function = text[start: text.index("\n}\n", start) + 3]

    def held(self, rounds, past=((ENDED, RELEASE),), elector_ok=True, current=CURRENT, next_=NEXT, dapp=False, raw=None):
        """Run the rule on ROUNDS (a list, as evernode reads them, or a dict, as getRounds answers), or on
        RAW, the DePool's answer as text; PAST is the elector's list of the elections whose stakes it holds."""
        listed = json.dumps({"past_elections": [{"id": hex(i), "unfreeze_at": str(at)}  # as the elector lists them
                                                for i, at in past]})
        p34 = json.dumps({"p34": {"utime_since": current}}) if current else "{}"
        p36 = json.dumps({"p36": {"utime_since": next_}}) if next_ else "{}"
        with tempfile.TemporaryDirectory() as temporary:
            case = Path(temporary) / "case.sh"
            case.write_text(
                "set +u\n"
                'log_error_stack() { echo "$@" >&2; }\n'
                + (f"Get_Elector_Past_Elections() {{ echo '{listed}'; }}\n" if elector_ok
                   else "Get_Elector_Past_Elections() { return 1; }\n")
                + f"config() {{ case \"$*\" in *34*) echo '{p34}';; *36*) echo '{p36}';; esac; }}\n"
                + f"FORCE_USE_DAPP={'true' if dapp else 'false'}\nCALL_CONS=config\nCALL_CLI=config\n"
                + self.function
                + 'DP_Held_Ended_Round "$1"; echo "rc=$?"\n'
            )
            answer = json.dumps({"rounds": rounds}) if raw is None else raw
            result = subprocess.run(["bash", str(case), answer], capture_output=True,
                                    text=True, stdin=subprocess.DEVNULL, timeout=30)
        lines = result.stdout.splitlines()
        return lines[-1], lines[:-1]

    def test_an_ended_round_the_elector_still_holds_is_named_with_its_release(self):
        for step in (4, 6):
            with self.subTest(step=step):
                self.assertEqual(self.held([round_(ENDED, step)]), ("rc=0", [f"{ENDED} {RELEASE}"]))

    def test_rounds_it_does_not_hold_back_are_not_named(self):
        cases = {
            "released: the elector lists the round no more": ([round_(ENDED, 6)], ()),
            "validating in the current set": ([round_(CURRENT, 6)], ((CURRENT, NEXT + 600),)),
            "elected for the next set": ([round_(NEXT, 4)], ((NEXT, NEXT + 1800),)),
            "lost its election": ([round_(ENDED, 6, reason=6)], ((ENDED, RELEASE),)),
            "completed": ([round_(ENDED, 9)], ((ENDED, RELEASE),)),
        }
        for label, (rounds, past) in cases.items():
            with self.subTest(label):
                self.assertEqual(self.held(rounds, past=past), ("rc=0", [""]))

    def test_of_two_held_rounds_the_one_released_last_is_named(self):
        earlier = ENDED - 1200
        rounds = {"1": round_(earlier, 6, id_=1), "2": round_(ENDED, 6, id_=2)}
        past = ((earlier, RELEASE - 1200), (ENDED, RELEASE))
        self.assertEqual(self.held(rounds, past=past), ("rc=0", [f"{ENDED} {RELEASE}"]))

    def test_the_sets_are_read_from_either_source(self):
        self.assertEqual(self.held([round_(ENDED, 6)], dapp=True), ("rc=0", [f"{ENDED} {RELEASE}"]))
        self.assertEqual(self.held([round_(ENDED, 6)], next_=0), ("rc=0", [f"{ENDED} {RELEASE}"]))

    def test_rounds_that_cannot_be_read_are_an_error(self):
        for raw in ("", "{}", '{"Error": "the DePool could not be run"}', "not json"):
            with self.subTest(raw=raw):
                self.assertEqual(self.held(None, raw=raw)[0], "rc=1")

    def test_an_elector_or_a_set_that_cannot_be_read_is_an_error(self):
        self.assertEqual(self.held([round_(ENDED, 6)], elector_ok=False)[0], "rc=1")
        self.assertEqual(self.held([round_(ENDED, 6)], current=0)[0], "rc=1")


class ElectionRunTests(unittest.TestCase):
    def test_the_run_asks_before_it_builds_the_tick(self):
        text = (SCRIPTS / "prepare_elections.sh").read_text()
        asked = text.index('DP_Held_Ended_Round "$Depool_Rounds_Info"')
        self.assertLess(text.index('Depool_Rounds_Info="$(Get_DP_Rounds "$Depool_addr")"'), asked)
        self.assertLess(asked, text.index("# Make boc message to tik depool"))


if __name__ == "__main__":
    unittest.main()
