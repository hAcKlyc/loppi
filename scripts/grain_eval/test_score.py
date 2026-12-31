"""Regression tests for paired accounting. No server or private data needed."""

import json
import tempfile
import unittest
from pathlib import Path

import score


class ScoringTests(unittest.TestCase):
    def test_visible_code_and_review_gate(self):
        self.assertEqual(
            score.normalize('```python\nprint("示例")\n```'),
            score.normalize('print("示例")'),
        )
        window = {"ok": True, "data": {"summary": "与图片无关", "transcript": ""}}
        packets = {}
        unknown = score.check("s19", {"required": []}, window, {}, packets)
        self.assertIsNone(unknown["passed"])
        review = {next(iter(packets)): {"errors": ["description"]}}
        rated = score.check("s19", {"required": []}, window, review, {})
        self.assertEqual(rated["passed"], 0)
        self.assertIsNone(rated["coverage"])

    def test_queue_retries_and_first_visible_preview(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "cases").mkdir()
            (root / "paid").mkdir()
            (root / "cases/w01.json").write_text(
                json.dumps({"kind": "workflow", "auto": True, "required": ["样品"]})
            )
            final = {
                "wire": 33300000,
                "first": 33800000,
                "done": 34000000,
                "us": 34100000,
                "equal": True,
                "state": "complete",
            }
            fee = {
                "input": 10,
                "cached": 0,
                "output": 15,
                "state": "reported",
                "nano": 70000,
            }
            earlier = [
                {"wire": 100, "code": "provider_http_429", "state": "pending"}
                for _ in range(3)
            ]
            for arm, attempts in (("A", [final]), ("G", earlier + [final])):
                result = {
                    "usage": [
                        {**fee, "state": "rejected", "nano": None}
                        for _ in attempts[:-1]
                    ]
                    + [fee],
                    "windows": [
                        {
                            "data": {
                                "body": "样品未发货。",
                                "auto": True,
                                "versions": 1,
                            },
                            "ok": True,
                            "attempts": attempts,
                            "us": 34100000,
                        }
                    ],
                }
                (root / f"paid/w01.1.{arm}.json").write_text(json.dumps(result))
            rows, _, detail = score.collect(root, {})
            self.assertEqual(len(detail), 5)
            self.assertEqual(rows[1]["wire"], 1)
            result["windows"][0]["attempts"][0]["code"] = "provider_transport"
            (root / "paid/w01.1.G.json").write_text(json.dumps(result))
            failed_connection, _, _ = score.collect(root, {})
            self.assertEqual(failed_connection[1]["wire"], 0)
            self.assertEqual(rows[1]["once"], 0)
            self.assertEqual(rows[1]["ok"], 1)
            self.assertEqual(rows[1]["retries"], 3)
            self.assertEqual(rows[1]["first"], 33.8)
            self.assertEqual(score.summarize(rows)["workflow"]["G"]["first_pairs"], 1)
            rows[1]["first"] = None
            self.assertEqual(score.summarize(rows)["workflow"]["A"]["first_pairs"], 0)


if __name__ == "__main__":
    unittest.main()
