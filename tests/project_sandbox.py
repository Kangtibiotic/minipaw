"""Exercise minipaw --sandbox on Linux with a local scripted model."""

from collections import deque
import http.server
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading


PROBE = '''
import os
from pathlib import Path
import subprocess
import sys

project = Path(__file__).resolve().parent
sibling = project.parent / "sibling" / "secret.txt"

def denied(operation):
    try:
        operation()
    except PermissionError:
        return
    raise AssertionError("opened a path outside the sandbox")

assert (project / "input.txt").read_text() == "project data"
(project / "inside.txt").write_text("project write allowed")
denied(lambda: os.listdir("/"))
denied(lambda: os.listdir(project.parent))
denied(sibling.read_text)
denied((project / "link.txt").read_text)
denied((project.parent / "runtime/minipaw.json").read_text)
denied(lambda: sibling.write_text("changed"))
child = subprocess.run(["/bin/sh", "-c", 'cat "$1"', "probe", str(sibling)],
                       capture_output=True, text=True)
assert child.returncode != 0 and not child.stdout
assert "SANDBOX_TEST_SECRET" not in os.environ
if len(sys.argv) > 1:
    try:
        os.read(int(sys.argv[1]), 1)
    except OSError:
        pass
    else:
        raise AssertionError("inherited an external file descriptor")
print("sandbox probe passed")
'''


def run(binary, root, port, answers):
    project = root / "project"
    workdir = project / "src"
    runtime = root / "runtime"
    sibling = root / "sibling"
    for path in [workdir, runtime, sibling]:
        path.mkdir(parents=True)
    (project / "input.txt").write_text("project data")
    (workdir / "artifact.txt").write_text("acceptance data")
    (project / "probe.py").write_text(PROBE)
    secret = sibling / "secret.txt"
    secret.write_text("sibling secret")
    (project / "link.txt").symlink_to(secret)
    (project / "directory-link").symlink_to(sibling, target_is_directory=True)
    (runtime / "minipaw.json").write_text(json.dumps({"agents": {"primary": {
        "provider": "openai", "url": f"http://127.0.0.1:{port}/v1", "model": "scripted",
    }}}))
    env = {"PATH": os.defpath, "HOME": str(root), "MINIPAW_HOME": str(runtime),
           "MINIPAW_ALLOW_EXEC": "1", "SANDBOX_TEST_SECRET": "parent environment"}

    def cli(*args, mode=None, stdin=None, code=0, pass_fds=()):
        flags = [mode, "--project", str(project)] if mode else ["--project", str(project)]
        result = subprocess.run([str(binary), *flags, *args], cwd=root, env=env, input=stdin,
                                pass_fds=pass_fds, capture_output=True, text=True, timeout=20)
        assert result.returncode == code, (result.stdout, result.stderr)
        return result.stdout + result.stderr

    probes = ("/read input.txt\n/read ../sibling/secret.txt\n/read link.txt\n"
              "/ls /\n/ls ../sibling\n/ls directory-link\n")
    with secret.open() as inherited:
        output = cli("run", mode="--sandbox", pass_fds=(inherited.fileno(),),
                     stdin=probes + f"/exec python3 probe.py {inherited.fileno()}\n/quit\n")
    assert "project data" in output and "sibling secret" not in output, output
    assert output.count("Permission denied") == 5, output
    assert "sandbox probe passed" in output, output
    assert (project / "inside.txt").is_file() and secret.read_text() == "sibling secret"

    output = cli("run", mode="--sandbox=strict",
                 stdin="/read input.txt\n/exec /usr/bin/python3 -c 'print(10)'\n/quit\n")
    assert "project data" in output and "Permission denied" in output, output
    output = cli("run", stdin="/read ../sibling/secret.txt\n/quit\n")
    assert "sibling secret" in output, output

    spec = root / "task.json"
    spec.write_text(json.dumps({
        "goal": "Wait for the event and verify the project sandbox.",
        "workdir": "src",
        "triggers": {"resume": {"kind": "event"}},
        "checks": [
            {"kind": "file", "path": "artifact.txt", "contains": "acceptance data"},
            {"kind": "command", "program": "python3", "args": ["../probe.py"],
             "reuse_inputs": ["artifact.txt"]},
        ],
    }))
    answers.extend([
        '{"steps":[{"id":"probe","kind":"how","goal":"Wait, then probe the project boundary","needs":[]}]}',
        'DONE: {"outcome":"wait","trigger":"resume","note":"Waiting for the test signal."}',
    ])
    command = ("task", "long")
    assert "[waiting]" in cli(*command, "start", "sandbox", str(spec), mode="--sandbox")
    assert not answers
    state = cli(*command, "show", "sandbox")
    assert '"project_sandbox": "tools"' in state
    cli(*command, "run", "sandbox", mode="--sandbox=strict", code=1)
    cli(*command, "signal", "sandbox", "resume")
    answers.extend([
        f"EXEC: cat {secret}",
        "EXEC: python3 ../probe.py",
        'DONE: {"outcome":"complete","note":"Probe complete.","artifacts":["artifact.txt"]}',
    ])
    output = cli(*command, "run", "sandbox")
    assert "[done]" in output and not answers, output
    evidence = cli(*command, "evidence", "sandbox", "3")
    evidence = json.loads(evidence[evidence.index("{"):])
    assert [tool["ok"] for tool in evidence["tools"]] == [False, True], evidence
    evidence = cli(*command, "evidence", "sandbox", "4")
    evidence = json.loads(evidence[evidence.index("{"):])
    assert [tool["ok"] for tool in evidence["tools"]] == [True, True], evidence
    assert "sandbox probe passed" in evidence["tools"][1]["result"], evidence
    print("Project sandbox passed for built-ins, commands, descendants, strict mode, resume, and acceptance.")


def main():
    if len(sys.argv) != 2:
        raise SystemExit("usage: python3 tests/project_sandbox.py <path-to-minipaw>")
    answers = deque()

    class Model(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            if not answers or body["model"] != "scripted":
                self.send_error(500)
                return
            reply = json.dumps({"choices": [{"message": {"content": answers.popleft()}}]}).encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(reply)))
            self.end_headers()
            self.wfile.write(reply)

        def log_message(self, *_):
            pass

    with (tempfile.TemporaryDirectory(prefix="minipaw-project-sandbox-") as directory,
          http.server.ThreadingHTTPServer(("127.0.0.1", 0), Model) as server):
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            run(Path(sys.argv[1]).resolve(), Path(directory), server.server_port, answers)
        finally:
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    main()
