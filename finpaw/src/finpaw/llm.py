from __future__ import annotations

import json
import http.client
import time
import urllib.error
import urllib.request
from dataclasses import dataclass
from typing import Any


Message = dict[str, str]


@dataclass
class ChatClient:
    base_url: str
    model: str
    api_key: str = ""
    provider: str = "openai"
    timeout_s: int = 240

    def chat(
        self,
        messages: list[Message],
        *,
        max_tokens: int = 1024,
        temperature: float = 0.0,
    ) -> str:
        body: dict[str, Any] = {
            "model": self.model,
            "messages": messages,
            "max_tokens": max_tokens,
            "temperature": temperature,
            "stream": False,
        }
        if self.provider == "llamacpp":
            body["chat_template_kwargs"] = {"enable_thinking": False}
        elif self.provider == "deepseek":
            body["thinking"] = {"type": "enabled"}
            body["reasoning_effort"] = "high"

        headers = {"Content-Type": "application/json"}
        if self.api_key:
            headers["Authorization"] = "Bearer " + self.api_key
        req = urllib.request.Request(
            self._url("/chat/completions"),
            data=json.dumps(body).encode("utf-8"),
            headers=headers,
            method="POST",
        )
        payload = self._post_json(req)

        try:
            return payload["choices"][0]["message"].get("content", "").strip()
        except (KeyError, IndexError, TypeError) as err:
            raise RuntimeError(f"unexpected LLM response: {payload!r}") from err

    def _post_json(self, req: urllib.request.Request) -> dict[str, Any]:
        last_error: Exception | None = None
        for attempt in range(2):
            try:
                with urllib.request.urlopen(req, timeout=self.timeout_s) as resp:
                    return json.loads(resp.read().decode("utf-8"))
            except urllib.error.HTTPError as err:
                detail = err.read().decode("utf-8", errors="replace")
                raise RuntimeError(f"LLM HTTP {err.code}: {detail}") from err
            except (urllib.error.URLError, http.client.IncompleteRead, TimeoutError) as err:
                last_error = err
                if attempt == 0:
                    time.sleep(1.0)
                    continue
        raise RuntimeError(f"LLM request failed: {last_error}") from last_error

    def get_json(self, path: str, timeout_s: int = 10) -> dict[str, Any]:
        req = urllib.request.Request(self._url(path), method="GET")
        with urllib.request.urlopen(req, timeout=timeout_s) as resp:
            return json.loads(resp.read().decode("utf-8"))

    def _url(self, path: str) -> str:
        return self.base_url.rstrip("/") + "/" + path.lstrip("/")
