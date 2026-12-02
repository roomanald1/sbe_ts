import sys
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import financial


class FinancialPositionAnalysisTests(unittest.TestCase):
    def analyze(self, positions):
        with patch.object(
            financial,
            "source",
            return_value=(
                {"positions": positions, "trade_count": len(positions)},
                {"status": "FIXTURE"},
            ),
        ):
            return financial.positions()

    def test_flat_position_may_have_no_entry_price(self):
        result = self.analyze([
            {
                "symbol": "BNB-USDT",
                "quantity": 0,
                "average_entry_price": None,
                "realized_pnl": -0.02,
                "fees_paid": 0.01,
            }
        ])

        quote = result["by_inferred_quote"]["USDT"]
        self.assertEqual(quote["flat_positions"], 1)
        self.assertEqual(quote["realized_pnl"], -0.02)
        self.assertEqual(quote["fees_paid"], 0.01)

    def test_open_position_still_requires_entry_price(self):
        with self.assertRaisesRegex(ValueError, "Expected numeric financial value"):
            self.analyze([
                {
                    "symbol": "BNB-USDT",
                    "quantity": 1,
                    "average_entry_price": None,
                    "realized_pnl": 0,
                    "fees_paid": 0,
                }
            ])


if __name__ == "__main__":
    unittest.main()
