"""Synthetic attribution regression tests. No model, network or recording access."""

import json
import unittest

from speaker_eval import ROOT, SOURCE, cases, demo, score


class SpeakerEvaluation(unittest.TestCase):
    def test_projection_uses_current_views_without_needing_git_history(self):
        rows = cases((ROOT / SOURCE).read_text(encoding='utf-8'))
        self.assertEqual(rows['manual'], dict(group=None, named=True))
        self.assertEqual(rows['9_of_300'], dict(group=None, named=True))
        for key in ('15_of_300', '15_of_600', '9_of_150'):
            self.assertEqual(rows[key], dict(group='g', named=True))
        for key in ('history_stale', 'history_without_observation'):
            self.assertEqual(rows[key], dict(group='g', named=True))
        for key in ('stale', 'no_observation'):
            self.assertEqual(rows[key], dict(group='g', named=False))

    def test_end_to_end_keeps_every_reference_opportunity(self):
        result = score(demo())
        self.assertEqual(result['acceptance'], 'unverified')
        before, after = result['before_ms'], result['visible_ms']
        self.assertEqual((before['C'], before['F']), (6000, 6000))
        self.assertEqual([after[k] for k in 'KCWRUF'], [35000, 3000, 3000, 29000, 9000, 3000])
        self.assertEqual(after['K'], after['C'] + after['W'] + after['R'])
        self.assertEqual(after['precision'], 1/3)
        self.assertEqual(after['coverage'], 9/44)
        self.assertEqual(after['unknown_rejection'], 2/3)
        self.assertEqual(result['changed_by_projection_ms'], {'C_to_R': 3000, 'F_to_unknown': 3000})
        self.assertEqual(result['visible_turns']['K'], 8)
        self.assertEqual(result['visible_turns']['U'], 3)
        self.assertEqual(result['other_ms']['overlap_named'], 3000)
        self.assertEqual(result['other_ms']['silence_named'], 3000)
        self.assertEqual(result['other_ms']['dual_track_single_speaker'], 3000)
        self.assertEqual(result['label_purity_single_speaker_per_track'], 28/41)
        self.assertEqual(result['stage_track_ms']['no_capture'], 3000)
        self.assertEqual(result['stage_track_ms']['no_label'], 3000)
        self.assertEqual(result['stage_track_ms']['short'], 1000)
        self.assertEqual(result['stage_track_ms']['long'], 16000)
        self.assertEqual(result['stage_track_ms']['unusable'], 3000)
        self.assertNotIn('references', json.dumps(result, allow_nan=False))

    def test_duplicate_tracks_and_partial_turns_cannot_hide_a_wrong_name(self):
        rows = demo()[:2]
        rows[1]['turn'] = 1
        self.assertEqual(score(rows)['visible_turns']['C'], 1)
        self.assertEqual(score(rows)['visible_ms']['correct'], .5)
        rows[0]['tracks']['system']['person'] = 2
        result = score(rows)
        self.assertEqual(result['other_ms']['conflicting_names'], 3000)
        self.assertEqual(result['visible_ms']['W'], 3000)
        self.assertEqual(result['visible_ms']['C'], 0)
        self.assertEqual(result['visible_turns']['W'], 1)

    def test_undefined_ratios_are_null(self):
        row = demo()[5]
        row.update(start_ms=0, end_ms=3000)
        metrics = score([row])['visible_ms']
        self.assertIsNone(metrics['correct'])
        self.assertIsNone(metrics['precision'])
        self.assertEqual(metrics['unknown_rejection'], 1)
        self.assertEqual(metrics['coverage'], 0)

    def test_many_windows_and_transitively_linked_meetings_are_one_cluster(self):
        row = demo()[0]
        rows = [dict(row, turn=i+1, start_ms=i*3, end_ms=(i+1)*3) for i in range(600)]
        rows += [dict(row, meeting=2), dict(row, meeting=2, turn=2, references=[-1],
                                             start_ms=3000, end_ms=6000),
                 dict(row, meeting=3, references=[-1])]
        requirements = score(rows)['sample_requirements']
        for kind in ('K', 'U', 'named'):
            self.assertEqual(requirements[kind]['clusters'], 1)
            self.assertTrue(requirements[kind]['insufficient_even_if_zero'])
        self.assertEqual(requirements['U']['minimum_if_zero_errors'], 598)
        self.assertEqual(requirements['named']['minimum_if_zero_errors'], 299)

    def test_invalid_or_missing_alignment_is_rejected(self):
        row = demo()[0]
        for invalid in ([], [row, row], [dict(row, start_ms=1)], [dict(row, references=[0])],
                        [dict(row, references=[1, 1])], [dict(row, tracks={})],
                        [dict(row, tracks={'system': dict(label=None, stage='no_label', person=1)})],
                        [dict(row, text='unexpected')], [row, dict(demo()[1], turn=1, references=[2])]):
            with self.assertRaises(ValueError):
                score(invalid)


if __name__ == '__main__':
    unittest.main()
