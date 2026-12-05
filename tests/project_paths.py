"""Local CLI regression. See --help for the fixture arguments."""

import argparse
from collections import deque
import http.server
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading


GOAL = "用 Python 写一个 24 点游戏，能随机出可解的题并给出解答。请自行设计、实现并运行测试。"
TASK = "first-run"


def step(step_id, kind, goal, *needs):
    return {"id": step_id, "kind": kind, "goal": goal, "needs": needs}


def done(note, *artifacts):
    return "DONE: " + json.dumps({"outcome": "complete", "note": note, "artifacts": artifacts})


def save(path, value):
    path.write_text(json.dumps(value), encoding="utf-8")


def run_regression(binary, game, archive, root, responses, requests, port):
    launch = root / "launch"
    home = root / "home"
    runtime = root / "runtime"
    game24 = root / "game24"
    other = root / "other project"
    subdir = other / "source"
    legacy_workdir = root / "legacy source"
    for path in (launch, home, runtime, game24, subdir, legacy_workdir):
        path.mkdir(parents=True)
    (root / "alias").symlink_to(other, target_is_directory=True)
    save(runtime / "minipaw.json", {"agents": {"primary": {
        "provider": "openai", "url": f"http://127.0.0.1:{port}/v1", "model": "scripted",
    }}})
    env = {"PATH": os.defpath, "HOME": str(home), "LANG": "C.UTF-8",
           "MINIPAW_HOME": str(runtime), "MINIPAW_ALLOW_EXEC": "1",
           "MINIPAW_EXEC_ALLOWLIST": "python3,sh,pwd"}

    def cli(*args, project=None, cwd=launch, extra=None, stdin=None, code=0):
        command = [str(binary)]
        if project is not None:
            command.extend(("--project", str(project)))
        command.extend(map(str, args))
        result = subprocess.run(command, cwd=cwd, env=env | (extra or {}), input=stdin,
                                text=True, capture_output=True, timeout=20)
        assert result.returncode == code, (command, result.returncode, result.stdout, result.stderr)
        return result.stdout

    def long(verb, *args, **kwargs):
        return cli("task", "long", verb, TASK, *args, **kwargs)

    def read_round(number, **kwargs):
        output = long("evidence", number, **kwargs)
        return json.loads(output[output.index("{"):])

    def write_game(label):
        test = f"import game24\ngame24.self_test()\nprint({label!r})\n"
        return "EXEC: python3 -c " + json.dumps(
            "from pathlib import Path; "
            f"Path('game24.py').write_text({game!r}); "
            f"Path('test_game24.py').write_text({test!r})", ensure_ascii=False,
        )

    responses.extend([
        json.dumps({"steps": [step("inspect", "why", "List the empty project"),
                              step("build", "how", "Write and test the game", "inspect")]}),
        "EXEC: ls .",
        done("The game24 project is empty."),
        "EXEC: evidence 2 1",
        write_game("game24 test passed"),
        "EXEC: python3 -B test_game24.py",
        done("Game24 built and tested.", "game24.py", "test_game24.py"),
    ])
    assert "[done]" in long("ask", GOAL, project="../game24",
                            extra={"MINIPAW_PROJECT_DIR": str(other)})
    assert not responses
    assert {p.name for p in game24.iterdir()} == {"game24.py", "test_game24.py"}
    assert read_round(2, project=game24)["tools"] == [
        {"cmd": "ls .", "ok": True, "result": ""}
    ]
    assert "Tool 1 (ls .), ok=true" in json.dumps(requests, ensure_ascii=False)
    game_test = read_round(3, project=game24)["tools"][-1]
    assert game_test["ok"] and "game24 test passed" in game_test["result"], game_test
    assert "python3 -B test_game24.py" in long("trajectory", "--round", 3, project=game24)
    print("Empty project, 24-point artifacts, test execution, and archived tool evidence passed.")

    spec = launch / "spec.json"
    save(spec, {"goal": GOAL, "workdir": "source", "triggers": {"resume": {"kind": "event"}},
                "checks": [{"kind": "command", "program": "python3",
                            "args": ["-B", "test_game24.py"]}]})
    responses.extend([
        json.dumps({"steps": [step("build", "how", "Wait for the operator, then write and test the game")]}),
        "EXEC: ls .",
        'DONE: {"outcome":"wait","trigger":"resume","note":"Waiting for the operator."}',
    ])
    assert "[waiting]" in long("start", spec.name, extra={"MINIPAW_PROJECT_DIR": "../alias"})
    stores = list((runtime / "memory/long-tasks/.projects").glob(f"*/{TASK}"))
    assert len(stores) == 2 and all((store / "checkpoint.json").is_file() for store in stores)
    saved = {json.loads((store / "task.json").read_text())["project_dir"]: store for store in stores}
    state_file = saved[str(other)] / "task.json"
    waiting = json.loads(state_file.read_text())
    assert waiting["workdir"] == str(subdir)
    save(state_file, waiting | {"project_dir": str(game24)})
    long("run", project=other, code=1)
    save(state_file, waiting)
    assert "Waiting for resume" in long("show", project=other)
    assert "Game24 built and tested." in long("show", cwd=game24)
    long("signal", "resume", project=root / "alias")
    responses.extend([
        "EXEC: evidence 2 1",
        "EXEC: pwd",
        write_game("other project test passed"),
        done("Other project built and tested.", "game24.py", "test_game24.py"),
    ])
    assert "[done]" in long("run", project=other)
    assert {p.name for p in other.iterdir()} == {"source"}
    assert {p.name for p in subdir.iterdir()} == {"game24.py", "test_game24.py"}
    other_test = read_round(4, project=other)["tools"][-1]
    assert other_test["ok"] and "other project test passed" in other_test["result"], other_test
    assert "Other project built and tested." in long("trajectory", project=other)
    assert "Other project built and tested." not in long("trajectory", project=game24)
    assert str(subdir) in long("evidence", 3, project=other)
    ordinary = cli("run", project=game24, stdin="/ls\n/read test_game24.py\n/exec pwd\n/quit\n")
    assert "test_game24.py" in ordinary and "import game24" in ordinary and str(game24) in ordinary
    assert not (launch / "prompts").exists()
    assert (runtime / "prompts/minihow.md").is_file()
    assert (runtime / "memory/minipaw.sqlite3").is_file()
    cli("run", stdin="/quit\n", extra={"MINIPAW_SQLITE_PATH": "alternate.sqlite3"})
    assert (runtime / "alternate.sqlite3").is_file()
    assert not responses and str(runtime) not in json.dumps(requests, ensure_ascii=False)
    print("Same task ID, environment and CLI precedence, canonical alias, wait, and resume passed.")

    project_skills = other / ".minipaw/skills"
    project_skills.mkdir(parents=True)
    (project_skills / "pwd.md").write_text("---\nname: cwd\nterms: [cwd]\nexec: pwd\n---\nReport cwd.\n")
    denied = cli("run", project=other, stdin="/exec pwd\n/quit\n", extra={"MINIPAW_ALLOW_EXEC": "0"})
    assert "exec denied" in denied

    legacy = runtime / "memory/long-tasks/legacy-resume"
    legacy.mkdir()
    task = json.loads((saved[str(other)] / "task.json").read_text())
    task.pop("project_dir")
    task.update(workdir=str(legacy_workdir), status="ready", reason="", steps=[],
                rounds=0, model_calls=0, tool_calls=0, acceptance_requested=False)
    task["spec"].update(checks=[], triggers={})
    save(legacy / "task.json", task)
    responses.extend([
        json.dumps({"steps": [step("read", "how", "Print the working directory")]}),
        "EXEC: pwd",
        done("Printed the saved working directory."),
    ])
    legacy_env = {"MINIPAW_WORKSPACE": str(runtime), "MINIPAW_HOME": str(root / "unused")}
    assert "[done]" in cli("task", "long", "run", "legacy-resume", extra=legacy_env)
    assert str(legacy_workdir) in cli("task", "long", "evidence", "legacy-resume", 2, extra=legacy_env)
    assert not (root / "unused").exists()

    if archive:
        evidence = json.loads(archive.read_text())
        legacy = runtime / "memory/long-tasks/game24"
        legacy.mkdir()
        save(legacy / "task.json", evidence["task"])
        for number, round_ in enumerate(evidence["rounds"], 1):
            save(legacy / f"round-{number}.json", round_)
        before = {p.name: p.read_bytes() for p in legacy.iterdir()}
        assert GOAL in cli("task", "long", "show", "game24", extra=legacy_env)
        assert "game24" in cli("task", "long", "trajectory", "game24", extra=legacy_env)
        assert json.dumps(evidence["rounds"][1]["action"]) in cli(
            "task", "long", "evidence", "game24", 2, extra=legacy_env)
        assert {p.name: p.read_bytes() for p in legacy.iterdir()} == before
    assert not responses
    print("Legacy saved working directory and original archive lookup passed." if archive
          else "Legacy saved working directory and lookup passed.")

    bad_home = root / "bad-runtime"
    bad_home.mkdir()
    (bad_home / "prompts").touch()
    cli("run", stdin="/ls\n/quit\n", extra={"MINIPAW_HOME": str(bad_home)})
    assert set(launch.iterdir()) == {spec}
    cli("run", stdin="/quit\n", extra={"MINIPAW_HOME": ""})
    assert (home / ".minipaw/prompts/minihow.md").is_file()
    cli("uninstall", "--purge", "--yes", project=game24, extra={"MINIPAW_HOME": str(game24)}, code=2)
    cli("uninstall", "--purge", "--yes", project=other, extra={"MINIPAW_WORKSPACE": str(game24)})
    assert not runtime.exists() and (game24 / "game24.py").is_file()
    print("Prompt installation fallback, default runtime home, and uninstall scope passed.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="path to minipaw built with the sqlite feature")
    parser.add_argument("game", type=Path, help="24-point fixture exposing self_test()")
    parser.add_argument("--legacy-evidence", type=Path, help="optional archived runtime-evidence.json")
    args = parser.parse_args()
    responses = deque()
    requests = []

    class Model(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            requests.extend(request["messages"])
            if self.path != "/v1/chat/completions" or not responses:
                self.send_error(500, "Unexpected scripted request")
                return
            body = json.dumps({"choices": [{"message": {"content": responses.popleft()}}]}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_):
            pass

    with (tempfile.TemporaryDirectory(prefix="minipaw-project-paths-") as root,
          http.server.ThreadingHTTPServer(("127.0.0.1", 0), Model) as server):
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            run_regression(args.binary.resolve(), args.game.read_text(), args.legacy_evidence,
                           Path(root).resolve(), responses, requests, server.server_port)
        finally:
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    main()
