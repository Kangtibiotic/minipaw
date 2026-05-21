# FinPaw Advisor Agent 作业提交

本分支是独立作业分支，不合并到 `minipaw` 主线。`finpaw/` 目录中包含一个
Python-first 的 FinanceBench 双模型 agent 实现，用来复现 `minipaw` 模板中的
primary/advisor、benchmark、report 工作流。

## 方案概览

- Primary: 本地 `qwen2.5-coder-1.5b`，通过 llama.cpp OpenAI-compatible API 调用。
- Advisor: DeepSeek API，只审查 transcript 并给 retry hint，不直接执行工具。
- Benchmark: FinanceBench 30 题代表集。
- 默认协议修复: `FINPAW_PROTOCOL_REPAIR=1`，用于容错半格式工具调用。
- 源代码快照: `/Users/jikaihong/Desktop/finpaw` 的 `4568d63`。

## 本地运行

```sh
cd finpaw
python3 -m finpaw.cli check
python3 -m finpaw.cli smoke-local
python3 -m finpaw.bench prepare --suite financebench30
python3 -m finpaw.bench run --mode primary --name B1_primary_30
python3 -m finpaw.bench run --mode advisor --name A1_advisor_30
python3 -m finpaw.bench report --baseline B1_primary_30 --advisor A1_advisor_30
```

DeepSeek API key 只放在本地 `.env`，不要提交。

## 报告

- `finpaw/reports/finpaw_financebench_report_20260521.zh.md`
- `finpaw/reports/finpaw_gemma3_1b_ab_report_20260521.zh.md`
- `finpaw/reports/finpaw_gemma3_1b_repair_report_20260521.zh.md`

当前主线结论：后续优先使用 qwen 作为本地 primary；Gemma 结果保留为历史对照。
