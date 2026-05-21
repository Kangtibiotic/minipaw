# FinPaw

FinPaw is a Python-first financial tool-use agent inspired by minipaw. It runs a
small local primary model through an OpenAI-compatible llama.cpp endpoint and can
optionally use a DeepSeek advisor to review the primary transcript and trigger a
retry.

The first benchmark target is a FinanceBench-derived 30-case suite built from
the official open-source sample.

## Quick Start

```sh
cd /Users/jikaihong/Desktop/finpaw
python3 -m finpaw.cli check
python3 -m finpaw.cli smoke-local
python3 -m finpaw.bench prepare --suite financebench30
python3 -m finpaw.bench run --mode primary --name B1_primary_30
python3 -m finpaw.bench run --mode advisor --name A1_advisor_30
python3 -m finpaw.bench report --baseline B1_primary_30 --advisor A1_advisor_30
```

## Qwen Mainline

FinPaw now treats `qwen2.5-coder-1.5b` as the only active local primary. The
protocol repair adapter is enabled by default as a tolerant fallback: strict
`CALL:` / `FINAL:` parsing still runs first, and repair only activates when a
model emits a recognizable semi-structured tool intent.

```sh
FINPAW_PRIMARY_BASE_URL=http://127.0.0.1:8080/v1 \
FINPAW_PRIMARY_MODEL=qwen2.5-coder-1.5b \
FINPAW_PROTOCOL_REPAIR=1 \
python3 -m finpaw.bench run --mode primary --name B1_primary_30

FINPAW_PRIMARY_BASE_URL=http://127.0.0.1:8080/v1 \
FINPAW_PRIMARY_MODEL=qwen2.5-coder-1.5b \
FINPAW_PROTOCOL_REPAIR=1 \
python3 -m finpaw.bench run --mode advisor --name A1_advisor_30
```

## Archived Gemma Experiments

Gemma 3 1B experiments are kept as historical comparison artifacts, but they are
no longer the mainline workflow. To reproduce them, use the old 8081 Gemma
commands and the comparison report commands below.

```sh
FINPAW_PRIMARY_BASE_URL=http://127.0.0.1:8081/v1 \
FINPAW_PRIMARY_MODEL=gemma3-1b-it \
python3 -m finpaw.bench run --mode primary --name B2_gemma3_1b_30

FINPAW_PRIMARY_BASE_URL=http://127.0.0.1:8081/v1 \
FINPAW_PRIMARY_MODEL=gemma3-1b-it \
python3 -m finpaw.bench run --mode advisor --name A2_gemma3_1b_advisor_30

python3 -m finpaw.bench model-report \
  --qwen-primary B1_primary_30 \
  --qwen-advisor A1_advisor_30 \
  --gemma-primary B2_gemma3_1b_30 \
  --gemma-advisor A2_gemma3_1b_advisor_30
```

## Configuration

Copy `.env.example` to `.env` and fill `FINPAW_DEEPSEEK_API_KEY` before running
advisor mode. The `.env` file is intentionally git-ignored.

The default primary model is the local llama.cpp alias:

```text
qwen2.5-coder-1.5b
```

The default advisor model is:

```text
deepseek-v4-pro
```

`FINPAW_PROTOCOL_REPAIR=1` is the default. Set it to `0` only when reproducing a
strict-parser baseline.

## Architecture

- Primary emits exactly one `CALL: tool_name {...}` or `FINAL: ...`.
- Tools are Python functions, not shell commands.
- Advisor reads the transcript and returns `VERDICT / REASON / HINT`.
- Benchmark writes `results.jsonl`, transcripts, summaries, and a Chinese report.

## Current Result

The first full 30-case run completed on 2026-05-21:

- `B1_primary_30`: 55.0/100, 11 Pass, 11 Partial, 8 Fail.
- `A1_advisor_30`: 60.0/100, 13 Pass, 10 Partial, 7 Fail.
- Advisor reviewed all 30 cases and requested 23 retries.
- `B2_gemma3_1b_30`: 3.3/100, 0 Pass, 2 Partial, 28 Fail.
- `A2_gemma3_1b_advisor_30`: 0.0/100, 0 Pass, 0 Partial, 30 Fail.
- `B3_gemma3_1b_repair_30`: 46.7/100, 11 Pass, 6 Partial, 13 Fail,
  3.4 avg tool calls, 33 protocol repairs.
- `A3_gemma3_1b_repair_advisor_30`: 50.0/100, 11 Pass, 8 Partial, 11 Fail,
  4.0 avg tool calls, 36 protocol repairs.

See `reports/finpaw_financebench_report_20260521.zh.md` for the full Chinese
report, and `reports/finpaw_gemma3_1b_ab_report_20260521.zh.md` for the Gemma
3 1B A/B result. See `reports/finpaw_gemma3_1b_repair_report_20260521.zh.md`
for the protocol repair experiment.

## Data Notes

The v1 suite uses FinanceBench gold evidence pages as a local searchable corpus
across all 150 open-source examples. Gold answers and justifications are not
shown to the agent; they are used only by the evaluator.

## Model Notes

The local default stays on `qwen2.5-coder-1.5b` because this version of FinPaw
leans heavily on structured tool protocol following. Gemma remains useful as a
historical adapter experiment, but future FinPaw work should tune qwen first.
