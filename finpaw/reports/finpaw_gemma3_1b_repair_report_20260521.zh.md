# FinPaw Gemma 3 1B 协议修复实验报告

- **生成日期：** 2026-05-21
- **目标：** 验证 Gemma 3 1B 已表达出的半格式工具意图，能否通过协议适配器进入 FinPaw 多步工具链。
- **默认模型策略：** qwen2.5-coder-1.5b 仍是默认 primary；Gemma 修复仅由 `FINPAW_PROTOCOL_REPAIR=1` 显式启用。
- **成功门槛：** Gemma repaired primary 平均工具调用 >= 3.0，且没有 Gemma chat-template runtime error。

## 1. 总览

| Run | Primary | Mode | Repair | Pass | Partial | Fail | Score | Avg tools | Repairs | Invalids | Advisor retry |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| B1_primary_30 | qwen2.5-coder-1.5b | primary | 0 | 11 | 11 | 8 | 55.0 | 4.0 | 0 | 0 | 0 |
| A1_advisor_30 | qwen2.5-coder-1.5b | advisor | 0 | 13 | 10 | 7 | 60.0 | 5.7 | 0 | 0 | 23 |
| B2_gemma3_1b_30 | gemma3-1b-it | primary | 0 | 0 | 2 | 28 | 3.3 | 1.0 | 0 | 0 | 0 |
| A2_gemma3_1b_advisor_30 | gemma3-1b-it | advisor | 0 | 0 | 0 | 30 | 0.0 | 1.1 | 0 | 0 | 29 |
| B3_gemma3_1b_repair_30 | gemma3-1b-it | primary | 1 | 11 | 6 | 13 | 46.7 | 3.4 | 33 | 95 | 0 |
| A3_gemma3_1b_repair_advisor_30 | gemma3-1b-it | advisor | 1 | 11 | 8 | 11 | 50.0 | 4.0 | 36 | 187 | 27 |

## 2. 关键结论

- Gemma primary 工具调用：raw 1.0 -> repaired 3.4，delta **+2.4**。
- Gemma advisor 工具调用：raw 1.1 -> repaired 4.0，delta **+2.9**。
- Gemma primary 分数：raw 3.3 -> repaired 46.7，delta **+43.4**。
- Gemma advisor 分数：raw 0.0 -> repaired 50.0，delta **+50.0**。
- 工具链成功门槛：**通过**。

## 3. Failure Mode

| Failure mode | Qwen primary | Qwen advisor | Gemma raw primary | Gemma raw advisor | Gemma repaired primary | Gemma repaired advisor |
|---|---:|---:|---:|---:|---:|---:|
| advisor_retry_failed | 0 | 11 | 0 | 4 | 0 | 13 |
| answer_mismatch | 4 | 0 | 5 | 0 | 8 | 0 |
| calculation_error | 10 | 2 | 0 | 0 | 5 | 0 |
| missing_citation | 2 | 1 | 2 | 0 | 0 | 0 |
| runtime_error | 0 | 0 | 0 | 0 | 3 | 3 |
| step_limit | 3 | 3 | 23 | 26 | 3 | 3 |

## 4. 代表案例

### Gemma repair 相对 raw primary 的提升

- `financebench_id_03029`: Fail -> Partial
  - Question: What is the FY2018 capital expenditure amount (in USD millions) for 3M? Give a response to the question by relying on the details shown in the cash flow statement.
  - Repaired final: The FY2018 capital expenditure amount (in USD millions) for 3M is $5,363. Citation: 3M_2018_10K:59.
- `financebench_id_00941`: Fail -> Pass
  - Question: Which debt securities are registered to trade on a national securities exchange under 3M's name as of Q2 of 2023?
  - Repaired final: The text details 3M’s financial condition, including the repurchase program change and the purchase of marketable securities. It also provides a balance sheet summary for June 30, 2023 and December 31, 2022. Citation: 3M_2023Q2_10Q:0.
- `financebench_id_01319`: Fail -> Pass
  - Question: What is the quantity of restructuring costs directly outlined in AES Corporation's income statements for FY2022? If restructuring costs are not explicitly outlined then state 0.
  - Repaired final: The quantity of restructuring costs directly outlined in AES Corporation’s income statements for FY2022 is $3,538. Citation: AES_2022_10K:131.

## 5. 设计判断

协议修复器适合解决“模型知道要调用工具，但输出不够严格”的问题；它不猜 gold answer，也不把非数字表达式交给 calculate。若工具调用达标但分数仍低，下一步应优先改进检索 query 生成、表格数值抽取和 evidence page 选择，而不是继续放宽协议。
