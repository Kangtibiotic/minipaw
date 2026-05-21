from __future__ import annotations

import ast
import json
import math
import operator
import re
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable


TOKEN_RE = re.compile(r"[A-Za-z0-9_.$%-]+")


def tokenize(text: str) -> list[str]:
    return [t.lower() for t in TOKEN_RE.findall(text)]


@dataclass
class CaseContext:
    case_id: str
    company: str
    doc_name: str
    question: str
    doc_info: dict[str, Any]


class FinanceTools:
    def __init__(self, corpus_path: Path, docs_path: Path, context: CaseContext):
        self.context = context
        self.pages = [json.loads(line) for line in corpus_path.read_text().splitlines() if line]
        self.docs = [json.loads(line) for line in docs_path.read_text().splitlines() if line]
        self._idf = self._build_idf(self.pages)
        self._registry: dict[str, Callable[..., str]] = {
            "list_case_docs": self.list_case_docs,
            "search_filings": self.search_filings,
            "read_evidence": self.read_evidence,
            "calculate": self.calculate,
        }

    @property
    def tool_names(self) -> list[str]:
        return sorted(self._registry)

    def call(self, name: str, args: dict[str, Any]) -> str:
        func = self._registry.get(name)
        if func is None:
            return f"error=unknown_tool tool={name} available={','.join(self.tool_names)}"
        try:
            return func(**args)
        except TypeError as err:
            return f"error=bad_arguments detail={err}"
        except Exception as err:  # Keep agent loop alive and observable.
            return f"error=tool_exception detail={type(err).__name__}: {err}"

    def list_case_docs(self, **_: Any) -> str:
        doc = self.context.doc_info
        return "\n".join(
            [
                f"case_id={self.context.case_id}",
                f"company={self.context.company}",
                f"doc_name={self.context.doc_name}",
                f"doc_type={doc.get('doc_type', '')}",
                f"doc_period={doc.get('doc_period', '')}",
                "Use search_filings to find relevant evidence pages.",
            ]
        )

    def search_filings(self, query: str, top_k: int = 5, include_all_docs: bool = False) -> str:
        query_terms = tokenize(
            query
            + " "
            + self.context.question
            + " "
            + self.context.company
            + " "
            + self.context.doc_name
        )
        top_k = max(1, min(int(top_k), 8))
        scored: list[tuple[float, dict[str, Any]]] = []
        for page in self.pages:
            if not include_all_docs and page.get("doc_name") != self.context.doc_name:
                continue
            text = " ".join(
                [
                    page.get("doc_name", ""),
                    page.get("company", ""),
                    str(page.get("page_num", "")),
                    page.get("text", ""),
                ]
            )
            page_terms = tokenize(text)
            page_counts: dict[str, int] = {}
            for term in page_terms:
                page_counts[term] = page_counts.get(term, 0) + 1
            score = 0.0
            for term in query_terms:
                score += page_counts.get(term, 0) * self._idf.get(term, 1.0)
            if page.get("doc_name") == self.context.doc_name:
                score *= 2.0
            if page.get("company") == self.context.company:
                score *= 1.2
            if score > 0:
                scored.append((score, page))
        scored.sort(key=lambda item: item[0], reverse=True)
        if not scored:
            return "matches=0"
        lines = []
        for rank, (score, page) in enumerate(scored[:top_k], 1):
            snippet = compact(page.get("text", ""), 500)
            lines.append(
                f"rank={rank} score={score:.2f} citation={page['doc_name']}:{page['page_num']} "
                f"company={page.get('company','')}\n{snippet}"
            )
        return "\n---\n".join(lines)

    def read_evidence(self, doc_name: str, page_num: int) -> str:
        page_num = int(page_num)
        for page in self.pages:
            if page.get("doc_name") == doc_name and int(page.get("page_num", -1)) == page_num:
                text = page.get("text", "")
                hints = metric_hints(text, self.context.question)
                hint_block = ("\n".join(hints) + "\n") if hints else ""
                return (
                    f"citation={doc_name}:{page_num}\n"
                    f"company={page.get('company','')}\n"
                    f"{hint_block}"
                    f"text={compact(text, 2000)}"
                )
        return f"error=page_not_found doc_name={doc_name} page_num={page_num}"

    def calculate(self, expression: str) -> str:
        value = safe_eval(expression)
        if isinstance(value, float):
            rendered = f"{value:.6g}"
        else:
            rendered = str(value)
        return f"expression={expression}\nresult={rendered}"

    def _build_idf(self, pages: list[dict[str, Any]]) -> dict[str, float]:
        doc_count = max(1, len(pages))
        seen: dict[str, int] = {}
        for page in pages:
            terms = set(tokenize(page.get("text", "")))
            for term in terms:
                seen[term] = seen.get(term, 0) + 1
        return {term: math.log((doc_count + 1) / (count + 1)) + 1.0 for term, count in seen.items()}


def compact(text: str, max_chars: int) -> str:
    normalized = re.sub(r"\s+", " ", text).strip()
    if len(normalized) <= max_chars:
        return normalized
    return normalized[: max_chars - 3].rstrip() + "..."


def metric_hints(text: str, question: str) -> list[str]:
    normalized = re.sub(r"\s+", " ", text)
    q = question.lower()
    hints: list[str] = []
    if any(term in q for term in ["capital expenditure", "capex"]):
        match = re.search(
            r"Purchases of property, plant and equipment \(PP&E\)\s+\(?([\d,]+)\)?",
            normalized,
            re.I,
        )
        if match:
            hints.append(
                f"metric_hint=capital_expenditure amount_usd_millions={match.group(1).replace(',', '')}"
            )
    if any(term in q for term in ["ppne", "ppe", "property, plant"]):
        match = re.search(r"Property, plant and equipment net\s+([\d,]+)", normalized, re.I)
        if match:
            hints.append(f"metric_hint=net_ppne amount_usd_millions={match.group(1).replace(',', '')}")
    if any(term in q for term in ["revenue", "net sales", "sales"]):
        match = re.search(r"Net sales\s+\$?\s*([\d,]+)", normalized, re.I)
        if match:
            hints.append(f"metric_hint=net_sales amount_usd_millions={match.group(1).replace(',', '')}")
    if "total assets" in q:
        match = re.search(r"Total assets\s+\$?\s*([\d,]+)", normalized, re.I)
        if match:
            hints.append(f"metric_hint=total_assets amount_usd_millions={match.group(1).replace(',', '')}")
    if "net income" in q:
        match = re.search(r"Net income(?: attributable to [A-Za-z0-9 ]+)?\s+\$?\s*([\d,]+)", normalized, re.I)
        if match:
            hints.append(f"metric_hint=net_income amount_usd_millions={match.group(1).replace(',', '')}")
    return hints


ALLOWED_BINOPS = {
    ast.Add: operator.add,
    ast.Sub: operator.sub,
    ast.Mult: operator.mul,
    ast.Div: operator.truediv,
    ast.Pow: operator.pow,
}
ALLOWED_UNARY = {ast.UAdd: operator.pos, ast.USub: operator.neg}
ALLOWED_FUNCS = {"abs": abs, "round": round, "min": min, "max": max}


def safe_eval(expression: str) -> float | int:
    tree = ast.parse(expression, mode="eval")
    return _eval_node(tree.body)


def _eval_node(node: ast.AST) -> float | int:
    if isinstance(node, ast.Constant) and isinstance(node.value, (int, float)):
        return node.value
    if isinstance(node, ast.BinOp) and type(node.op) in ALLOWED_BINOPS:
        return ALLOWED_BINOPS[type(node.op)](_eval_node(node.left), _eval_node(node.right))
    if isinstance(node, ast.UnaryOp) and type(node.op) in ALLOWED_UNARY:
        return ALLOWED_UNARY[type(node.op)](_eval_node(node.operand))
    if isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id in ALLOWED_FUNCS:
        return ALLOWED_FUNCS[node.func.id](*[_eval_node(arg) for arg in node.args])
    raise ValueError(f"unsupported expression: {ast.dump(node)}")
