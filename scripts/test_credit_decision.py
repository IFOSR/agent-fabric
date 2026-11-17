import importlib.util
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("decision", ROOT / "scripts/resolve_credit_decision.py")
decision = importlib.util.module_from_spec(spec)
spec.loader.exec_module(decision)


class CreditDecisionTests(unittest.TestCase):
    def test_hard_gate_overrides_theoretical_limit(self):
        result = decision.resolve(decision.CASE)
        self.assertEqual(result["admission"], "拒绝新增授信")
        self.assertEqual(result["interestCoverageFailedYears"], ["2024", "2025"])
        self.assertEqual(result["operatingCashFlowFailedYears"], ["2024"])
        self.assertEqual(result["approvedIncrementalLimitCny"], "0")
        self.assertEqual(result["theoreticalLimitBeforeHardGatesCny"], "7100913259.46")
        self.assertEqual(result["operatingCashFlowCny"]["2024"], "-4724978931.84")
        report = decision.render_report(result)
        self.assertIn("拒绝新增授信；本次新增可批额度为 0 元", report)
        self.assertIn("中性基准假设", report)
        self.assertNotIn("待确认", report)

    def test_threshold_is_inclusive_at_one_point_five(self):
        case = dict(decision.CASE)
        case["interestCoverageInputs"] = {"2025": {"profitBeforeTaxCny": "50", "interestExpenseCny": "100"}}
        case["operatingCashFlowCny"] = {"2023": "1", "2024": "1", "2025": "1"}
        result = decision.resolve(case)
        self.assertEqual(result["interestCoverageFailedYears"], [])
        self.assertEqual(result["admission"], "通过硬门槛")

    def test_interest_coverage_is_recomputed_from_annual_report_raw_values(self):
        result = decision.resolve(decision.CASE)
        self.assertEqual(result["interestCoverage"]["2024"], "-11.0680")
        self.assertEqual(result["interestCoverage"]["2025"], "-6.6526")


if __name__ == "__main__":
    unittest.main()
