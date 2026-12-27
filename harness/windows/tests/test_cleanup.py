"""Nothing may stay behind, however the harness ends. Uses docker and a harmless child process, no audio."""

import os
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest
import win32api
import win32con
import win32gui
import win32process

from m1win import server
from m1win.guard import Refused, Sandbox, process_alive

ROOT = Path(__file__).parents[1]
LIMIT_CODE, CTRL_C_CODE, KILL_CODE = 4, 130, 9

# A harness in the middle of a run: server up, and a client that would never end by itself.
HARNESS = """
import ctypes, sys, tempfile, threading, time
from pathlib import Path
from m1win.guard import Sandbox, TimeLimit, accept_ctrl_c
from m1win.server import Server
folder = Path(tempfile.gettempdir())
accept_ctrl_c()
try:
    with Server() as server, Sandbox() as sandbox:
        sleeper = [sys.executable, "-c", "import time; time.sleep(600)"]
        child = sandbox.start(sleeper, folder, Path(sys.argv[2]))
        print(server.name, child.pid, flush=True)
        if sys.argv[1] == "limit":
            TimeLimit(1)
        if sys.argv[1] == "ctrl-c":
            threading.Timer(1, lambda: ctypes.windll.kernel32.GenerateConsoleCtrlEvent(0, 0)).start()
        while True:
            time.sleep(0.2)
except KeyboardInterrupt:
    sys.exit(130)
"""


def containers() -> list[str]:
    listing = subprocess.run(
        [*server.docker_command(), "ps", "-a", "--filter", f"label={server.LABEL}", "--format", "{{.Names}}"],
        capture_output=True, text=True, check=True, timeout=60,
    )  # fmt: skip
    return listing.stdout.split()


def wait_until(condition, seconds=25) -> bool:
    deadline = time.monotonic() + seconds
    while not condition():
        if time.monotonic() > deadline:
            return False
        time.sleep(0.3)
    return True


@pytest.mark.parametrize(
    "ending, code", [("kill", KILL_CODE), ("ctrl-c", CTRL_C_CODE), ("limit", LIMIT_CODE)]
)
def test_nothing_is_left_after(ending, code, tmp_path):
    hidden = subprocess.STARTUPINFO(dwFlags=subprocess.STARTF_USESHOWWINDOW, wShowWindow=win32con.SW_HIDE)
    harness = subprocess.Popen(
        [sys.executable, "-c", HARNESS, ending, str(tmp_path / "out")],
        cwd=ROOT, stdout=subprocess.PIPE, text=True, startupinfo=hidden,
        creationflags=subprocess.CREATE_NEW_CONSOLE,  # so that a real Ctrl+C reaches only this harness
    )  # fmt: skip
    line = ""
    try:
        while len(line.split()) != 2:
            line = harness.stdout.readline()
            assert line, "the harness did not start"
        name, child = line.split()[0], int(line.split()[1])
        assert process_alive(child) and name in containers()
        if ending == "kill":
            # Not harness.kill(): a virtual environment starts Python through a launcher process.
            _kill(_python_of(harness.pid))
        assert harness.wait(30) == code
        assert wait_until(lambda: not process_alive(child), 5), "the client survived"
        assert wait_until(lambda: name not in containers()), "the container survived"
    finally:
        harness.kill()


def _python_of(launcher: int) -> int:
    query = (
        f"(Get-CimInstance Win32_Process -Filter 'ParentProcessId={launcher}' | ? Name -like 'py*').ProcessId"
    )
    found = subprocess.run(["pwsh", "-NoProfile", "-c", query], capture_output=True, text=True, timeout=60)
    return int(found.stdout.split()[0]) if found.stdout.split() else launcher


def _kill(pid: int) -> None:
    handle = win32api.OpenProcess(win32con.PROCESS_TERMINATE, False, pid)
    win32process.TerminateProcess(handle, KILL_CODE)


def test_children_run_on_a_hidden_desktop(tmp_path):
    script = (
        "import tkinter as tk; root = tk.Tk(); root.title('Mumble | m1win-talker'); "
        "root.protocol('WM_DELETE_WINDOW', lambda: (print('closed'), root.destroy())); root.mainloop()"
    )
    with Sandbox() as sandbox:
        child = sandbox.start([sys.executable, "-c", script], tmp_path, tmp_path / "out")
        assert wait_until(lambda: "Mumble | m1win-talker" in [title for _, title, _ in sandbox.windows()], 15)
        processes = sandbox.processes()
        assert len(processes) >= 2  # also what the child started: here Python behind its launcher
        assert win32gui.FindWindow(None, "Mumble | m1win-talker") == 0, "visible on the owner's desktop"
        sandbox.close_windows()
        assert child.wait(10) == 0
    assert "closed" in (tmp_path / "out").read_text()
    assert wait_until(lambda: not any(process_alive(pid) for pid in processes), 5)


def test_containers_of_a_dead_harness_are_removed():
    with server.Server() as running:
        assert server.remove_leftovers(lambda _: True) == []
        assert running.name in containers()
        assert running.name in server.remove_leftovers(lambda _: False)
        assert running.name not in containers()


def test_a_server_that_does_not_listen_still_ends():
    stubborn = "sh -c 'trap \"\" TERM; while :; do sleep 1; done'"
    name = f"{server.PREFIX}stubborn-{os.getpid()}"
    command = [*server.docker_command(), "run", "-i", "--rm", "--pull", "never", "--name", name]
    command += ["--label", f"{server.LABEL}={os.getpid()}", "-e", "LIMIT=60", "--entrypoint", "sh"]
    script = server.RUN.replace(server.OFFICIAL, stubborn)
    assert stubborn in script
    running = subprocess.Popen([*command, server.IMAGE, "-c", script], stdin=subprocess.PIPE)
    try:
        assert wait_until(lambda: name in containers())
        begin = time.monotonic()
        running.stdin.close()
        running.wait(40)
        assert 4 < time.monotonic() - begin < 20
        assert wait_until(lambda: name not in containers())
    finally:
        running.kill()


@pytest.mark.parametrize(
    "address", ["tcp://10.0.0.9:2376", "ssh://somebody@else", "npipe:////office/pipe/docker_engine", ""]
)
def test_docker_must_be_on_this_pc(monkeypatch, address):
    def answer(command, _):
        return subprocess.CompletedProcess(command, 0, address + "\n", "")

    server.docker_command.cache_clear()
    monkeypatch.setattr(server, "_run", answer)
    try:
        with pytest.raises(Refused, match="another computer"):
            server.docker_command()
        address = "npipe:////./pipe/docker_engine"
        monkeypatch.setenv("DOCKER_HOST", address)
        with pytest.raises(Refused, match="DOCKER_HOST"):
            server.docker_command()
        monkeypatch.delenv("DOCKER_HOST")
        assert server.docker_command() == ("docker", "--host", address)
    finally:
        server.docker_command.cache_clear()


def test_docker_that_does_not_answer_is_the_fault_of_the_server(monkeypatch):
    def hang(command, **_):
        raise subprocess.TimeoutExpired(command, 1)

    server.docker_command()
    monkeypatch.setattr(server.subprocess, "run", hang)
    with pytest.raises(server.ServerError, match="did not answer"):
        server.Server().log()


def test_a_client_is_ended_when_it_cannot_be_asked(tmp_path, monkeypatch):
    def fail(_):
        raise RuntimeError("no access")

    monkeypatch.setattr(Sandbox, "close_windows", fail)
    with Sandbox() as sandbox:
        sandbox.start([sys.executable, "-c", "import time; time.sleep(600)"], tmp_path, tmp_path / "out")
        assert wait_until(lambda: len(sandbox.processes()) >= 2)
        processes = sandbox.processes()
    assert wait_until(lambda: not any(process_alive(pid) for pid in processes), 5)


def test_another_server_on_our_port_is_noticed(monkeypatch):
    with server.Server() as ours, server.Server() as other:
        ours.verify()
        monkeypatch.setattr(ours, "port", other.port)
        monkeypatch.setattr(ours, "tcp_port", other.tcp_port)
        with pytest.raises(server.WrongServer, match="TCP"):
            ours.verify()
        monkeypatch.setattr(server, "presented_certificate", lambda *_: ours.certificate_sha1)
        with pytest.raises(server.WrongServer, match="UDP"):
            ours.verify()


def test_a_stranger_on_our_server_is_noticed(monkeypatch):
    with server.Server() as ours:
        monkeypatch.setattr(ours, "joined", lambda: {"m1win-talker": 1, "a1": 1})
        with pytest.raises(server.WrongServer, match="not ours"):
            ours.verify()


def test_clients_reach_a_gated_server_only_after_the_gate_opens():
    with server.Server(limit_seconds=120, gated=True) as real:
        real.verify()  # the harness itself goes around the gate
        answers = []
        look = threading.Thread(
            target=lambda: answers.append(server.presented_certificate(server.HOST, real.port)), daemon=True
        )
        look.start()
        look.join(1)
        assert answers == []
        real.gate.open()
        look.join(5)
        assert answers == [real.certificate_sha1]
        real.gate.shut()
        with pytest.raises(OSError):
            server.presented_certificate(server.HOST, real.port)
