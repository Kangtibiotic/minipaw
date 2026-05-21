from __future__ import annotations

from dataclasses import dataclass

from finpaw.llm import ChatClient


@dataclass(frozen=True)
class AdvisorReview:
    verdict: str
    reason: str
    hint: str
    raw: str

    @property
    def wants_retry(self) -> bool:
        return self.verdict == "retry" and bool(self.hint.strip())


class Advisor:
    def __init__(self, client: ChatClient):
        self.client = client

    def review(self, *, question: str, transcript: str, final_answer: str) -> AdvisorReview:
        system = (
            "You are a financial QA agent reviewer. You never call tools. "
            "You inspect the primary agent transcript and decide whether the final answer "
            "is complete, evidence-grounded, and cited. Use exactly this protocol:\n"
            "VERDICT: accept|retry\nREASON: <one short reason>\nHINT: <one concrete retry hint>\n"
            "If the answer lacks citations, relevant evidence, calculations, or direct answer, choose retry."
        )
        user = (
            f"QUESTION:\n{question}\n\n"
            f"PRIMARY_TRANSCRIPT:\n{transcript[-12000:]}\n\n"
            f"PRIMARY_FINAL:\n{final_answer}\n"
        )
        raw = self.client.chat(
            [{"role": "system", "content": system}, {"role": "user", "content": user}],
            max_tokens=800,
            temperature=0.0,
        )
        return parse_review(raw)


def parse_review(raw: str) -> AdvisorReview:
    verdict = "retry"
    reason = ""
    hint = ""
    for line in raw.splitlines():
        if line.startswith("VERDICT:"):
            value = line.split(":", 1)[1].strip().lower()
            verdict = value if value in {"accept", "retry"} else "retry"
        elif line.startswith("REASON:"):
            reason = line.split(":", 1)[1].strip()
        elif line.startswith("HINT:"):
            hint = line.split(":", 1)[1].strip()
    return AdvisorReview(verdict=verdict, reason=reason, hint=hint, raw=raw)
