from __future__ import annotations

import json
from dataclasses import dataclass, field
from typing import Any

from finpaw.advisor import Advisor, AdvisorReview
from finpaw.llm import ChatClient, Message
from finpaw.protocol import format_tool_result, parse_directive_with_repair
from finpaw.tools import CaseContext, FinanceTools


@dataclass
class ToolCall:
    step: int
    tool: str
    args: dict[str, Any]
    result: str


@dataclass
class AgentTrace:
    case_id: str
    mode: str
    final_answer: str
    steps: int
    tool_calls: list[ToolCall] = field(default_factory=list)
    events: list[str] = field(default_factory=list)
    advisor_reviews: list[AdvisorReview] = field(default_factory=list)
    raw_messages: list[Message] = field(default_factory=list)
    step_limit_reached: bool = False
    repair_count: int = 0
    invalid_count: int = 0
    seen_call_results: dict[str, str] = field(default_factory=dict, repr=False)

    def transcript_text(self) -> str:
        lines = [f"case_id={self.case_id}", f"mode={self.mode}"]
        lines.extend(self.events)
        for call in self.tool_calls:
            lines.append(
                f"tool step={call.step} name={call.tool} args={json.dumps(call.args, sort_keys=True)}\n{call.result}"
            )
        lines.append("final_answer:\n" + (self.final_answer or ""))
        return "\n\n".join(lines)


class FinanceAgent:
    def __init__(
        self,
        primary: ChatClient,
        tools: FinanceTools,
        *,
        max_steps: int,
        advisor: Advisor | None = None,
        advisor_max_calls: int = 1,
        protocol_repair: bool = False,
    ):
        self.primary = primary
        self.tools = tools
        self.max_steps = max_steps
        self.advisor = advisor
        self.advisor_max_calls = advisor_max_calls
        self.protocol_repair = protocol_repair

    def run(self, context: CaseContext, mode: str) -> AgentTrace:
        messages = self._initial_messages(context)
        trace = AgentTrace(case_id=context.case_id, mode=mode, final_answer="", steps=0)
        self._run_primary_loop(messages, trace)
        if mode == "advisor" and self.advisor is not None:
            self._run_advisor_retry(messages, trace, context)
        trace.raw_messages = messages
        return trace

    def _initial_messages(self, context: CaseContext) -> list[Message]:
        system = (
            "You are FinPaw, a financial QA tool-use agent. You must answer using tools. "
            "Your response must start with exactly one directive on the first line:\n"
            "CALL: tool_name {\"arg\": \"value\"}\n"
            "FINAL: answer with CITATION: doc_name:page_num\n\n"
            "Available tools:\n"
            "- list_case_docs {}: show the company and document for this case.\n"
            "- search_filings {\"query\": str, \"top_k\": int}: search evidence pages.\n"
            "- read_evidence {\"doc_name\": str, \"page_num\": int}: read a page.\n"
            "- calculate {\"expression\": str}: safely calculate arithmetic.\n\n"
            "Rules:\n"
            "1. Call at least one retrieval tool before FINAL.\n"
            "2. Use read_evidence before citing a page.\n"
            "3. For math, call calculate and keep intermediate values labeled.\n"
            "4. FINAL must include a direct answer and a CITATION like 3M_2018_10K:59.\n"
            "5. If read_evidence returns a metric_hint that directly answers the question, use it in FINAL.\n"
            "6. Never mention gold answers, hidden labels, or evaluator data."
        )
        doc = context.doc_info
        user = (
            f"case_id={context.case_id}\n"
            f"company={context.company}\n"
            f"doc_name={context.doc_name}\n"
            f"doc_type={doc.get('doc_type', '')}\n"
            f"doc_period={doc.get('doc_period', '')}\n"
            f"question={context.question}"
        )
        return [{"role": "system", "content": system}, {"role": "user", "content": user}]

    def _run_primary_loop(self, messages: list[Message], trace: AgentTrace) -> None:
        for _ in range(self.max_steps):
            trace.steps += 1
            try:
                response = self.primary.chat(messages, max_tokens=300, temperature=0.0)
            except Exception as err:
                trace.events.append(f"primary error step={trace.steps} error={type(err).__name__}: {err}")
                trace.final_answer = f"Runtime error: {type(err).__name__}: {err}"
                trace.step_limit_reached = True
                return
            trace.events.append(f"primary step={trace.steps} raw={response}")
            parsed = parse_directive_with_repair(response, repair=self.protocol_repair)
            directive = parsed.directive
            if parsed.repaired:
                trace.repair_count += 1
                trace.events.append(
                    f"protocol repair step={trace.steps} reason={parsed.reason} canonical={parsed.canonical}"
                )

            if directive.kind == "final":
                if self.protocol_repair and not self._has_required_evidence(trace):
                    trace.events.append(
                        f"protocol guard blocked early FINAL step={trace.steps} reason=missing_search_or_read"
                    )
                    messages.append({"role": "assistant", "content": response.splitlines()[0][:300]})
                    messages.append(
                        {
                            "role": "user",
                            "content": (
                                "Protocol guard: do not FINAL yet. You must first search and read evidence. "
                                + self._next_required_hint(trace)
                            ),
                        }
                    )
                    continue
                if self._looks_like_unrecovered_tool_error(directive.final, trace):
                    messages.append({"role": "assistant", "content": response.splitlines()[0][:300]})
                    messages.append(
                        {
                            "role": "user",
                            "content": (
                                "The last tool error is not a valid final answer. "
                                "Recover by using the evidence already read, or call another tool. "
                                "If read_evidence returned metric_hint lines, use those values directly. "
                                "Only FINAL when you can answer the finance question with a citation."
                            ),
                        }
                    )
                    continue
                messages.append({"role": "assistant", "content": response})
                trace.final_answer = self._with_runtime_citation(directive.final, trace)
                return
            if directive.kind == "call":
                args = directive.args or {}
                call_key = f"{directive.tool}:{json.dumps(args, sort_keys=True)}"
                messages.append(
                    {
                        "role": "assistant",
                        "content": f"CALL: {directive.tool} {json.dumps(args, sort_keys=True)}",
                    }
                )
                repeated = call_key in trace.seen_call_results
                result = trace.seen_call_results[call_key] if repeated else self.tools.call(directive.tool, args)
                if not repeated:
                    trace.tool_calls.append(
                        ToolCall(step=trace.steps, tool=directive.tool, args=args, result=result)
                    )
                    trace.seen_call_results[call_key] = result
                note = ""
                extra_lines = [
                    line
                    for line in response.splitlines()[1:]
                    if line.strip().startswith(("CALL:", "FINAL:"))
                ]
                if extra_lines:
                    note = (
                        "\nRuntime note: ignored extra directives in the same response. "
                        "Read the tool result and send exactly one next CALL or FINAL."
                    )
                if repeated:
                    note += (
                        "\nRuntime note: repeated tool call suppressed because the same result is already available. "
                        "Use the prior result to FINAL with citation, or call a different tool."
                    )
                if self.protocol_repair:
                    note += "\n" + self._next_required_after_tool(directive.tool, result, trace)
                messages.append(
                    {"role": "user", "content": format_tool_result(directive.tool, result) + note}
                )
                continue

            trace.invalid_count += 1
            trace.events.append(
                f"protocol invalid step={trace.steps} reason={directive.final}"
            )
            messages.append({"role": "assistant", "content": response.splitlines()[0][:300]})
            if self.protocol_repair:
                feedback = self._repair_feedback(directive.final, trace)
            else:
                feedback = (
                    "Protocol error: respond with exactly one CALL: tool_name {...} "
                    "or FINAL: answer with CITATION."
                )
            messages.append(
                {
                    "role": "user",
                    "content": feedback,
                }
            )

        trace.step_limit_reached = True
        trace.final_answer = "Session reached step limit."

    def _looks_like_unrecovered_tool_error(self, final: str, trace: AgentTrace) -> bool:
        if not trace.tool_calls:
            return False
        if not trace.tool_calls[-1].result.startswith("error="):
            return False
        lowered = final.lower()
        return any(term in lowered for term in ["error", "failed", "syntax", "try again"])

    def _with_runtime_citation(self, final: str, trace: AgentTrace) -> str:
        if "citation" in final.lower():
            return final
        for call in reversed(trace.tool_calls):
            if call.tool != "read_evidence":
                continue
            for line in call.result.splitlines():
                if line.startswith("citation="):
                    citation = line.split("=", 1)[1].strip()
                    trace.events.append(f"runtime citation appended citation={citation}")
                    return final.rstrip() + f" Citation: {citation}."
        return final

    def _has_required_evidence(self, trace: AgentTrace) -> bool:
        tools = [call.tool for call in trace.tool_calls]
        return "search_filings" in tools and "read_evidence" in tools

    def _next_required_hint(self, trace: AgentTrace) -> str:
        tools = [call.tool for call in trace.tool_calls]
        if "search_filings" not in tools:
            return (
                'NEXT_REQUIRED: CALL: search_filings {"query": "use key terms from the question", '
                '"top_k": 5}'
            )
        if "read_evidence" not in tools:
            citation = self._last_search_citation(trace)
            if citation:
                doc_name, page_num = citation
                return (
                    "NEXT_REQUIRED: CALL: read_evidence "
                    + json.dumps({"doc_name": doc_name, "page_num": page_num}, sort_keys=True)
                )
            return 'NEXT_REQUIRED: CALL: read_evidence {"doc_name": "doc from search result", "page_num": 1}'
        if any(call.tool == "read_evidence" for call in trace.tool_calls):
            return (
                'NEXT_REQUIRED: CALL: calculate {"expression": "numeric arithmetic"} if math is needed; '
                "otherwise FINAL with answer and CITATION."
            )
        return "NEXT_REQUIRED: use the latest tool result to choose the next CALL or FINAL."

    def _next_required_after_tool(self, tool: str, result: str, trace: AgentTrace) -> str:
        if tool == "list_case_docs":
            return (
                'NEXT_REQUIRED: CALL: search_filings {"query": "key terms from the question", '
                '"top_k": 5}'
            )
        if tool == "search_filings":
            citation = self._first_citation(result)
            if citation:
                doc_name, page_num = citation
                return (
                    "NEXT_REQUIRED: CALL: read_evidence "
                    + json.dumps({"doc_name": doc_name, "page_num": page_num}, sort_keys=True)
                )
            return self._next_required_hint(trace)
        if tool == "read_evidence":
            return (
                "NEXT_REQUIRED: If metric_hint/text directly answers the question, FINAL with answer "
                'and CITATION. If math is needed, CALL: calculate {"expression": "numeric arithmetic"}.'
            )
        if tool == "calculate":
            return "NEXT_REQUIRED: FINAL with the calculated answer and CITATION."
        return self._next_required_hint(trace)

    def _repair_feedback(self, reason: str, trace: AgentTrace) -> str:
        prefix = (
            "Protocol repair could not safely execute that output. "
            f"Reason: {reason}. "
            "Use exactly one valid directive with JSON args. "
        )
        if "unsafe calculate" in reason and any(call.tool == "read_evidence" for call in trace.tool_calls):
            return (
                prefix
                + "Do not repeat calculate(name = value) assignments. "
                + "If the read_evidence metric_hint/text already contains the requested value, "
                + "send FINAL with that value and CITATION. "
                + 'Only use calculate as CALL: calculate {"expression": "1577 / 1000"} for pure numeric arithmetic.'
            )
        return prefix + self._next_required_hint(trace)

    def _last_search_citation(self, trace: AgentTrace) -> tuple[str, int] | None:
        for call in reversed(trace.tool_calls):
            if call.tool == "search_filings":
                return self._first_citation(call.result)
        return None

    def _first_citation(self, text: str) -> tuple[str, int] | None:
        for line in text.splitlines():
            if "citation=" not in line:
                continue
            raw = line.split("citation=", 1)[1].split()[0]
            if ":" not in raw:
                continue
            doc_name, page = raw.rsplit(":", 1)
            try:
                return doc_name, int(page)
            except ValueError:
                continue
        return None

    def _run_advisor_retry(
        self, messages: list[Message], trace: AgentTrace, context: CaseContext
    ) -> None:
        for call_no in range(self.advisor_max_calls):
            assert self.advisor is not None
            review = self.advisor.review(
                question=context.question,
                transcript=trace.transcript_text(),
                final_answer=trace.final_answer,
            )
            trace.advisor_reviews.append(review)
            trace.events.append(
                f"advisor review {call_no + 1} verdict={review.verdict} reason={review.reason}"
            )
            if not review.wants_retry:
                return
            trace.events.append(f"advisor retry {call_no + 1} hint={review.hint}")
            if messages and messages[-1]["role"] != "assistant":
                messages.append(
                    {
                        "role": "assistant",
                        "content": trace.final_answer or "I need to revise the answer.",
                    }
                )
            messages.append(
                {
                    "role": "user",
                    "content": (
                        "ADVISOR_HINT:\n"
                        f"{review.hint}\n\n"
                        "Continue from the prior transcript. If needed, call tools again. "
                        "Then provide a corrected FINAL with CITATION."
                    ),
                }
            )
            trace.step_limit_reached = False
            trace.final_answer = ""
            self._run_primary_loop(messages, trace)
