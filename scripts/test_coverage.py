import random
import unittest

from verify_coverage import SOURCES, intersect, report, subtract, synthetic, union


class RecordingCoverage(unittest.TestCase):
    def test_ten_hours_does_not_hide_nine_unknown(self):
        case = synthetic(10)
        case["evidence"]["microphone"]["ingested"] = [[0, 3_600_000]]
        result = report(case)
        self.assertEqual(result["status"], "fail")
        for source in ("microphone", "both"):
            data = result["full"][source]
            self.assertEqual(data["coverage"], 0.1)
            self.assertEqual(data["seconds"]["unknown"], 9*3600)
            self.assertEqual(data["meetings_over_10s"], 1)

    def test_offset_gaps(self):
        case = synthetic(1)
        case["window_ms"] = [0, 60_000]
        for source, start in zip(SOURCES, [5000, 20_000]):
            e = case["evidence"][source]
            e["ingested"] = [[0, start], [start+5000, 60_000]]
            e["gaps"] = [[start-500, start+2000], [start, start+5100]]
        data = report(case)["full"]
        for source in SOURCES:
            self.assertEqual(data[source]["coverage"], 55/60)
        self.assertEqual(data["both"]["coverage"], 50/60)
        self.assertEqual(data["both"]["seconds"]["known_gap"], 10)

    def test_expected_intersections_and_exclusions(self):
        case = synthetic(8)
        plan = case["plan"]
        plan.update(enabled=[[1000, 120000]], requested=[[0, 5000], [6000, 50000]],
                    awake=[[0, 20000], [25000, 40000]], schedule=[[0, 35000]], system=[])
        e = case["evidence"]["microphone"]
        e.update(ingested=[[0, 6000]], verified_before_cleanup=[[6000, 20000]],
                 playable=[[0, 5000]], journal=[[25000, 30000]], gaps=[[33000, 60000]])
        result = report(case)["full"]
        self.assertEqual(result["microphone"]["seconds"],
                         dict(expected=28, confirmed=18, known_gap=2, unknown=8))
        self.assertEqual(result["microphone"]["pending_journal_seconds"], 5)
        self.assertEqual(result["microphone"]["playable_seconds"], 4)
        self.assertIsNone(result["both"]["coverage"])
        case["plan"]["requested"] = []
        self.assertEqual(report(case)["status"], "not_applicable")
        del case["plan"]["awake"]
        self.assertEqual(report(case)["status"], "unverified")

    def test_injection_cannot_hide_loss_or_recovery(self):
        case = synthetic(8)
        case["injections"] = [dict(source="system", declared_ms=1000, interval_ms=[10000, 30000])]
        case["evidence"]["system"].update(
            ingested=[[0, 10000], [31000, case["window_ms"][1]]], gaps=[[10000, 31000]])
        data = report(case)
        self.assertEqual(data["recovery"][0]["delay_ms"], 1000)
        self.assertEqual(data["full"]["both"]["meetings_over_10s"], 1)
        self.assertEqual(data["normal"]["both"]["seconds"]["known_gap"], 1)
        self.assertEqual(data["status"], "pass")
        case["injections"][0]["declared_ms"] = 20000
        self.assertEqual(report(case)["status"], "unverified")
        case["injections"] = []
        case["diagnostics_truncated"] = True
        self.assertEqual(report(case)["status"], "unverified")

    def test_synthetic_duration_and_long_gap_budget(self):
        for hours in (8, 72):
            case = synthetic(hours)
            self.assertEqual(report(case)["status"], "pass")
            self.assertTrue(report(case)["synthetic"])
            case["evidence"]["system"].update(ingested=[[10001, case["window_ms"][1]]],
                                               gaps=[[0, 10001]])
            self.assertEqual(report(case)["status"], "fail")
            case["evidence"]["system"].update(ingested=[[5, case["window_ms"][1]]], gaps=[])
            self.assertEqual(report(case)["status"], "fail")

    def test_set_oracle(self):
        rng = random.Random(20261227)

        def points(intervals):
            return {i for start, end in intervals for i in range(start, end)}

        for _ in range(200):
            a, b = [[sorted(rng.sample(range(31), 2)) for _ in range(rng.randrange(7))]
                    for _ in range(2)]
            self.assertEqual(points(union(a)), points(a))
            self.assertEqual(points(intersect(union(a), union(b))), points(a) & points(b))
            self.assertEqual(points(subtract(union(a), union(b))), points(a) - points(b))
