from __future__ import annotations

import argparse
import sys

from finpaw.config import Settings, mask_secret
from finpaw.llm import ChatClient


def cmd_check(_: argparse.Namespace) -> int:
    settings = Settings.from_env()
    print("FinPaw configuration")
    print(f"primary.base_url={settings.primary_base_url}")
    print(f"primary.model={settings.primary_model}")
    print(f"deepseek.base_url={settings.deepseek_base_url}")
    print(f"deepseek.model={settings.deepseek_model}")
    print(f"deepseek.api_key={mask_secret(settings.deepseek_api_key)}")
    print(f"advisor.enabled={int(settings.advisor_enabled)}")
    print(f"advisor.max_calls={settings.advisor_max_calls_per_task}")
    print(f"max_agent_steps={settings.max_agent_steps}")
    print(f"protocol_repair={int(settings.protocol_repair)}")
    return 0


def cmd_smoke_local(_: argparse.Namespace) -> int:
    settings = Settings.from_env()
    client = ChatClient(
        settings.primary_base_url,
        settings.primary_model,
        provider="llamacpp",
        timeout_s=60,
    )
    try:
        models = client.get_json("/models")
        print("models=" + ",".join(item.get("id", item.get("name", "")) for item in models.get("data", [])))
    except Exception as err:
        print(f"local model health failed: {err}", file=sys.stderr)
        return 1
    text = client.chat(
        [{"role": "user", "content": "Reply exactly OK."}],
        max_tokens=12,
        temperature=0.0,
    )
    print(f"chat={text}")
    return 0 if "OK" in text.upper() else 1


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="finpaw")
    sub = parser.add_subparsers(dest="cmd", required=True)
    check = sub.add_parser("check")
    check.set_defaults(func=cmd_check)
    smoke = sub.add_parser("smoke-local")
    smoke.set_defaults(func=cmd_smoke_local)
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
