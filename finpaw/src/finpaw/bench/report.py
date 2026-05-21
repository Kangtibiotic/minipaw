from __future__ import annotations

import json
from datetime import datetime
from pathlib import Path
from typing import Any

from finpaw.config import ROOT


DEFAULT_QWEN_MODEL = "qwen2.5-coder-1.5b"
DEFAULT_ADVISOR_MODEL = "deepseek-v4-pro"


def write_comparison_report(baseline: str, advisor: str) -> None:
    baseline_dir = ROOT / "runs" / baseline
    advisor_dir = ROOT / "runs" / advisor
    if not baseline_dir.exists():
        raise SystemExit(f"missing baseline run: {baseline_dir}")
    if not advisor_dir.exists():
        raise SystemExit(f"missing advisor run: {advisor_dir}")
    base_records = load_records(baseline_dir / "results.jsonl")
    adv_records = load_records(advisor_dir / "results.jsonl")
    out_dir = ROOT / "reports"
    out_dir.mkdir(exist_ok=True)
    out_path = out_dir / f"finpaw_financebench_report_{datetime.now().strftime('%Y%m%d')}.zh.md"
    out_path.write_text(render_report(baseline, advisor, base_records, adv_records))
    print(f"report: {out_path}")


def write_model_report(
    qwen_primary: str,
    qwen_advisor: str,
    gemma_primary: str,
    gemma_advisor: str,
) -> None:
    runs = {
        "qwen_primary": load_run(qwen_primary),
        "qwen_advisor": load_run(qwen_advisor),
        "gemma_primary": load_run(gemma_primary),
        "gemma_advisor": load_run(gemma_advisor),
    }
    out_dir = ROOT / "reports"
    out_dir.mkdir(exist_ok=True)
    out_path = out_dir / f"finpaw_gemma3_1b_ab_report_{datetime.now().strftime('%Y%m%d')}.zh.md"
    out_path.write_text(
        render_model_report(
            qwen_primary,
            qwen_advisor,
            gemma_primary,
            gemma_advisor,
            runs,
        )
    )
    print(f"report: {out_path}")


def write_repair_report(
    qwen_primary: str,
    qwen_advisor: str,
    gemma_raw_primary: str,
    gemma_raw_advisor: str,
    gemma_repair_primary: str,
    gemma_repair_advisor: str,
) -> None:
    runs = {
        qwen_primary: load_run(qwen_primary),
        qwen_advisor: load_run(qwen_advisor),
        gemma_raw_primary: load_run(gemma_raw_primary),
        gemma_raw_advisor: load_run(gemma_raw_advisor),
        gemma_repair_primary: load_run(gemma_repair_primary),
        gemma_repair_advisor: load_run(gemma_repair_advisor),
    }
    out_dir = ROOT / "reports"
    out_dir.mkdir(exist_ok=True)
    out_path = out_dir / f"finpaw_gemma3_1b_repair_report_{datetime.now().strftime('%Y%m%d')}.zh.md"
    out_path.write_text(
        render_repair_report(
            qwen_primary,
            qwen_advisor,
            gemma_raw_primary,
            gemma_raw_advisor,
            gemma_repair_primary,
            gemma_repair_advisor,
            runs,
        )
    )
    print(f"report: {out_path}")


def load_run(name: str) -> list[dict[str, Any]]:
    path = ROOT / "runs" / name / "results.jsonl"
    if not path.exists():
        raise SystemExit(f"missing run results: {path}")
    return load_records(path)


def load_records(path: Path) -> list[dict[str, Any]]:
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def aggregate(records: list[dict[str, Any]]) -> dict[str, Any]:
    n = len(records)
    passes = sum(row["verdict"] == "Pass" for row in records)
    partials = sum(row["verdict"] == "Partial" for row in records)
    fails = sum(row["verdict"] == "Fail" for row in records)
    return {
        "n": n,
        "pass": passes,
        "partial": partials,
        "fail": fails,
        "score": round(100 * (passes + 0.5 * partials) / max(1, n), 1),
        "avg_tools": round(sum(row["tool_calls_total"] for row in records) / max(1, n), 1),
        "repairs": sum(int(row.get("repair_count", 0)) for row in records),
        "invalids": sum(int(row.get("invalid_count", 0)) for row in records),
        "avg_repairs": round(sum(int(row.get("repair_count", 0)) for row in records) / max(1, n), 1),
        "avg_invalids": round(sum(int(row.get("invalid_count", 0)) for row in records) / max(1, n), 1),
        "advisor_reviews": sum(row["advisor_reviews"] for row in records),
        "advisor_retries": sum(row["advisor_retries"] for row in records),
    }


def failure_modes(records: list[dict[str, Any]]) -> dict[str, int]:
    out: dict[str, int] = {}
    for row in records:
        if row["verdict"] != "Pass":
            mode = row["failure_mode"]
            out[mode] = out.get(mode, 0) + 1
    return dict(sorted(out.items(), key=lambda item: -item[1]))


def primary_model(records: list[dict[str, Any]], fallback: str = DEFAULT_QWEN_MODEL) -> str:
    for row in records:
        value = row.get("primary_model")
        if value:
            return str(value)
    return fallback


def primary_base_url(records: list[dict[str, Any]], fallback: str = "unknown") -> str:
    for row in records:
        value = row.get("primary_base_url")
        if value:
            return str(value)
    return fallback


def advisor_model(records: list[dict[str, Any]]) -> str:
    for row in records:
        value = row.get("advisor_model")
        if value:
            return str(value)
    return DEFAULT_ADVISOR_MODEL if any(row.get("mode") == "advisor" for row in records) else "(disabled)"


def render_report(
    baseline_name: str,
    advisor_name: str,
    baseline: list[dict[str, Any]],
    advisor: list[dict[str, Any]],
) -> str:
    b = aggregate(baseline)
    a = aggregate(advisor)
    b_modes = failure_modes(baseline)
    a_modes = failure_modes(advisor)
    flips = verdict_flips(baseline, advisor)
    examples = interesting_examples(baseline, advisor)
    date = datetime.now().strftime("%Y-%m-%d")

    lines = [
        "# FinPaw FinanceBench 30 双模型 Agent 报告",
        "",
        f"- **生成日期：** {date}",
        "- **目标：** 学习并复现一套类似 minipaw 的多步工具调用架构，但任务域换成金融报告问答。",
        f"- **Primary：** 本地 `{primary_model(baseline)}`，通过 llama.cpp OpenAI-compatible API 调用。",
        f"- **Advisor：** DeepSeek `{advisor_model(advisor)}`，只审查轨迹并给 retry hint，不直接执行工具。",
        "- **Benchmark：** FinanceBench 开源样本的 30 题代表集，基于 evidence-page corpus 做检索和引用。",
        "",
        "## 1. 架构摘要",
        "",
        "FinPaw 把 agent 拆成四层：primary planner、Python finance tools、advisor reviewer、benchmark evaluator。Primary 只能输出 `CALL:` 或 `FINAL:`；工具层只提供受控函数，不开放 shell；advisor 读取 transcript 后输出 `VERDICT / REASON / HINT`；evaluator 使用 gold answer 和 gold evidence 做离线打分。",
        "",
        "这个设计保留了 minipaw 的核心精神：让小模型通过显式工具、轨迹日志和外部审查来完成多步任务，而不是把金融问答做成一次性普通聊天。",
        "",
        "## 2. 结果总览",
        "",
        "| Run | Pass | Partial | Fail | Score | Avg tools | Advisor review | Advisor retry |",
        "|---|---:|---:|---:|---:|---:|---:|---:|",
        f"| {baseline_name} | {b['pass']} | {b['partial']} | {b['fail']} | {b['score']} | {b['avg_tools']} | {b['advisor_reviews']} | {b['advisor_retries']} |",
        f"| {advisor_name} | {a['pass']} | {a['partial']} | {a['fail']} | {a['score']} | {a['avg_tools']} | {a['advisor_reviews']} | {a['advisor_retries']} |",
        "",
        "## 3. Failure Mode 对比",
        "",
        "| Failure mode | Primary-only | Advisor |",
        "|---|---:|---:|",
    ]
    for mode in sorted(set(b_modes) | set(a_modes)):
        lines.append(f"| {mode} | {b_modes.get(mode, 0)} | {a_modes.get(mode, 0)} |")

    lines.extend(
        [
            "",
            "## 4. Verdict 翻转",
            "",
            "| Change | Count |",
            "|---|---:|",
        ]
    )
    for key, count in flips.items():
        lines.append(f"| {key} | {count} |")

    lines.extend(["", "## 5. 代表案例", ""])
    if examples:
        for item in examples:
            lines.extend(
                [
                    f"### {item['id']} — {item['baseline']} → {item['advisor']}",
                    "",
                    f"**Question:** {item['question']}",
                    "",
                    f"**Primary-only final:** {item['baseline_final'] or '(empty)'}",
                    "",
                    f"**Advisor final:** {item['advisor_final'] or '(empty)'}",
                    "",
                ]
            )
    else:
        lines.append("本次没有明显 verdict 翻转；重点看 failure mode 和 retry 日志。")

    lines.extend(
        [
            "## 6. 结论",
            "",
            "FinPaw 已经跑通“本地小 primary + DeepSeek advisor + FinanceBench evaluator”的完整链路。若 advisor 分数高于 baseline，说明 DeepSeek 的轨迹审查能修复部分漏检索、漏引用或答案不完整问题；若提升有限，则主要瓶颈仍在小 primary 的检索规划、表格数值抽取和长上下文稳定性。",
            "",
            "下一轮建议：把 evidence-page corpus 升级为完整 PDF/page index；为常见财务指标加入专门的 metric extraction tool；把 advisor hint 从一次性 retry 扩展为 step-level verifier。",
        ]
    )
    return "\n".join(lines) + "\n"


def render_model_report(
    qwen_primary_name: str,
    qwen_advisor_name: str,
    gemma_primary_name: str,
    gemma_advisor_name: str,
    runs: dict[str, list[dict[str, Any]]],
) -> str:
    qwen_primary = runs["qwen_primary"]
    qwen_advisor = runs["qwen_advisor"]
    gemma_primary = runs["gemma_primary"]
    gemma_advisor = runs["gemma_advisor"]
    aggregates = {
        qwen_primary_name: aggregate(qwen_primary),
        qwen_advisor_name: aggregate(qwen_advisor),
        gemma_primary_name: aggregate(gemma_primary),
        gemma_advisor_name: aggregate(gemma_advisor),
    }
    qwen_primary_score = aggregates[qwen_primary_name]["score"]
    qwen_advisor_score = aggregates[qwen_advisor_name]["score"]
    gemma_primary_score = aggregates[gemma_primary_name]["score"]
    gemma_advisor_score = aggregates[gemma_advisor_name]["score"]
    primary_delta = round(gemma_primary_score - qwen_primary_score, 1)
    advisor_delta = round(gemma_advisor_score - qwen_advisor_score, 1)
    qwen_lift = round(qwen_advisor_score - qwen_primary_score, 1)
    gemma_lift = round(gemma_advisor_score - gemma_primary_score, 1)
    recommendation = model_recommendation(
        qwen_primary_score,
        qwen_advisor_score,
        gemma_primary_score,
        gemma_advisor_score,
    )
    date = datetime.now().strftime("%Y-%m-%d")

    lines = [
        "# FinPaw Gemma 3 1B A/B 实验报告",
        "",
        f"- **生成日期：** {date}",
        "- **目标：** 比较 qwen2.5-coder-1.5b 与 Gemma 3 1B IT 作为 FinPaw 本地 primary 的表现。",
        f"- **Qwen primary：** `{primary_model(qwen_primary)}` @ `{primary_base_url(qwen_primary, 'historical')}`",
        f"- **Gemma primary：** `{primary_model(gemma_primary, 'gemma3-1b-it')}` @ `{primary_base_url(gemma_primary)}`",
        f"- **Advisor：** `{advisor_model(gemma_advisor)}`，仅审查 transcript 并触发一次 retry。",
        "- **Benchmark：** FinanceBench 30 题代表集。",
        "",
        "## 1. 总览",
        "",
        "| Run | Primary | Mode | Pass | Partial | Fail | Score | Avg tools | Advisor review | Advisor retry |",
        "|---|---|---|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for run_name, records in [
        (qwen_primary_name, qwen_primary),
        (qwen_advisor_name, qwen_advisor),
        (gemma_primary_name, gemma_primary),
        (gemma_advisor_name, gemma_advisor),
    ]:
        stats = aggregates[run_name]
        mode = records[0].get("mode", "") if records else ""
        lines.append(
            f"| {run_name} | {primary_model(records)} | {mode} | {stats['pass']} | "
            f"{stats['partial']} | {stats['fail']} | {stats['score']} | "
            f"{stats['avg_tools']} | {stats['advisor_reviews']} | {stats['advisor_retries']} |"
        )

    lines.extend(
        [
            "",
            "## 2. 关键差值",
            "",
            f"- Gemma primary vs Qwen primary: **{primary_delta:+.1f}** 分。",
            f"- Gemma advisor vs Qwen advisor: **{advisor_delta:+.1f}** 分。",
            f"- Qwen advisor lift: **{qwen_lift:+.1f}** 分。",
            f"- Gemma advisor lift: **{gemma_lift:+.1f}** 分。",
            f"- 工具链诊断：Qwen 平均工具调用 {aggregates[qwen_primary_name]['avg_tools']} / {aggregates[qwen_advisor_name]['avg_tools']}，Gemma 平均工具调用 {aggregates[gemma_primary_name]['avg_tools']} / {aggregates[gemma_advisor_name]['avg_tools']}。",
            "",
            "## 3. Failure Mode",
            "",
            "| Failure mode | Qwen primary | Qwen advisor | Gemma primary | Gemma advisor |",
            "|---|---:|---:|---:|---:|",
        ]
    )
    modes = sorted(
        set(failure_modes(qwen_primary))
        | set(failure_modes(qwen_advisor))
        | set(failure_modes(gemma_primary))
        | set(failure_modes(gemma_advisor))
    )
    qpm, qam = failure_modes(qwen_primary), failure_modes(qwen_advisor)
    gpm, gam = failure_modes(gemma_primary), failure_modes(gemma_advisor)
    for mode in modes:
        lines.append(
            f"| {mode} | {qpm.get(mode, 0)} | {qam.get(mode, 0)} | "
            f"{gpm.get(mode, 0)} | {gam.get(mode, 0)} |"
        )

    lines.extend(["", "## 4. 代表案例", ""])
    lines.extend(model_delta_section("Gemma primary 优于 Qwen primary", qwen_primary, gemma_primary))
    lines.extend(model_delta_section("Qwen primary 优于 Gemma primary", gemma_primary, qwen_primary))
    lines.extend(model_delta_section("Gemma advisor 优于 Qwen advisor", qwen_advisor, gemma_advisor))

    lines.extend(
        [
            "",
            "## 5. 结论",
            "",
            recommendation,
            "",
            "建议下一步只在胜出模型上继续做 retrieval/metric extraction 改进，避免同时调两条 primary 线导致信号变脏。",
        ]
    )
    return "\n".join(lines) + "\n"


def model_recommendation(
    qwen_primary_score: float,
    qwen_advisor_score: float,
    gemma_primary_score: float,
    gemma_advisor_score: float,
) -> str:
    if gemma_primary_score >= qwen_primary_score and gemma_advisor_score >= qwen_advisor_score:
        return "Gemma 3 1B 在 primary 和 advisor 两条线上都不弱于 qwen，本轮建议把默认 primary 切到 `gemma3-1b-it`。"
    if gemma_primary_score > qwen_primary_score:
        return "Gemma 3 1B 的 primary 分数更高，但 advisor 后整体未全面胜出；建议保留 qwen 默认，继续用 Gemma 做专项实验。"
    return "Gemma 3 1B 本轮没有超过 qwen2.5-coder-1.5b；建议继续保留 qwen 作为默认本地 primary。"


def render_repair_report(
    qwen_primary_name: str,
    qwen_advisor_name: str,
    gemma_raw_primary_name: str,
    gemma_raw_advisor_name: str,
    gemma_repair_primary_name: str,
    gemma_repair_advisor_name: str,
    runs: dict[str, list[dict[str, Any]]],
) -> str:
    aggregates = {name: aggregate(records) for name, records in runs.items()}
    raw_primary = aggregates[gemma_raw_primary_name]
    repaired_primary = aggregates[gemma_repair_primary_name]
    raw_advisor = aggregates[gemma_raw_advisor_name]
    repaired_advisor = aggregates[gemma_repair_advisor_name]
    tool_delta = round(repaired_primary["avg_tools"] - raw_primary["avg_tools"], 1)
    advisor_tool_delta = round(repaired_advisor["avg_tools"] - raw_advisor["avg_tools"], 1)
    score_delta = round(repaired_primary["score"] - raw_primary["score"], 1)
    advisor_score_delta = round(repaired_advisor["score"] - raw_advisor["score"], 1)
    gate = "通过" if repaired_primary["avg_tools"] >= 3.0 else "未通过"
    date = datetime.now().strftime("%Y-%m-%d")

    lines = [
        "# FinPaw Gemma 3 1B 协议修复实验报告",
        "",
        f"- **生成日期：** {date}",
        "- **目标：** 验证 Gemma 3 1B 已表达出的半格式工具意图，能否通过协议适配器进入 FinPaw 多步工具链。",
        "- **默认模型策略：** qwen2.5-coder-1.5b 仍是默认 primary；Gemma 修复仅由 `FINPAW_PROTOCOL_REPAIR=1` 显式启用。",
        "- **成功门槛：** Gemma repaired primary 平均工具调用 >= 3.0，且没有 Gemma chat-template runtime error。",
        "",
        "## 1. 总览",
        "",
        "| Run | Primary | Mode | Repair | Pass | Partial | Fail | Score | Avg tools | Repairs | Invalids | Advisor retry |",
        "|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for run_name in [
        qwen_primary_name,
        qwen_advisor_name,
        gemma_raw_primary_name,
        gemma_raw_advisor_name,
        gemma_repair_primary_name,
        gemma_repair_advisor_name,
    ]:
        records = runs[run_name]
        stats = aggregates[run_name]
        mode = records[0].get("mode", "") if records else ""
        repair = int(bool(records and records[0].get("protocol_repair")))
        lines.append(
            f"| {run_name} | {primary_model(records)} | {mode} | {repair} | "
            f"{stats['pass']} | {stats['partial']} | {stats['fail']} | {stats['score']} | "
            f"{stats['avg_tools']} | {stats['repairs']} | {stats['invalids']} | "
            f"{stats['advisor_retries']} |"
        )

    lines.extend(
        [
            "",
            "## 2. 关键结论",
            "",
            f"- Gemma primary 工具调用：raw {raw_primary['avg_tools']} -> repaired {repaired_primary['avg_tools']}，delta **{tool_delta:+.1f}**。",
            f"- Gemma advisor 工具调用：raw {raw_advisor['avg_tools']} -> repaired {repaired_advisor['avg_tools']}，delta **{advisor_tool_delta:+.1f}**。",
            f"- Gemma primary 分数：raw {raw_primary['score']} -> repaired {repaired_primary['score']}，delta **{score_delta:+.1f}**。",
            f"- Gemma advisor 分数：raw {raw_advisor['score']} -> repaired {repaired_advisor['score']}，delta **{advisor_score_delta:+.1f}**。",
            f"- 工具链成功门槛：**{gate}**。",
            "",
            "## 3. Failure Mode",
            "",
            "| Failure mode | Qwen primary | Qwen advisor | Gemma raw primary | Gemma raw advisor | Gemma repaired primary | Gemma repaired advisor |",
            "|---|---:|---:|---:|---:|---:|---:|",
        ]
    )
    mode_maps = {name: failure_modes(records) for name, records in runs.items()}
    all_modes = sorted(set().union(*[set(modes) for modes in mode_maps.values()]))
    for mode in all_modes:
        lines.append(
            f"| {mode} | {mode_maps[qwen_primary_name].get(mode, 0)} | "
            f"{mode_maps[qwen_advisor_name].get(mode, 0)} | "
            f"{mode_maps[gemma_raw_primary_name].get(mode, 0)} | "
            f"{mode_maps[gemma_raw_advisor_name].get(mode, 0)} | "
            f"{mode_maps[gemma_repair_primary_name].get(mode, 0)} | "
            f"{mode_maps[gemma_repair_advisor_name].get(mode, 0)} |"
        )

    lines.extend(
        [
            "",
            "## 4. 代表案例",
            "",
            "### Gemma repair 相对 raw primary 的提升",
            "",
        ]
    )
    examples = interesting_examples(runs[gemma_raw_primary_name], runs[gemma_repair_primary_name])
    if examples:
        for item in examples:
            lines.extend(
                [
                    f"- `{item['id']}`: {item['baseline']} -> {item['advisor']}",
                    f"  - Question: {item['question']}",
                    f"  - Repaired final: {item['advisor_final'] or '(empty)'}",
                ]
            )
    else:
        lines.append("本轮没有明显 verdict 提升案例；重点看工具调用和 invalid 输出变化。")

    lines.extend(
        [
            "",
            "## 5. 设计判断",
            "",
            "协议修复器适合解决“模型知道要调用工具，但输出不够严格”的问题；它不猜 gold answer，也不把非数字表达式交给 calculate。若工具调用达标但分数仍低，下一步应优先改进检索 query 生成、表格数值抽取和 evidence page 选择，而不是继续放宽协议。",
        ]
    )
    return "\n".join(lines) + "\n"


def model_delta_section(
    title: str,
    left: list[dict[str, Any]],
    right: list[dict[str, Any]],
    limit: int = 3,
) -> list[str]:
    examples = interesting_examples(left, right, limit)
    lines = [f"### {title}", ""]
    if not examples:
        lines.append("没有明显提升案例。")
        lines.append("")
        return lines
    for item in examples:
        lines.extend(
            [
                f"- `{item['id']}`: {item['baseline']} → {item['advisor']}",
                f"  - Question: {item['question']}",
                f"  - Better final: {item['advisor_final'] or '(empty)'}",
            ]
        )
    lines.append("")
    return lines


def verdict_flips(
    baseline: list[dict[str, Any]], advisor: list[dict[str, Any]]
) -> dict[str, int]:
    left = {row["id"]: row for row in baseline}
    out: dict[str, int] = {}
    for row in advisor:
        old = left.get(row["id"])
        if old is None:
            continue
        key = f"{old['verdict']} -> {row['verdict']}"
        out[key] = out.get(key, 0) + 1
    return dict(sorted(out.items()))


def interesting_examples(
    baseline: list[dict[str, Any]], advisor: list[dict[str, Any]], limit: int = 3
) -> list[dict[str, Any]]:
    left = {row["id"]: row for row in baseline}
    rank = {"Fail": 0, "Partial": 1, "Pass": 2}
    examples = []
    for row in advisor:
        old = left.get(row["id"])
        if old is None:
            continue
        if is_runtime_error_final(row.get("final_answer", "")):
            continue
        if rank[row["verdict"]] > rank[old["verdict"]]:
            examples.append(
                {
                    "id": row["id"],
                    "question": row["question"],
                    "baseline": old["verdict"],
                    "advisor": row["verdict"],
                    "baseline_final": old.get("final_answer", ""),
                    "advisor_final": row.get("final_answer", ""),
                }
            )
    return examples[:limit]


def is_runtime_error_final(final: str) -> bool:
    return final.lower().startswith("runtime error:")
