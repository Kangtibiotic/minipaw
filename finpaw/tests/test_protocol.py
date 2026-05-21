import unittest

from finpaw.advisor import parse_review
from finpaw.agent import AgentTrace, ToolCall
from finpaw.evaluator import answer_matches, evaluate
from finpaw.bench.report import aggregate, primary_model
from finpaw.protocol import parse_directive, parse_directive_with_repair
from finpaw.tools import safe_eval


class ProtocolTests(unittest.TestCase):
    def test_parse_call_directive(self):
        directive = parse_directive('CALL: search_filings {"query": "capex", "top_k": 3}')
        self.assertEqual(directive.kind, "call")
        self.assertEqual(directive.tool, "search_filings")
        self.assertEqual(directive.args, {"query": "capex", "top_k": 3})

    def test_parse_final_directive(self):
        directive = parse_directive("FINAL: answer CITATION: 3M_2018_10K:59")
        self.assertEqual(directive.kind, "final")
        self.assertIn("CITATION", directive.final)

    def test_repair_search_filings_multiline(self):
        parsed = parse_directive_with_repair("search_filings:\nquery=Amcor\ntop_k=5", repair=True)
        self.assertTrue(parsed.repaired)
        self.assertEqual(parsed.directive.tool, "search_filings")
        self.assertEqual(parsed.directive.args, {"query": "Amcor", "top_k": 5})

    def test_repair_read_evidence_non_json_call(self):
        parsed = parse_directive_with_repair(
            "CALL: read_evidence {doc_name=AMCOR_2023_10K, page_num=12}",
            repair=True,
        )
        self.assertTrue(parsed.repaired)
        self.assertEqual(parsed.directive.tool, "read_evidence")
        self.assertEqual(parsed.directive.args, {"doc_name": "AMCOR_2023_10K", "page_num": 12})

    def test_repair_read_evidence_citation_shorthand(self):
        parsed = parse_directive_with_repair("read_evidence: 3M_2018_10K:59", repair=True)
        self.assertTrue(parsed.repaired)
        self.assertEqual(parsed.directive.args, {"doc_name": "3M_2018_10K", "page_num": 59})

    def test_repair_read_evidence_json_with_trailing_text(self):
        parsed = parse_directive_with_repair(
            'CALL: read_evidence {"doc_name": "AMCOR_2022_8K_dated-2022-07-01", "page_num": 1}: text',
            repair=True,
        )
        self.assertTrue(parsed.repaired)
        self.assertEqual(
            parsed.directive.args,
            {"doc_name": "AMCOR_2022_8K_dated-2022-07-01", "page_num": 1},
        )

    def test_repair_calculate_tool_name(self):
        parsed = parse_directive_with_repair('tool_name: calculate {expression="1+2"}', repair=True)
        self.assertTrue(parsed.repaired)
        self.assertEqual(parsed.directive.tool, "calculate")
        self.assertEqual(parsed.directive.args, {"expression": "1+2"})

    def test_repair_rejects_non_numeric_calculate(self):
        parsed = parse_directive_with_repair(
            "CALL: calculate {expression=total_revenue} - {expression=operating_expenses}",
            repair=True,
        )
        self.assertFalse(parsed.repaired)
        self.assertEqual(parsed.directive.kind, "invalid")
        self.assertIn("numeric", parsed.directive.final)

    def test_safe_eval_basic_math(self):
        self.assertEqual(safe_eval("(1577 / 1000)"), 1.577)
        self.assertEqual(safe_eval("round(34.229 / 46.455, 4)"), 0.7368)

    def test_numeric_answer_match_with_units(self):
        self.assertTrue(answer_matches("$1577.00", "The value is $1,577 million."))
        self.assertTrue(answer_matches("$8.70", "The answer is 8.738 billion."))

    def test_parse_advisor_review(self):
        review = parse_review("VERDICT: retry\nREASON: missing citation\nHINT: read page 59")
        self.assertTrue(review.wants_retry)
        self.assertEqual(review.reason, "missing citation")

    def test_report_helpers_use_recorded_model(self):
        records = [
            {
                "verdict": "Pass",
                "tool_calls_total": 2,
                "advisor_reviews": 0,
                "advisor_retries": 0,
                "primary_model": "gemma3-1b-it",
            },
            {
                "verdict": "Partial",
                "tool_calls_total": 4,
                "advisor_reviews": 1,
                "advisor_retries": 1,
            },
        ]
        self.assertEqual(primary_model(records), "gemma3-1b-it")
        self.assertEqual(aggregate(records)["score"], 75.0)

    def test_runtime_error_is_fail(self):
        trace = AgentTrace(
            case_id="case",
            mode="advisor",
            final_answer="Runtime error: HTTP 400",
            steps=2,
            tool_calls=[ToolCall(step=1, tool="search_filings", args={}, result="x")],
        )
        result = evaluate({"answer": "400", "evidence": []}, trace)
        self.assertEqual(result.verdict, "Fail")
        self.assertEqual(result.failure_mode, "runtime_error")


if __name__ == "__main__":
    unittest.main()
