from __future__ import annotations

import json
import ast
import re
from dataclasses import dataclass
from typing import Any


@dataclass(frozen=True)
class Directive:
    kind: str
    tool: str = ""
    args: dict[str, Any] | None = None
    final: str = ""


@dataclass(frozen=True)
class ParseResult:
    directive: Directive
    repaired: bool = False
    reason: str = ""
    canonical: str = ""


CALL_RE = re.compile(r"^CALL:\s*([a-zA-Z_]\w*)\s*(\{.*\})?\s*$", re.DOTALL)
FINAL_RE = re.compile(r"^FINAL:\s*(.*)$", re.DOTALL)
TOOL_NAMES = {"list_case_docs", "search_filings", "read_evidence", "calculate"}


def parse_directive(text: str) -> Directive:
    stripped = text.strip()
    first = stripped.splitlines()[0].strip() if stripped else ""
    if first.startswith("FINAL:"):
        match = FINAL_RE.match(stripped)
        return Directive(kind="final", final=(match.group(1).strip() if match else ""))

    if first.startswith("CALL:"):
        match = CALL_RE.match(first)
        if not match:
            return Directive(kind="invalid", final="malformed CALL directive")
        tool = match.group(1)
        raw_args = match.group(2) or "{}"
        try:
            args = json.loads(raw_args)
        except json.JSONDecodeError as err:
            return Directive(kind="invalid", final=f"invalid JSON args: {err}")
        if not isinstance(args, dict):
            return Directive(kind="invalid", final="CALL args must be a JSON object")
        return Directive(kind="call", tool=tool, args=args)

    return Directive(kind="invalid", final="response must start with CALL: or FINAL:")


def parse_directive_with_repair(text: str, *, repair: bool = False) -> ParseResult:
    directive = parse_directive(text)
    if directive.kind != "invalid" or not repair:
        return ParseResult(directive=directive, canonical=_canonical(directive))
    return _repair_directive(text, directive.final)


def _repair_directive(text: str, strict_error: str) -> ParseResult:
    stripped = _strip_code_fence(text.strip())
    if not stripped:
        return _invalid("empty response", strict_error)

    tool = _detect_tool(stripped)
    if not tool:
        return _invalid("no supported tool intent found", strict_error)
    if tool == "list_case_docs":
        return _repaired(tool, {}, "repaired bare list_case_docs call")
    if tool == "search_filings":
        return _repair_search_filings(stripped, strict_error)
    if tool == "read_evidence":
        return _repair_read_evidence(stripped, strict_error)
    if tool == "calculate":
        return _repair_calculate(stripped, strict_error)
    return _invalid(f"unsupported repaired tool={tool}", strict_error)


def _repair_search_filings(text: str, strict_error: str) -> ParseResult:
    query = _extract_key(text, "query")
    if not query:
        query = _bare_payload(text, "search_filings")
    top_k = _extract_key(text, "top_k") or "5"
    try:
        top_k_int = max(1, min(int(top_k), 8))
    except ValueError:
        top_k_int = 5
    query = _clean_value(query)
    if not query:
        return _invalid("search_filings repair needs a query", strict_error)
    return _repaired(
        "search_filings",
        {"query": query, "top_k": top_k_int},
        "repaired search_filings shorthand",
    )


def _repair_read_evidence(text: str, strict_error: str) -> ParseResult:
    citation = re.search(r"\bread_evidence\s*:\s*([A-Za-z0-9_.-]+)\s*:\s*(\d+)", text)
    if citation:
        return _repaired(
            "read_evidence",
            {"doc_name": citation.group(1), "page_num": int(citation.group(2))},
            "repaired read_evidence citation shorthand",
        )

    doc_name = _extract_key(text, "doc_name")
    page_num = _extract_key(text, "page_num")
    if not doc_name or not page_num:
        return _invalid("read_evidence repair needs doc_name and page_num", strict_error)
    try:
        page = int(_clean_value(page_num))
    except ValueError:
        return _invalid("read_evidence page_num must be an integer", strict_error)
    return _repaired(
        "read_evidence",
        {"doc_name": _clean_value(doc_name), "page_num": page},
        "repaired read_evidence non-json args",
    )


def _repair_calculate(text: str, strict_error: str) -> ParseResult:
    expression = _extract_key(text, "expression")
    if not expression:
        expression = _bare_payload(text, "calculate")
    expression = _normalize_expression(_clean_value(expression))
    if not expression:
        return _invalid("calculate repair needs an expression", strict_error)
    if not _is_safe_calculation_expression(expression):
        return _invalid("unsafe calculate expression; use numeric arithmetic only", strict_error)
    return _repaired(
        "calculate",
        {"expression": expression},
        "repaired calculate shorthand",
    )


def _detect_tool(text: str) -> str:
    first = text.splitlines()[0].strip()
    patterns = [
        r"^CALL:\s*([A-Za-z_]\w*)",
        r"^tool_name\s*:\s*([A-Za-z_]\w*)",
        r"^([A-Za-z_]\w*)\b\s*:?",
    ]
    for pattern in patterns:
        match = re.search(pattern, first)
        if match and match.group(1) in TOOL_NAMES:
            return match.group(1)
    match = re.search(r"\btool_name\s*:\s*([A-Za-z_]\w*)", text)
    if match and match.group(1) in TOOL_NAMES:
        return match.group(1)
    for name in TOOL_NAMES:
        if re.search(rf"\b{name}\b", text):
            return name
    return ""


def _extract_key(text: str, key: str) -> str:
    pattern = rf"['\"]?{re.escape(key)}['\"]?\s*[:=]\s*(\"[^\"]*\"|'[^']*'|[^,\n}}]+)"
    match = re.search(pattern, text)
    if not match:
        return ""
    return match.group(1).strip()


def _bare_payload(text: str, tool: str) -> str:
    first = text.splitlines()[0].strip()
    for prefix in (f"CALL: {tool}", f"tool_name: {tool}", tool):
        if first.startswith(prefix):
            payload = first[len(prefix) :].strip(" :")
            if payload and not payload.startswith("{"):
                return payload
    if tool == "search_filings":
        for line in text.splitlines()[1:]:
            value = line.strip()
            if value and not re.match(r"^(query|top_k)\s*[:=]", value):
                return value
    return ""


def _clean_value(value: str) -> str:
    value = value.strip().strip(",")
    if (value.startswith('"') and value.endswith('"')) or (
        value.startswith("'") and value.endswith("'")
    ):
        value = value[1:-1]
    return value.strip().strip("{}").strip()


def _normalize_expression(expression: str) -> str:
    expression = expression.replace("$", "")
    expression = re.sub(r"(?<=\d),(?=\d)", "", expression)
    expression = expression.replace("%", "/100")
    return expression.strip()


def _is_safe_calculation_expression(expression: str) -> bool:
    if not re.search(r"\d", expression):
        return False
    try:
        tree = ast.parse(expression, mode="eval")
    except SyntaxError:
        return False
    allowed_nodes = (
        ast.Expression,
        ast.Constant,
        ast.BinOp,
        ast.UnaryOp,
        ast.Add,
        ast.Sub,
        ast.Mult,
        ast.Div,
        ast.Pow,
        ast.UAdd,
        ast.USub,
        ast.Call,
        ast.Name,
        ast.Load,
    )
    allowed_funcs = {"abs", "round", "min", "max"}
    for node in ast.walk(tree):
        if not isinstance(node, allowed_nodes):
            return False
        if isinstance(node, ast.Name) and node.id not in allowed_funcs:
            return False
        if isinstance(node, ast.Call):
            if not isinstance(node.func, ast.Name) or node.func.id not in allowed_funcs:
                return False
    return True


def _strip_code_fence(text: str) -> str:
    if text.startswith("```"):
        lines = text.splitlines()
        if len(lines) >= 2 and lines[-1].strip() == "```":
            return "\n".join(lines[1:-1]).strip()
    return text


def _canonical(directive: Directive) -> str:
    if directive.kind == "call":
        return f"CALL: {directive.tool} {json.dumps(directive.args or {}, sort_keys=True)}"
    if directive.kind == "final":
        return "FINAL: " + directive.final
    return ""


def _repaired(tool: str, args: dict[str, Any], reason: str) -> ParseResult:
    directive = Directive(kind="call", tool=tool, args=args)
    return ParseResult(directive=directive, repaired=True, reason=reason, canonical=_canonical(directive))


def _invalid(reason: str, strict_error: str) -> ParseResult:
    return ParseResult(
        directive=Directive(kind="invalid", final=f"{reason}; strict parser: {strict_error}"),
        reason=reason,
    )


def format_tool_result(tool: str, result: str) -> str:
    return f"TOOL_RESULT {tool}:\n{result.strip()}"
