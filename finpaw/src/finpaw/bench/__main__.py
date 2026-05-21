from __future__ import annotations

import argparse

from finpaw.bench.prepare import prepare_suite
from finpaw.bench.report import write_comparison_report, write_model_report, write_repair_report
from finpaw.bench.run import run_benchmark


def main() -> int:
    parser = argparse.ArgumentParser(prog="python -m finpaw.bench")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_prepare = sub.add_parser("prepare")
    p_prepare.add_argument("--suite", default="financebench30")

    p_run = sub.add_parser("run")
    p_run.add_argument("--mode", choices=["primary", "advisor"], required=True)
    p_run.add_argument("--name", required=True)
    p_run.add_argument("--suite", default="financebench30")
    p_run.add_argument("--limit", type=int, default=None)
    p_run.add_argument("--ids", default="")

    p_report = sub.add_parser("report")
    p_report.add_argument("--baseline", required=True)
    p_report.add_argument("--advisor", required=True)

    p_model_report = sub.add_parser("model-report")
    p_model_report.add_argument("--qwen-primary", required=True)
    p_model_report.add_argument("--qwen-advisor", required=True)
    p_model_report.add_argument("--gemma-primary", required=True)
    p_model_report.add_argument("--gemma-advisor", required=True)

    p_repair_report = sub.add_parser("repair-report")
    p_repair_report.add_argument("--qwen-primary", required=True)
    p_repair_report.add_argument("--qwen-advisor", required=True)
    p_repair_report.add_argument("--gemma-raw-primary", required=True)
    p_repair_report.add_argument("--gemma-raw-advisor", required=True)
    p_repair_report.add_argument("--gemma-repair-primary", required=True)
    p_repair_report.add_argument("--gemma-repair-advisor", required=True)

    args = parser.parse_args()
    if args.cmd == "prepare":
        prepare_suite(args.suite)
    elif args.cmd == "run":
        ids = [item.strip() for item in args.ids.split(",") if item.strip()]
        run_benchmark(args.suite, args.mode, args.name, limit=args.limit, ids=ids or None)
    elif args.cmd == "report":
        write_comparison_report(args.baseline, args.advisor)
    elif args.cmd == "model-report":
        write_model_report(
            args.qwen_primary,
            args.qwen_advisor,
            args.gemma_primary,
            args.gemma_advisor,
        )
    elif args.cmd == "repair-report":
        write_repair_report(
            args.qwen_primary,
            args.qwen_advisor,
            args.gemma_raw_primary,
            args.gemma_raw_advisor,
            args.gemma_repair_primary,
            args.gemma_repair_advisor,
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
