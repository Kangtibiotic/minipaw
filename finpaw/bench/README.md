# Bench Assets

`financebench30_cases.jsonl` is the tracked, agent-visible case definition for
the first FinPaw benchmark suite. It intentionally excludes gold answers,
justifications, and gold evidence.

Run this command to download the official FinanceBench sample and build the
local ignored benchmark data under `data/financebench30/`:

```sh
python3 -m finpaw.bench prepare --suite financebench30
```

The generated `data/` files include evaluator-only gold fields and searchable
evidence pages, so they are not committed.
