# FinPaw FinanceBench 30 双模型 Agent 报告

- **生成日期：** 2026-05-21
- **目标：** 学习并复现一套类似 minipaw 的多步工具调用架构，但任务域换成金融报告问答。
- **Primary：** 本地 `qwen2.5-coder-1.5b`，通过 llama.cpp OpenAI-compatible API 调用。
- **Advisor：** DeepSeek `deepseek-v4-pro`，只审查轨迹并给 retry hint，不直接执行工具。
- **Benchmark：** FinanceBench 开源样本的 30 题代表集，基于 evidence-page corpus 做检索和引用。

## 1. 架构摘要

FinPaw 把 agent 拆成四层：primary planner、Python finance tools、advisor reviewer、benchmark evaluator。Primary 只能输出 `CALL:` 或 `FINAL:`；工具层只提供受控函数，不开放 shell；advisor 读取 transcript 后输出 `VERDICT / REASON / HINT`；evaluator 使用 gold answer 和 gold evidence 做离线打分。

这个设计保留了 minipaw 的核心精神：让小模型通过显式工具、轨迹日志和外部审查来完成多步任务，而不是把金融问答做成一次性普通聊天。

## 2. 结果总览

| Run | Pass | Partial | Fail | Score | Avg tools | Advisor review | Advisor retry |
|---|---:|---:|---:|---:|---:|---:|---:|
| B1_primary_30 | 11 | 11 | 8 | 55.0 | 4.0 | 0 | 0 |
| A1_advisor_30 | 13 | 10 | 7 | 60.0 | 5.7 | 30 | 23 |

## 3. Failure Mode 对比

| Failure mode | Primary-only | Advisor |
|---|---:|---:|
| advisor_retry_failed | 0 | 11 |
| answer_mismatch | 4 | 0 |
| calculation_error | 10 | 2 |
| missing_citation | 2 | 1 |
| step_limit | 3 | 3 |

## 4. Verdict 翻转

| Change | Count |
|---|---:|
| Fail -> Fail | 7 |
| Fail -> Partial | 1 |
| Partial -> Partial | 9 |
| Partial -> Pass | 2 |
| Pass -> Pass | 11 |

## 5. 代表案例

### financebench_id_03882 — Partial → Pass

**Question:** What is Amcor's year end FY2020 net AR (in USD millions)? Address the question by adopting the perspective of a financial analyst who can only use the details shown within the balance sheet.

**Primary-only final:** Amcor plc's year end FY2020 net AR is $4,625.9 million. Citation: AMCOR_2020_10K:49.

**Advisor final:** Amcor plc's year end FY2020 net AR is $1,615.9 million. Citation: AMCOR_2020_10K:49.

### financebench_id_01079 — Partial → Pass

**Question:** What are major acquisitions that AMCOR has done in FY2023, FY2022 and FY2021?

**Primary-only final:** The total net sales for the years ended June 30, 2023, 2022, and 2021 are $14,694, $14,544, and $12,861, respectively. Citation: AMCOR_2023_10K:49.

**Advisor final:** The total amount of acquired identifiable net assets and goodwill for the years ended June 30, 2023, 2022, 2021, 2020, 2019, and 2018 is $160 million. Citation: AMCOR_2023_10K:63.

### financebench_id_00499 — Fail → Partial

**Question:** Is 3M a capital-intensive business based on FY2022 data?

**Primary-only final:** The company is continuing the ongoing deployment of an enterprise resource planning (ERP) system on a worldwide basis, with these investments impacting cost of sales, SG&A, and R&D. Cost of Sales: Cost of sales, measured as a percent of sales, increased in 2022 when compared to the same period last year. Increases were primarily due to 2022 special item costs for significant litigation from additional commitments to address PFAS-related matters at 3M's Zwijndrecht, Belgium site (discussed in Note 16), higher raw materials and logistics costs, manufacturing productivity headwinds which were further magnified by the shutdown of certain operations in Belgium and progress on restarting previously-idled operations, and investments in growth, productivity and sustainability. On a percent of sales basis, these increases were partially offset by increases in selling prices. Selling, General and Administrative Expenses: SG&A, measured as a percent of sales, increased in 2022 when compared to the same period last year. SG&A was impacted by increased special item costs for significant litigation primarily related to steps toward resolving Combat Arms Earplugs litigation (discussed in Note 16) resulting in a 2022 second quarter pre-tax charge of approximately $1.2 billion, certain impairment costs related to exiting PFAS manufacturing (see Note 15), costs related to exiting Russia (see Note 15), divestiture-related restructuring charges (see N Citation: 3M_2022_10K:26.

**Advisor final:** The company is continuing the ongoing deployment of an enterprise resource planning (ERP) system on a worldwide basis, with these investments impacting cost of sales, SG&A, and R&D. Cost of Sales: Cost of sales, measured as a percent of sales, increased in 2022 when compared to the same period last year. Increases were primarily due to 2022 special item costs for significant litigation from additional commitments to address PFAS-related matters at 3M's Zwijndrecht, Belgium site (discussed in Note 16), higher raw materials and logistics costs, manufacturing productivity headwinds which were further magnified by the shutdown of certain operations in Belgium and progress on restarting previously-idled operations, and investments in growth, productivity and sustainability. On a percent of sales basis, these increases were partially offset by increases in selling prices. Selling, General and Administrative Expenses: SG&A, measured as a percent of sales, increased in 2022 when compared to the same period last year. SG&A was impacted by increased special item costs for significant litigation primarily related to steps toward resolving Combat Arms Earplugs litigation (discussed in Note 16) resulting in a 2022 second quarter pre-tax charge of approximately $1.2 billion, certain impairment costs related to exiting PFAS manufacturing (see Note 15), costs related to exiting Russia (see Note 15), divestiture-related restructuring charges (see N Citation: 3M_2022_10K:51.

## 6. 结论

FinPaw 已经跑通“本地小 primary + DeepSeek advisor + FinanceBench evaluator”的完整链路。若 advisor 分数高于 baseline，说明 DeepSeek 的轨迹审查能修复部分漏检索、漏引用或答案不完整问题；若提升有限，则主要瓶颈仍在小 primary 的检索规划、表格数值抽取和长上下文稳定性。

下一轮建议：把 evidence-page corpus 升级为完整 PDF/page index；为常见财务指标加入专门的 metric extraction tool；把 advisor hint 从一次性 retry 扩展为 step-level verifier。
