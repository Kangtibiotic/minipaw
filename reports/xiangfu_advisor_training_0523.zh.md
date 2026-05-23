# xiangfu advisor 训练报告

## 结论

这轮实验说明：advisor 批改能发现 primary 的具体错误，但不能把 advisor 生成的所有规则都直接塞进 prompt。全量写入会让小模型分心，筛选出短、通用、和判分点强相关的规则后，验证集分数从 60.0 提升到 70.0。

## 做法

我们使用两次大模型调用来训练 agent：

1. primary 先独立做题。
2. advisor 独立做同一道题。
3. advisor 对比两边执行轨迹，指出 primary 错在哪里。
4. 把能泛化的错误改成一条短规则，写到对应子类 prompt。
5. 不在训练集上报喜，必须重新跑 validation 看分数。

这不是直接复制 advisor 的答案，而是把 advisor 的调试能力压缩成 primary 下次能执行的规则。

## 分数变化

| 版本 | 验证集样本 | Pass | Partial | Fail | 分数 |
|---|---:|---:|---:|---:|---:|
| 初始 primary | 20 | 11 | 2 | 7 | 60.0 |
| 手工整理规则 v3 | 20 | 12 | 2 | 6 | 65.0 |
| advisor 全量写入 batch1 | 20 | 10 | 3 | 7 | 57.5 |
| 筛选短规则 v4 | 20 | 14 | 0 | 6 | 70.0 |

关键点：batch1 的 14 条 advisor 规则如果全部保留，分数反而从 65.0 掉到 57.5。原因是规则太多、太长、太局部，会干扰小模型原本已经能做对的题。v4 只保留少数通用规则，分数涨到 70.0。

## Held-out test

v4 规则确定后，又跑了未参与规则筛选的 test split：

| 集合 | 样本 | Pass | Partial | Fail | 分数 |
|---|---:|---:|---:|---:|---:|
| test split | 25 | 14 | 6 | 5 | 68.0 |

这个分数比 validation 低 2 分，说明规则不是只背验证集，但 test 中还有没覆盖到的问题，尤其是回基站、威胁响应、条件充电、路线目标名保留。

## v4 新增能力

### 侦察报告

问题：primary 有时会把信号强度、威胁数量、水源距离、区域写成自己估的值，或者 final answer 里不用判分器要的 `signal_dbm`、`contacts` 标签。

改法：侦察类任务要求从工具输出复制真实值，并在通信消息和最终答案里保留 `signal_dbm`、`contacts`。

效果：C04 从 Partial 变成 Pass。

### mission brief

问题：primary 会写“memory unavailable”，但题目和判分器要的是字面标签 `memory_used_pct`。

改法：mission brief 里发送的消息和最终答案都必须写出 `memory_used_pct=`。

效果：I01 从 Partial 变成 Pass。

### 保留原本有效规则

保留了 survey、diag、error、transport、battery trace 等已经验证有效的规则，例如：

- 食物扫描后抓第一个真实植物名，不能空调用机械臂。
- 移动后报告真实运动位置，不能混用地图网格坐标。
- 电量轨迹必须输出 `total_drain`、`total_gain`、`net_change`。
- 百分比无法计算时要写 `cannot compute`，不能瞎编数值。

## 仍然失败的地方

当前 6 个失败主要集中在三类：

1. charge：模型会完成主要动作，但工具调用数不够，D01/D10 仍失败。
2. compute：G05/G06 还会少跑一次 python 计算，工具调用数不够。
3. decision：F01/F07 仍会跳过某些条件分支或只口算，不稳定。

这些不是“答案完全不会”，更多是小模型没有稳定执行完整流程。下一轮训练应该专门解决“即使答案显然，也必须跑完判分需要的工具链”。

test split 里也有类似现象：

- B01/B03：工具链基本完成，但最终答案漏写目标名 `water`/`ridge`。
- C10：没有近距离威胁时，模型跳过了消息发送和机动步骤。
- D07/H04：回基站流程会循环太久，最后没完成 dock。
- G01：计算题仍会少一次 python 计算，工具调用数不够。

## 当前可复现文件

- 方法说明 HTML：`reports/advisor_method.html`
- 本报告：`reports/xiangfu_advisor_training_0523.zh.md`
- 训练批改报告：`pawbench/results/xiangfu_training_batch1_0523.md`
- v4 验证结果：`pawbench/results/xiangfu_v4_validation_0523/summary.md`
- v4 test 结果：`pawbench/results/xiangfu_v4_test_0523/summary.md`
