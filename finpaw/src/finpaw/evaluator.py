from __future__ import annotations

import json
import re
from dataclasses import dataclass
from typing import Any

from finpaw.agent import AgentTrace


NUMBER_RE = re.compile(r"-?\d+(?:,\d{3})*(?:\.\d+)?%?")


@dataclass(frozen=True)
class Evaluation:
    verdict: str
    reasons: list[str]
    failure_mode: str
    answer_ok: bool
    citation_ok: bool


def evaluate(case: dict[str, Any], trace: AgentTrace) -> Evaluation:
    final = trace.final_answer or ""
    runtime_error = final.lower().startswith("runtime error:")
    answer_ok = answer_matches(case.get("answer", ""), final)
    citation_ok = has_correct_citation(case, final)
    reasons: list[str] = []

    if runtime_error:
        reasons.append("runtime_error")
    if not trace.tool_calls:
        reasons.append("no_tool_use")
    if trace.step_limit_reached:
        reasons.append("step_limit")
    if not answer_ok:
        reasons.append("answer_mismatch")
    if not citation_ok:
        reasons.append("missing_citation")
    if (
        trace.mode == "advisor"
        and trace.advisor_reviews
        and trace.advisor_reviews[-1].wants_retry
        and not (answer_ok and citation_ok)
    ):
        reasons.append("advisor_retry_failed")

    if not reasons:
        return Evaluation("Pass", [], "—", answer_ok, citation_ok)
    if runtime_error:
        return Evaluation("Fail", reasons, classify_failure(reasons, trace), answer_ok, citation_ok)
    if trace.tool_calls and ((answer_ok and not citation_ok) or (citation_ok and not answer_ok)):
        return Evaluation("Partial", reasons, classify_failure(reasons, trace), answer_ok, citation_ok)
    return Evaluation("Fail", reasons, classify_failure(reasons, trace), answer_ok, citation_ok)


def answer_matches(gold: str, pred: str) -> bool:
    gold_l = gold.lower()
    pred_l = pred.lower()
    if gold_l.strip().startswith("yes") or gold_l.strip().startswith("no"):
        expected = "yes" if gold_l.strip().startswith("yes") else "no"
        if expected not in pred_l[:160]:
            return False
        gold_nums = parse_numbers(gold)
        pred_nums = parse_numbers(pred)
        return len(gold_nums) == 0 or any(close(g, p) for g in gold_nums for p in pred_nums)

    gold_nums = parse_numbers(gold)
    pred_nums = parse_numbers(pred)
    if gold_nums:
        return any(close(g, p) for g in gold_nums for p in pred_nums)

    terms = [t for t in re.findall(r"[a-zA-Z]{4,}", gold_l) if t not in {"that", "with", "from"}]
    return bool(terms) and sum(1 for term in terms if term in pred_l) >= max(1, len(terms) // 2)


def has_correct_citation(case: dict[str, Any], final: str) -> bool:
    final_l = final.lower()
    for ev in case.get("evidence", []):
        doc = ev.get("doc_name") or ev.get("evidence_doc_name") or case.get("doc_name")
        page = str(ev.get("evidence_page_num"))
        patterns = [
            f"{doc}:{page}".lower(),
            f"{doc} page {page}".lower(),
            f"{doc} p.{page}".lower(),
        ]
        if any(pattern in final_l for pattern in patterns):
            return True
    return False


def parse_numbers(text: str) -> list[float]:
    out = []
    for raw in NUMBER_RE.findall(text):
        pct = raw.endswith("%")
        cleaned = raw.rstrip("%").replace(",", "")
        try:
            value = float(cleaned)
        except ValueError:
            continue
        out.append(value / 100.0 if pct else value)
    return out


def close(a: float, b: float) -> bool:
    candidates = {b, b * 1000.0, b / 1000.0, b * 100.0, b / 100.0}
    for c in candidates:
        tol = max(0.05, abs(a) * 0.025)
        if abs(a - c) <= tol:
            return True
    return False


def classify_failure(reasons: list[str], trace: AgentTrace) -> str:
    if "runtime_error" in reasons:
        return "runtime_error"
    if "no_tool_use" in reasons:
        return "no_tool_use"
    if "step_limit" in reasons:
        return "step_limit"
    if "advisor_retry_failed" in reasons:
        return "advisor_retry_failed"
    if "missing_citation" in reasons and "answer_mismatch" not in reasons:
        return "missing_citation"
    if any(call.tool == "calculate" for call in trace.tool_calls) and "answer_mismatch" in reasons:
        return "calculation_error"
    if "answer_mismatch" in reasons:
        return "answer_mismatch"
    return "retrieval_miss"


def record_to_json(record: dict[str, Any]) -> str:
    return json.dumps(record, ensure_ascii=False, sort_keys=True)
