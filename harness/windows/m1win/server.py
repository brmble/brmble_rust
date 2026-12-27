"""The local Mumble server: one throw-away docker container, reachable from this PC only."""

from __future__ import annotations

import collections
import contextlib
import functools
import hashlib
import os
import re
import secrets
import socket
import ssl
import statistics
import struct
import subprocess
import time

from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.serialization import Encoding, NoEncryption, PrivateFormat

from .guard import Refused
from .link import Gate
from .mumble import LISTENER, TALKER, self_signed

IMAGE = "mumblevoip/mumble-server:v1.5.939"
PREFIX = "m1win-"
LABEL = "brmble.m1win"
HOST = "127.0.0.1"

# The server runs for as long as our end of its input stays open. When this process dies, in whatever way,
# Windows closes the pipe, `cat` ends, and the container stops and removes itself. LIMIT is a second stop.
# A server that does not listen gets 5 seconds. The container ends with its first process, so with this one.
OFFICIAL = "/entrypoint.sh /usr/bin/mumble-server"
RUN = (
    'printf %s "$OWN_CERT" >/tmp/cert.pem; printf %s "$OWN_KEY" >/tmp/key.pem; unset OWN_CERT OWN_KEY; '
    f"{OFFICIAL} & server=$!; "
    'timeout -k 5 "$LIMIT" cat >/dev/null; '
    "kill $server; (sleep 5; kill -9 $server) & wait $server"
)
LOCAL_PIPE = re.compile(r"npipe:////\./pipe/[\w.-]+")


class ServerError(RuntimeError):
    pass


class WrongServer(ServerError):
    """What answers is not the server we started, or it is shared with someone else."""


def presented_certificate(host: str, port: int) -> str:
    """SHA-1 of the certificate that answers there, in the form in which Mumble pins it."""
    context = ssl.create_default_context()
    context.check_hostname, context.verify_mode = False, ssl.CERT_NONE
    with socket.create_connection((host, port), timeout=3) as raw, context.wrap_socket(raw) as tls:
        return hashlib.sha1(tls.getpeercert(binary_form=True)).hexdigest()


@functools.cache
def docker_command() -> tuple[str, ...]:
    """`docker`, tied to the engine on this PC. `Refused` if it would go to another computer.

    The voice goes to the server that docker starts, so that server has to be here. The address is part of
    every command, so nothing that changes later can lead elsewhere.
    """
    if os.environ.get("DOCKER_HOST"):
        raise Refused("DOCKER_HOST is set, so docker may start our server on another computer")
    address = _run(["docker", "context", "inspect", "--format", "{{.Endpoints.docker.Host}}"], 30).stdout
    if not LOCAL_PIPE.fullmatch(address.strip()):
        raise Refused("docker does not go to a local pipe, so our server may start on another computer")
    return "docker", "--host", address.strip()


def _run(command: list[str], timeout: float) -> subprocess.CompletedProcess:
    try:
        result = subprocess.run(
            command, capture_output=True, text=True, timeout=timeout, encoding="utf-8", errors="replace"
        )
    except subprocess.TimeoutExpired as error:
        raise ServerError(f"docker did not answer within {timeout:g} s") from error
    if result.returncode != 0:
        raise ServerError(f"docker failed: {result.stderr.strip()[:400]}")
    return result


def _docker(*arguments: str, timeout: float = 60) -> str:
    return _run([*docker_command(), *arguments], timeout).stdout.strip()


def free_port() -> int:
    """A port that is free for TCP and UDP. Mumble needs the same number for both.

    Not from the range that Windows hands out (49152 and up): other test programs on this PC ask for a port
    there, and once two of them got the same one.
    """
    for _ in range(50):
        port = 20000 + secrets.randbelow(20000)
        try:
            for kind in (socket.SOCK_STREAM, socket.SOCK_DGRAM):
                with socket.socket(socket.AF_INET, kind) as probe:
                    probe.bind((HOST, port))
        except OSError:
            continue
        return port
    raise ServerError("no free port found")


def remove_leftovers(owner_alive) -> list[str]:
    """Remove our containers whose starting process is gone, as told by `owner_alive(pid)`."""
    removed = []
    listing = _docker(
        "ps", "-a", "--filter", f"label={LABEL}", "--format", f'{{{{.Names}}}} {{{{.Label "{LABEL}"}}}}'
    )
    for line in listing.splitlines():
        name, _, pid = line.partition(" ")
        if name.startswith(PREFIX) and pid.isdigit() and not owner_alive(int(pid)):
            _docker("rm", "-f", name)
            removed.append(name)
    return removed


class Server:
    """Context manager around the container. `--rm` and the label make it removable after a crash too."""

    def __init__(self, bandwidth: int = 558000, limit_seconds: float = 4 * 3600, gated: bool = False) -> None:
        self._bandwidth, self._limit = bandwidth, limit_seconds
        self._process: subprocess.Popen | None = None
        self.name = f"{PREFIX}server-{secrets.token_hex(4)}"
        self.port = self.tcp_port = 0
        self._gated, self.gate = gated, None
        key, certificate = self_signed(self.name)
        self._certificate = certificate.public_bytes(Encoding.PEM).decode()
        self._key = key.private_bytes(Encoding.PEM, PrivateFormat.PKCS8, NoEncryption()).decode()
        self.certificate_sha1 = certificate.fingerprint(hashes.SHA1()).hex()
        self.certificate_sha256 = certificate.fingerprint(hashes.SHA256()).hex()
        self.password = secrets.token_urlsafe(16)  # so that no other test program can join by accident

    def __enter__(self) -> Server:
        self.port = self.tcp_port = free_port()
        if self._gated:  # clients come to `port`, where a gate decides if TCP goes on to the server
            self.tcp_port = free_port()
        self._process = subprocess.Popen(
            [
                *docker_command(),
                "run",
                "-i",
                "--rm",
                "--pull",
                "never",
                "--name",
                self.name,
                "--label",
                f"{LABEL}={os.getpid()}",
                "--memory",
                "256m",
                "-p",
                f"{HOST}:{self.tcp_port}:64738/tcp",
                "-p",
                f"{HOST}:{self.port}:64738/udp",
                "-e",
                f"LIMIT={int(self._limit)}",
                "-e",
                f"MUMBLE_CONFIG_BANDWIDTH={self._bandwidth}",
                "-e",
                f"MUMBLE_CONFIG_SERVERPASSWORD={self.password}",
                "-e",
                f"OWN_CERT={self._certificate}",
                "-e",
                f"OWN_KEY={self._key}",
                "-e",
                "MUMBLE_CONFIG_SSLCERT=/tmp/cert.pem",
                "-e",
                "MUMBLE_CONFIG_SSLKEY=/tmp/key.pem",
                "-e",
                "MUMBLE_CONFIG_WELCOMETEXT=",
                "-e",
                "MUMBLE_CONFIG_USERS=10",
                "-e",
                # Our own checks would count as an attack: ten connections in two minutes from one address.
                "MUMBLE_CONFIG_AUTOBANATTEMPTS=0",
                "--entrypoint",
                "sh",
                IMAGE,
                "-c",
                RUN,
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            creationflags=subprocess.CREATE_NO_WINDOW,
        )  # its own console, so Ctrl+C reaches only us
        try:
            self._wait_until_ready()
            if self._gated:
                self.gate = Gate(HOST, self.port, (HOST, self.tcp_port))
        except BaseException:
            self.close()
            raise
        return self

    def __exit__(self, *_: object) -> None:
        self.close()

    def close(self) -> None:
        if self.gate is not None:
            self.gate.close()
        if self._process is None:
            return
        self._process.stdin.close()
        try:
            self._process.wait(15)
        except subprocess.TimeoutExpired:
            self._process.kill()
            with contextlib.suppress(ServerError):  # it ends by itself after its limit
                _docker("rm", "-f", self.name)
        self._process = None

    def log(self) -> str:
        result = _run([*docker_command(), "logs", self.name], 30)
        return result.stdout + result.stderr

    def joined(self) -> collections.Counter:
        """How often each user name has logged in so far."""
        return collections.Counter(re.findall(r"<\d+:([\w-]+)\(-1\)> Authenticated", self.log()))

    def udp_datagrams(self) -> tuple[int, int]:
        """Datagrams the server received and sent so far: proof that voice went over UDP."""
        table = _docker("exec", self.name, "cat", "/proc/net/snmp")
        names, values = (line.split() for line in table.splitlines() if line.startswith("Udp:"))
        counters = dict(zip(names, values, strict=True))
        return int(counters["InDatagrams"]), int(counters["OutDatagrams"])

    def verify(self) -> None:
        """Prove that TCP and UDP on our port reach this very container, and nobody else is in it.

        Docker's port forwarding has led to the container of another test on this PC, more than once. We made
        the certificate ourselves, and the UDP counter is read inside our own container.
        """
        if presented_certificate(HOST, self.tcp_port) != self.certificate_sha1:
            raise WrongServer("another server answers on our TCP port")
        before = self.udp_datagrams()[0]
        pings = self.udp_round_trips(20)
        if self.udp_datagrams()[0] - before < pings["sent"] - pings["lost"]:
            raise WrongServer("another server answers on our UDP port")
        if strangers := set(self.joined()) - {TALKER, LISTENER}:
            raise WrongServer(f"{len(strangers)} user(s) that are not ours logged in to our server")

    def _wait_until_ready(self, limit: float = 30) -> None:
        deadline = time.monotonic() + limit
        while time.monotonic() < deadline:
            try:
                presented_certificate(HOST, self.tcp_port)
                return self.verify()
            except OSError:
                time.sleep(0.3)
        raise ServerError(f"the server did not answer within {limit:g} s; log: {self.log()[-400:]}")

    def udp_round_trips(self, count: int = 200, interval: float = 0.01) -> dict:
        """Round trip of Mumble's own UDP ping, sent at the pace of voice packets.

        If UDP does not arrive, Mumble tunnels voice through TCP and the measurement is worthless.
        """
        times, lost = [], 0
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
            udp.settimeout(0.5)
            for number in range(count):
                sent = time.perf_counter()
                udp.sendto(struct.pack(">IQ", 0, number), (HOST, self.port))
                try:
                    while struct.unpack_from(">Q", udp.recv(64), 4)[0] != number:
                        pass
                    times.append(1000 * (time.perf_counter() - sent))
                except OSError:
                    lost += 1
                    if lost > 5 and not times:
                        break
                time.sleep(interval)
        if not times:
            raise ServerError("UDP does not reach the server; Mumble would tunnel voice through TCP")
        times.sort()
        return {
            "sent": count,
            "lost": lost,
            "median_ms": round(statistics.median(times), 3),
            "p95_ms": round(times[int(0.95 * len(times))], 3),
            "max_ms": round(times[-1], 3),
        }
