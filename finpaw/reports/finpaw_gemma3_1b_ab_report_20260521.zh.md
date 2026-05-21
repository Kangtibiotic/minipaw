# FinPaw Gemma 3 1B A/B 实验报告

- **生成日期：** 2026-05-21
- **目标：** 比较 qwen2.5-coder-1.5b 与 Gemma 3 1B IT 作为 FinPaw 本地 primary 的表现。
- **Qwen primary：** `qwen2.5-coder-1.5b` @ `historical`
- **Gemma primary：** `gemma3-1b-it` @ `http://127.0.0.1:8081/v1`
- **Advisor：** `deepseek-v4-pro`，仅审查 transcript 并触发一次 retry。
- **Benchmark：** FinanceBench 30 题代表集。

## 1. 总览

| Run | Primary | Mode | Pass | Partial | Fail | Score | Avg tools | Advisor review | Advisor retry |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|
| B1_primary_30 | qwen2.5-coder-1.5b | primary | 11 | 11 | 8 | 55.0 | 4.0 | 0 | 0 |
| A1_advisor_30 | qwen2.5-coder-1.5b | advisor | 13 | 10 | 7 | 60.0 | 5.7 | 30 | 23 |
| B2_gemma3_1b_30 | gemma3-1b-it | primary | 0 | 2 | 28 | 3.3 | 1.0 | 0 | 0 |
| A2_gemma3_1b_advisor_30 | gemma3-1b-it | advisor | 0 | 0 | 30 | 0.0 | 1.1 | 30 | 29 |

## 2. 关键差值

- Gemma primary vs Qwen primary: **-51.7** 分。
- Gemma advisor vs Qwen advisor: **-60.0** 分。
- Qwen advisor lift: **+5.0** 分。
- Gemma advisor lift: **-3.3** 分。
- 工具链诊断：Qwen 平均工具调用 4.0 / 5.7，Gemma 平均工具调用 1.0 / 1.1。

## 3. Failure Mode

| Failure mode | Qwen primary | Qwen advisor | Gemma primary | Gemma advisor |
|---|---:|---:|---:|---:|
| advisor_retry_failed | 0 | 11 | 0 | 4 |
| answer_mismatch | 4 | 0 | 5 | 0 |
| calculation_error | 10 | 2 | 0 | 0 |
| missing_citation | 2 | 1 | 2 | 0 |
| step_limit | 3 | 3 | 23 | 26 |

## 4. 代表案例

### Gemma primary 优于 Qwen primary

没有明显提升案例。

### Qwen primary 优于 Gemma primary

- `financebench_id_03029`: Fail → Pass
  - Question: What is the FY2018 capital expenditure amount (in USD millions) for 3M? Give a response to the question by relying on the details shown in the cash flow statement.
  - Better final: The FY2018 capital expenditure amount for 3M is $1,577 million. Citation: 3M_2018_10K:59.
- `financebench_id_00438`: Fail → Partial
  - Question: Does Adobe have an improving operating margin profile as of FY2022? If operating margin is not a useful metric for a company like this, then state that and explain why.
  - Better final: Adobe's operating margin for 2022 is 10.94%. Citation: ADOBE_2022_10K:53.
- `financebench_id_01319`: Fail → Pass
  - Question: What is the quantity of restructuring costs directly outlined in AES Corporation's income statements for FY2022? If restructuring costs are not explicitly outlined then state 0.
  - Better final: The quantity of restructuring costs directly outlined in AES Corporation's income statements for FY2022 is 0. Citation: AES_2022_10K:131.

### Gemma advisor 优于 Qwen advisor

没有明显提升案例。


## 5. 结论

Gemma 3 1B 本轮没有超过 qwen2.5-coder-1.5b；建议继续保留 qwen 作为默认本地 primary。

建议下一步只在胜出模型上继续做 retrieval/metric extraction 改进，避免同时调两条 primary 线导致信号变脏。
