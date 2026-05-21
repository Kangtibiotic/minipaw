from __future__ import annotations

import json
import urllib.request
from pathlib import Path
from typing import Any

from finpaw.config import ROOT


OPEN_SOURCE_URL = (
    "https://raw.githubusercontent.com/patronus-ai/financebench/main/data/"
    "financebench_open_source.jsonl"
)
DOC_INFO_URL = (
    "https://raw.githubusercontent.com/patronus-ai/financebench/main/data/"
    "financebench_document_information.jsonl"
)


def prepare_suite(suite: str = "financebench30") -> None:
    if suite != "financebench30":
        raise SystemExit("only --suite financebench30 is implemented")
    raw_dir = ROOT / "data" / "raw"
    suite_dir = ROOT / "data" / suite
    raw_dir.mkdir(parents=True, exist_ok=True)
    suite_dir.mkdir(parents=True, exist_ok=True)

    questions_path = raw_dir / "financebench_open_source.jsonl"
    docs_path = raw_dir / "financebench_document_information.jsonl"
    download_if_missing(OPEN_SOURCE_URL, questions_path)
    download_if_missing(DOC_INFO_URL, docs_path)

    questions = read_jsonl(questions_path)
    docs = read_jsonl(docs_path)
    doc_map = {row["doc_name"]: row for row in docs}
    selected = select_representative_cases(questions, 30)

    write_jsonl(suite_dir / "cases.jsonl", selected)
    write_jsonl(suite_dir / "agent_cases.jsonl", [strip_gold(case) for case in selected])
    write_jsonl(suite_dir / "docs.jsonl", docs)
    write_jsonl(suite_dir / "corpus.jsonl", build_evidence_corpus(questions, doc_map))
    manifest = {
        "suite": suite,
        "source": "patronus-ai/financebench open-source sample",
        "case_count": len(selected),
        "corpus": "evidence-page corpus derived from all 150 open-source examples",
        "gold_visible_to_agent": False,
    }
    (suite_dir / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(f"prepared {suite}: cases={len(selected)} dir={suite_dir}")


def download_if_missing(url: str, path: Path) -> None:
    if path.exists() and path.stat().st_size > 0:
        return
    print(f"download {url}")
    with urllib.request.urlopen(url, timeout=60) as resp:
        path.write_bytes(resp.read())


def read_jsonl(path: Path) -> list[dict[str, Any]]:
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def write_jsonl(path: Path, rows: list[dict[str, Any]]) -> None:
    with path.open("w") as f:
        for row in rows:
            f.write(json.dumps(row, ensure_ascii=False, sort_keys=True) + "\n")


def select_representative_cases(rows: list[dict[str, Any]], count: int) -> list[dict[str, Any]]:
    buckets: list[tuple[str, callable]] = [
        ("info", lambda r: "information extraction" in str(r.get("question_reasoning", "")).lower()),
        (
            "numeric",
            lambda r: any(
                key in str(r.get("question_reasoning", "")).lower()
                for key in ["numerical", "calculation", "logical"]
            )
            and r.get("question_type") != "domain-relevant",
        ),
        ("domain", lambda r: r.get("question_type") == "domain-relevant"),
    ]
    selected: list[dict[str, Any]] = []
    seen: set[str] = set()
    per_bucket = count // len(buckets)
    for _, predicate in buckets:
        for row in rows:
            cid = row["financebench_id"]
            if cid in seen or not predicate(row):
                continue
            selected.append(row)
            seen.add(cid)
            if sum(1 for item in selected if predicate(item)) >= per_bucket:
                break
    for row in rows:
        if len(selected) >= count:
            break
        cid = row["financebench_id"]
        if cid not in seen:
            selected.append(row)
            seen.add(cid)
    return selected[:count]


def strip_gold(case: dict[str, Any]) -> dict[str, Any]:
    keep = {
        "financebench_id",
        "company",
        "doc_name",
        "question_type",
        "question_reasoning",
        "domain_question_num",
        "question",
    }
    return {key: case.get(key) for key in keep}


def build_evidence_corpus(
    questions: list[dict[str, Any]], doc_map: dict[str, dict[str, Any]]
) -> list[dict[str, Any]]:
    pages: dict[tuple[str, int], dict[str, Any]] = {}
    for question in questions:
        for ev in question.get("evidence", []):
            doc_name = ev.get("doc_name") or ev.get("evidence_doc_name") or question["doc_name"]
            page_num = int(ev.get("evidence_page_num"))
            key = (doc_name, page_num)
            text = ev.get("evidence_text_full_page") or ev.get("evidence_text") or ""
            if not text:
                continue
            info = doc_map.get(doc_name, {})
            pages[key] = {
                "doc_name": doc_name,
                "page_num": page_num,
                "company": info.get("company", question.get("company", "")),
                "doc_type": info.get("doc_type", ""),
                "doc_period": info.get("doc_period", ""),
                "text": text,
            }
    return [pages[key] for key in sorted(pages)]
