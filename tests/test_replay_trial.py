import runpy
import unittest
from pathlib import Path

replay = runpy.run_path(str(Path(__file__).resolve().parents[1] / "scripts/replay-trial.py"))


class MovementVariation(unittest.TestCase):
    def test_changes_only_first_round_horizontal_input_in_range(self):
        padding = [[0, 0]] * 2
        tape = [dict(inputs=padding + [[4, 0x5f], [5, 0xab], [6, 0]]),
                dict(inputs=[[7, 0]])]
        replay["hold_p2_direction"](tape, 1, 4, "right")
        self.assertEqual(tape[0]["inputs"], [[0, 0], [0, 128], [4, 0x9f], [5, 0xab], [6, 0]])
        self.assertEqual(tape[1]["inputs"], [[7, 0]])

    def test_down_preserves_horizontal_focus_and_attacks(self):
        tape = [dict(inputs=[[1, 27], [2, 0x5f], [3, 27], [4, 27]])]
        replay["hold_p2_direction"](tape, 2, 4, "right")
        replay["hold_p2_direction"](tape, 1, 3, "down")
        self.assertEqual(tape[0]["inputs"], [[1, 27], [2, 0x6f], [3, 0xab], [4, 0x9b]])

    def test_rejects_invalid_range_before_editing(self):
        tape = [dict(inputs=[[2, 3]])]
        for bounds in ((-1, 1), (0, 2), (1, 1), (1, 0)):
            with self.subTest(bounds=bounds), self.assertRaises(ValueError):
                replay["hold_p2_direction"](tape, *bounds, "right")
        self.assertEqual(tape[0]["inputs"], [[2, 3]])

    def test_release_focus_only_for_selected_updates(self):
        tape = [dict(inputs=[[1, 27], [2, 27], [3, 27]])]
        replay["hold_p2_direction"](tape, 1, 2, "right", unfocus=True)
        self.assertEqual(tape[0]["inputs"], [[1, 27], [2, 147], [3, 27]])


if __name__ == "__main__":
    unittest.main()
