from __future__ import annotations

import json
import time
from pathlib import Path
from typing import Any

from finpaw.advisor import Advisor
from finpaw.agent import FinanceAgent
from finpaw.config import ROOT, Settings
from finpaw.evaluator import evaluate, record_to_json
from finpaw.llm import ChatClient
from finpaw.tools import CaseContext, FinanceTools


def run_benchmark(
    suite: str,
    mode: str,
    name: str,
    *,
    limit: int | None = None,
    ids: list[str] | None = None,
) -> None:
    settings = Settings.from_env()
    suite_dir = ROOT / "data" / suite
    if not (suite_dir / "cases.jsonl").exists():
        raise SystemExit(f"missing suite data: {suite_dir}; run prepare first")
    if mode == "advisor" and not settings.deepseek_api_key:
        raise SystemExit("advisor mode requires FINPAW_DEEPSEEK_API_KEY in .env")

    cases = load_cases(suite_dir / "cases.jsonl", limit=limit, ids=ids)
    docs = {row["doc_name"]: row for row in read_jsonl(suite_dir / "docs.jsonl")}
    run_dir = ROOT / "runs" / name
    transcripts_dir = run_dir / "transcripts"
    transcripts_dir.mkdir(parents=True, exist_ok=True)

    primary = ChatClient(
        settings.primary_base_url,
        settings.primary_model,
        provider="llamacpp",
        timeout_s=240,
    )
    advisor_client = None
    if mode == "advisor":
        advisor_client = Advisor(
            ChatClient(
                settings.deepseek_base_url,
                settings.deepseek_model,
                api_key=settings.deepseek_api_key,
                provider="deepseek",
                timeout_s=300,
            )
        )

    records: list[dict[str, Any]] = []
    print(f"running {len(cases)} cases -> {run_dir}")
    for idx, case in enumerate(cases, 1):
        started = time.monotonic()
        cid = case["financebench_id"]
        print(f"[{idx:3d}/{len(cases)}] {cid} ... ", end="", flush=True)
        context = CaseContext(
            case_id=cid,
            company=case["company"],
            doc_name=case["doc_name"],
            question=case["question"],
            doc_info=docs.get(case["doc_name"], {}),
        )
        tools = FinanceTools(suite_dir / "corpus.jsonl", suite_dir / "docs.jsonl", context)
        agent = FinanceAgent(
            primary,
            tools,
            max_steps=settings.max_agent_steps,
            advisor=advisor_client,
            advisor_max_calls=settings.advisor_max_calls_per_task,
            protocol_repair=settings.protocol_repair,
        )
        try:
            trace = agent.run(context, mode)
            err = ""
        except Exception as exc:
            trace = None
            err = f"{type(exc).__name__}: {exc}"

        elapsed = round(time.monotonic() - started, 1)
        if trace is None:
            record = error_record(case, mode, elapsed, err, settings)
            transcript = f"error={err}\n"
        else:
            evaluation = evaluate(case, trace)
            record = {
                "id": cid,
                "company": case["company"],
                "doc_name": case["doc_name"],
                "question_type": case.get("question_type"),
                "question_reasoning": case.get("question_reasoning"),
                "question": case["question"],
                "gold_answer": case.get("answer"),
                "mode": mode,
                "primary_model": settings.primary_model,
                "primary_base_url": settings.primary_base_url,
                "advisor_model": settings.deepseek_model if mode == "advisor" else "",
                "protocol_repair": settings.protocol_repair,
                "elapsed_s": elapsed,
                "verdict": evaluation.verdict,
                "reasons": evaluation.reasons,
                "failure_mode": evaluation.failure_mode,
                "answer_ok": evaluation.answer_ok,
                "citation_ok": evaluation.citation_ok,
                "tool_calls_total": len(trace.tool_calls),
                "tool_call_sequence": [call.tool for call in trace.tool_calls],
                "repair_count": trace.repair_count,
                "invalid_count": trace.invalid_count,
                "advisor_reviews": len(trace.advisor_reviews),
                "advisor_retries": sum(1 for review in trace.advisor_reviews if review.wants_retry),
                "final_answer": trace.final_answer,
            }
            transcript = render_transcript(case, trace, record)
        records.append(record)
        (transcripts_dir / f"{cid}.log").write_text(transcript)
        with (run_dir / "results.jsonl").open("a") as f:
            f.write(record_to_json(record) + "\n")
        print(
            f"{record['verdict']} ({record['tool_calls_total']} tools, {elapsed}s) "
            f"reasons={record['reasons'] or '—'}"
        )

    write_summary(run_dir, records, settings, suite)
    print(f"\ndone. summary: {run_dir / 'summary.md'}")


def load_cases(path: Path, *, limit: int | None, ids: list[str] | None) -> list[dict[str, Any]]:
    rows = read_jsonl(path)
    if ids:
        wanted = set(ids)
        rows = [row for row in rows if row["financebench_id"] in wanted]
    if limit:
        rows = rows[:limit]
    return rows


def read_jsonl(path: Path) -> list[dict[str, Any]]:
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def error_record(
    case: dict[str, Any], mode: str, elapsed: float, err: str, settings: Settings
) -> dict[str, Any]:
    return {
        "id": case["financebench_id"],
        "company": case["company"],
        "doc_name": case["doc_name"],
        "question_type": case.get("question_type"),
        "question_reasoning": case.get("question_reasoning"),
        "question": case["question"],
        "gold_answer": case.get("answer"),
        "mode": mode,
        "primary_model": settings.primary_model,
        "primary_base_url": settings.primary_base_url,
        "advisor_model": settings.deepseek_model if mode == "advisor" else "",
        "protocol_repair": settings.protocol_repair,
        "elapsed_s": elapsed,
        "verdict": "Fail",
        "reasons": ["runtime_error"],
        "failure_mode": "runtime_error",
        "answer_ok": False,
        "citation_ok": False,
        "tool_calls_total": 0,
        "tool_call_sequence": [],
        "repair_count": 0,
        "invalid_count": 0,
        "advisor_reviews": 0,
        "advisor_retries": 0,
        "final_answer": err,
    }


def render_transcript(case: dict[str, Any], trace, record: dict[str, Any]) -> str:
    lines = [
        f"id={case['financebench_id']}",
        f"company={case['company']}",
        f"doc_name={case['doc_name']}",
        f"question={case['question']}",
        "",
        "== events ==",
    ]
    lines.extend(trace.events)
    lines.append("")
    lines.append("== tool calls ==")
    for call in trace.tool_calls:
        lines.append(f"CALL step={call.step} tool={call.tool} args={json.dumps(call.args, ensure_ascii=False)}")
        lines.append(call.result)
    if trace.advisor_reviews:
        lines.append("")
        lines.append("== advisor ==")
        for review in trace.advisor_reviews:
            lines.append(review.raw)
    lines.extend(["", "== final ==", trace.final_answer, "", "== evaluation ==", json.dumps(record, ensure_ascii=False, indent=2)])
    return "\n".join(lines)


def write_summary(run_dir: Path, records: list[dict[str, Any]], settings: Settings, suite: str) -> None:
    total = len(records)
    passes = sum(1 for row in records if row["verdict"] == "Pass")
    partials = sum(1 for row in records if row["verdict"] == "Partial")
    fails = sum(1 for row in records if row["verdict"] == "Fail")
    score = round(100 * (passes + 0.5 * partials) / max(1, total), 1)
    repairs = sum(int(row.get("repair_count", 0)) for row in records)
    invalids = sum(int(row.get("invalid_count", 0)) for row in records)
    by_mode: dict[str, int] = {}
    by_type: dict[str, dict[str, int]] = {}
    for row in records:
        by_mode[row["failure_mode"]] = by_mode.get(row["failure_mode"], 0) + (row["verdict"] != "Pass")
        qtype = row.get("question_type") or "unknown"
        bucket = by_type.setdefault(qtype, {"N": 0, "Pass": 0, "Partial": 0, "Fail": 0})
        bucket["N"] += 1
        bucket[row["verdict"]] += 1

    lines = [
        f"# finpaw: {suite} {records[0]['mode'] if records else ''} run",
        "",
        f"- Run: {run_dir.name}",
        f"- Primary model: {records[0].get('primary_model', settings.primary_model) if records else settings.primary_model}",
        f"- Primary base URL: {records[0].get('primary_base_url', settings.primary_base_url) if records else settings.primary_base_url}",
        f"- Advisor model: {records[0].get('advisor_model') or '(disabled)' if records else '(disabled)'}",
        f"- Protocol repair: {int(records[0].get('protocol_repair', settings.protocol_repair)) if records else int(settings.protocol_repair)}",
        f"- Cases: {total}",
        f"- Pass: {passes}",
        f"- Partial: {partials}",
        f"- Fail: {fails}",
        f"- Score (Pass + 0.5*Partial): **{score}/100**",
        f"- Avg tool calls: {sum(row['tool_calls_total'] for row in records) / max(1, total):.1f}",
        f"- Repairs: {repairs} ({repairs / max(1, total):.1f}/case)",
        f"- Invalid outputs: {invalids} ({invalids / max(1, total):.1f}/case)",
        f"- Advisor reviews: {sum(row['advisor_reviews'] for row in records)}",
        f"- Advisor retries: {sum(row['advisor_retries'] for row in records)}",
        "",
        "## Per-type breakdown",
        "",
        "| Question type | N | Pass | Partial | Fail |",
        "|---|---:|---:|---:|---:|",
    ]
    for qtype, stats in sorted(by_type.items()):
        lines.append(f"| {qtype} | {stats['N']} | {stats['Pass']} | {stats['Partial']} | {stats['Fail']} |")
    lines.extend(["", "## Failure modes", ""])
    for mode, count in sorted(by_mode.items(), key=lambda item: -item[1]):
        if count:
            lines.append(f"- **{mode}**: {count}")
    lines.extend(["", "## Per-case results", "", "| ID | Verdict | Tools | Reasons |", "|---|---|---:|---|"])
    for row in records:
        lines.append(
            f"| {row['id']} | {row['verdict']} | {row['tool_calls_total']} | {'; '.join(row['reasons']) or '—'} |"
        )
    (run_dir / "summary.md").write_text("\n".join(lines) + "\n")
