from __future__ import annotations

import os
from dataclasses import dataclass
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]


def load_env(path: Path | None = None) -> None:
    """Load a simple KEY=VALUE .env file without requiring python-dotenv."""
    env_path = path or ROOT / ".env"
    if not env_path.exists():
        return
    for raw in env_path.read_text().splitlines():
        line = raw.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, value = line.split("=", 1)
        key = key.strip()
        value = value.strip().strip('"').strip("'")
        os.environ.setdefault(key, value)


def _int_env(name: str, default: int) -> int:
    value = os.environ.get(name, "").strip()
    if not value:
        return default
    try:
        parsed = int(value)
        return parsed if parsed > 0 else default
    except ValueError:
        return default


@dataclass(frozen=True)
class Settings:
    primary_base_url: str
    primary_model: str
    deepseek_base_url: str
    deepseek_model: str
    deepseek_api_key: str
    advisor_enabled: bool
    advisor_max_calls_per_task: int
    max_agent_steps: int
    protocol_repair: bool

    @classmethod
    def from_env(cls) -> "Settings":
        load_env()
        return cls(
            primary_base_url=os.environ.get(
                "FINPAW_PRIMARY_BASE_URL", "http://127.0.0.1:8080/v1"
            ),
            primary_model=os.environ.get("FINPAW_PRIMARY_MODEL", "qwen2.5-coder-1.5b"),
            deepseek_base_url=os.environ.get(
                "FINPAW_DEEPSEEK_BASE_URL", "https://api.deepseek.com"
            ),
            deepseek_model=os.environ.get("FINPAW_DEEPSEEK_MODEL", "deepseek-v4-pro"),
            deepseek_api_key=os.environ.get("FINPAW_DEEPSEEK_API_KEY", ""),
            advisor_enabled=os.environ.get("FINPAW_ADVISOR_ENABLED", "0") == "1",
            advisor_max_calls_per_task=_int_env("FINPAW_ADVISOR_MAX_CALLS_PER_TASK", 1),
            max_agent_steps=_int_env("FINPAW_MAX_AGENT_STEPS", 24),
            protocol_repair=os.environ.get("FINPAW_PROTOCOL_REPAIR", "1") == "1",
        )


def mask_secret(value: str) -> str:
    if not value:
        return "<empty>"
    if len(value) <= 8:
        return "<set>"
    return value[:4] + "..." + value[-4:]
