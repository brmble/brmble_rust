"""Asks a real Brmble server every question that the chat of our client needs, and keeps the answers.

    python probe.py ANSWERS

It starts a Mumble server and the Brmble server in Docker, both only for this machine, with secrets and
users that exist only for this run. `ANSWERS` gets one file per question, for the tests of our client.
The folder `answers` beside this file holds those of 2026-12-29.
Tokens and hashes in them are replaced. Exits with an error if something is not as we read it in the source.
"""

import base64
import http.client
import json
import os
import re
import secrets
import shutil
import struct
import subprocess
import sys
import tempfile
import time
import traceback
import zlib
from pathlib import Path
from urllib.parse import quote

from mumble import Mumble, insecure

MUMBLE = "mumblevoip/mumble-server:v1.5.939"
BRMBLE = os.environ.get(
    "BRMBLE_SERVER_IMAGE",
    "ghcr.io/brmble/brmble-server@sha256:ada5131585be2029894c91d01db25d4519b3b4bcb97a71d7a2b809d712f6cb6d",
)
DOMAIN = "probe.test"
ROOM = "Room"
RUN = f"brmble-probe-{secrets.token_hex(4)}"
HOST, PORT = "127.0.0.1", 8080
SHOWN = ("content-type", "retry-after", "location")
HIDDEN = {"accessToken", "access_token", "certHash", "token"}


def docker(*args, check=True, environment=None):
    result = subprocess.run(
        ["docker", *args], capture_output=True, text=True, env={**os.environ, **(environment or {})}
    )
    if check and result.returncode:
        raise RuntimeError(f"docker {args[0]}: {result.stderr.strip()}")
    return result.stdout + result.stderr


def start_servers():
    # Mumble takes double quotes out of its settings. The old client reads both forms.
    marker = f"{{'apiUrl':'https://{HOST}:{PORT}'}}"
    ice, appservice, administrator = (secrets.token_hex(32) for _ in range(3))
    docker("network", "create", RUN)
    # Values come from the environment, so no list of processes shows them.
    settings = {
        "MUMBLE_SUPERUSER_PASSWORD": administrator,
        "MUMBLE_CONFIG_ALLOWHTML": "true",
        "MUMBLE_CONFIG_ICE": "tcp -h 0.0.0.0 -p 6502",
        "MUMBLE_CONFIG_ICESECRETWRITE": ice,
        "MUMBLE_CONFIG_WELCOMETEXT": f"Welcome<!--brmble:{marker}-->",
        "MUMBLE_CONFIG_IMAGEMESSAGELENGTH": "0",
        "MUMBLE_CONFIG_TEXTMESSAGELENGTH": "0",
        "MUMBLE_ACCEPT_UNKNOWN_SETTINGS": "true",
    }
    run(f"{RUN}-mumble", ["--network-alias", "mumble", "--publish", f"{HOST}:64738:64738"], settings, MUMBLE)
    settings = {
        "MATRIX_SERVER_NAME": DOMAIN,
        "MATRIX_APPSERVICE_TOKEN": appservice,
        "Ice__Host": "mumble",
        "Ice__Port": "6502",
        "Ice__Secret": ice,
        # The server does not start without it.
        "Games__RealtimePublicWebSocketUrl": f"wss://{HOST}:{PORT}/games/realtime",
    }
    run(f"{RUN}-brmble", ["--publish", f"{HOST}:{PORT}:8080"], settings, BRMBLE)
    return administrator


def run(name, options, settings, image):
    names = [part for key in settings for part in ("--env", key)]
    docker("run", "--detach", "--name", name, "--network", RUN, *options, *names, image, environment=settings)


def stop_servers():
    for name in (f"{RUN}-brmble", f"{RUN}-mumble"):
        docker("rm", "--force", "--volumes", name, check=False)
    docker("network", "rm", RUN, check=False)


def certificate(folder, name):
    path = Path(folder) / f"{name}.pem"
    key = Path(folder) / f"{name}.key"
    command = ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", f"/CN={name}"]
    subprocess.run([*command, "-keyout", str(key), "-out", str(path)], check=True, capture_output=True)
    path.write_text(key.read_text() + path.read_text())
    return str(path)


class Answers:
    """Everything that was asked, and what is as expected."""

    def __init__(self, folder):
        self.folder = Path(folder)
        self.folder.mkdir(parents=True, exist_ok=True)
        self.count, self.checks, self.facts, self.secrets = 0, [], [], {}

    def hide(self, value, key=None):
        if isinstance(value, dict):
            return {name: self.hide(inner, name) for name, inner in value.items()}
        if isinstance(value, list):
            return [self.hide(inner) for inner in value]
        if key in HIDDEN and isinstance(value, str) and value:
            return self.secrets.setdefault(value, f"HIDDEN-{len(self.secrets) + 1}")
        return value

    def keep(self, name, content):
        self.count += 1
        text = json.dumps(self.hide(content), indent=2, ensure_ascii=False)
        # The same value can also be in a place without such a name.
        for secret, shown in self.secrets.items():
            text = text.replace(secret, shown)
        path = self.folder / f"{self.count:02}-{name}.json"
        path.write_text(text + "\n", encoding="utf-8", newline="\n")

    def check(self, what, good, seen=""):
        self.checks.append((what, bool(good), str(seen)))
        print("ok  " if good else "FAIL", what, "" if good else self.clean(seen), flush=True)

    def fact(self, what, value):
        """Something that we want to know, and that can go either way."""
        self.facts.append((what, value))
        print("fact", what, "->", self.clean(value), flush=True)

    def clean_all(self, text):
        text = str(text)
        for secret, shown in self.secrets.items():
            text = text.replace(secret, shown)
        return text

    def clean(self, text):
        return self.clean_all(text)[:500]


class User:
    def __init__(self, answers, name=None, pem=None):
        self.answers, self.name, self.context, self.token = answers, name, insecure(pem), None

    def ask(self, name, method, path, body=None, kind="application/json", matrix=False, token=None):
        """`name` is None for a question that is not kept."""
        line = http.client.HTTPSConnection(HOST, PORT, context=self.context, timeout=60)
        headers = {}
        data = body
        if body is not None:
            headers["Content-Type"] = kind
            data = body if isinstance(body, bytes) else json.dumps(body).encode()
        if matrix:
            headers["Authorization"] = f"Bearer {token or self.token}"
        line.request(method, path, body=data, headers=headers)
        answer = line.getresponse()
        content = answer.read()
        line.close()
        try:
            parsed = json.loads(content)
        except ValueError:
            parsed = None
        if name:
            shown = {"bytes": len(content)} if parsed is None else parsed
            asked = {"method": method, "path": path}
            if body is not None:
                asked["body"] = {"bytes": len(body)} if isinstance(body, bytes) else body
            headers = {key.lower(): value for key, value in answer.getheaders() if key.lower() in SHOWN}
            self.answers.keep(name, {"request": asked, "status": answer.status, "headers": headers, "body": shown})
        return answer.status, parsed

    def matrix(self, name, method, path, body=None, **more):
        return self.ask(name, method, "/_matrix/client/v3" + path, body, matrix=True, **more)

    def log_in(self, name):
        status, answer = self.ask(name, "POST", "/auth/token", {"mumbleUsername": self.name})
        if status == 200:
            self.token = answer["matrix"]["accessToken"]
        return status, answer

    def send(self, name, room, content, transaction=None):
        transaction = transaction or secrets.token_hex(8)
        path = f"/rooms/{quote(room)}/send/m.room.message/{transaction}"
        return self.matrix(name, "PUT", path, content)

    def sync(self, name, rooms, since=None, limit=20, wait=0):
        kinds = ["m.room.message", "m.room.redaction", "m.reaction"]
        quiet = {"types": []}
        rules = {
            "presence": quiet,
            "account_data": quiet,
            "room": {
                "rooms": rooms,
                "timeline": {"limit": limit, "types": kinds, "lazy_load_members": True},
                "state": {"types": ["m.room.member"], "lazy_load_members": True},
                "ephemeral": quiet,
                "account_data": quiet,
            },
        }
        path = f"/sync?timeout={wait}&filter={quote(json.dumps(rules, separators=(',', ':')))}"
        return self.matrix(name, "GET", path + (f"&since={quote(since)}" if since else ""))

    def finds(self, name, room, since, wanted, seconds=15):
        """Syncs until an event is there for which `wanted` is true. Keeps the last answer."""
        end = time.monotonic() + seconds
        while True:
            _, answer = self.sync(None, [room], since, wait=1000)
            found = [event for event in events(answer, room) if wanted(event)]
            if found or time.monotonic() > end:
                if name:
                    self.answers.keep(name, {"body": answer})
                return found
            time.sleep(0.2)


def events(answer, room):
    joined = ((answer or {}).get("rooms") or {}).get("join") or {}
    return ((joined.get(room) or {}).get("timeline") or {}).get("events") or []


def says(text):
    return lambda event: text in str(event.get("content", {}).get("body", ""))


class WebSocket:
    """Reads the messages of `/ws`."""

    def __init__(self, context):
        import socket

        self.line = context.wrap_socket(socket.create_connection((HOST, PORT), timeout=30))
        key = base64.b64encode(secrets.token_bytes(16)).decode()
        self.line.sendall(
            f"GET /ws?pv=1 HTTP/1.1\r\nHost: {HOST}:{PORT}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n".encode()
        )
        self.data = b""
        while b"\r\n\r\n" not in self.data:
            part = self.line.recv(4096)
            if not part:
                break
            self.data += part
        head, _, self.data = self.data.partition(b"\r\n\r\n")
        self.status = int(head.split(b" ")[1])

    def messages(self, seconds):
        end, found, text = time.monotonic() + seconds, [], b""
        while True:
            frame = self.frame()
            if frame:
                last, kind, content = frame
                if kind in (0, 1):
                    text += content
                    if last:
                        found.append(json.loads(text))
                        text = b""
                continue
            left = end - time.monotonic()
            if left <= 0:
                return found
            self.line.settimeout(left)
            try:
                part = self.line.recv(65536)
            except TimeoutError:
                return found
            if not part:
                return found
            self.data += part

    def frame(self):
        data = self.data
        if len(data) < 2:
            return None
        length, at = data[1] & 0x7F, 2
        if length >= 126:
            size = 2 if length == 126 else 8
            if len(data) < 2 + size:
                return None
            length, at = int.from_bytes(data[2 : 2 + size], "big"), 2 + size
        if len(data) < at + length:
            return None
        self.data = data[at + length :]
        return bool(data[0] & 0x80), data[0] & 0x0F, data[at : at + length]

    def close(self):
        mask = secrets.token_bytes(4)
        code = bytes(a ^ b for a, b in zip(struct.pack(">H", 1000), mask))
        self.line.sendall(bytes([0x88, 0x82]) + mask + code)
        self.line.settimeout(5)
        try:
            while self.line.recv(4096):
                pass
        except OSError:
            pass
        self.line.close()


def picture():
    """A PNG of 2 by 2 pixels."""

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    header = struct.pack(">IIBBBBB", 2, 2, 8, 2, 0, 0, 0)
    pixels = zlib.compress((b"\0" + b"\xff\0\0" * 2) * 2)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", pixels) + chunk(b"IEND", b"")


def wait_for_server():
    end, seen = time.monotonic() + 240, None
    while time.monotonic() < end:
        try:
            line = http.client.HTTPSConnection(HOST, PORT, context=insecure(), timeout=5)
            line.request("GET", "/health")
            seen = line.getresponse().status
            if seen == 200:
                return
        except (OSError, http.client.HTTPException) as error:
            seen = repr(error)
        time.sleep(1)
    raise RuntimeError(f"the Brmble server does not start: {seen}")


def probe(answers, administrator, folder):
    check, fact = answers.check, answers.fact
    wait_for_server()
    boss = Mumble("SuperUser", password=administrator)
    boss.create(ROOM)
    pems = {name: certificate(folder, name) for name in ("anna", "ben", "dora")}
    in_mumble = {name: Mumble(name, pem) for name, pem in pems.items()}
    for person in in_mumble.values():
        person.enter(ROOM)
    channel = str(boss.channels[ROOM])
    welcome = in_mumble["anna"].welcome
    answers.keep("welcome", {"text": welcome})
    # The pattern of the old client.
    marker = re.search(r"""<!--brmble:\{[^}]*?['"]apiUrl['"]\s*:\s*['"]([^'"]+)['"]""", welcome)
    check("the welcome text has the address of the API", marker, welcome)

    # Logging in.
    status, _ = User(answers).ask("token-without-certificate", "POST", "/auth/token", {})
    check("no token without a certificate", status == 401, status)
    anna, dora = (User(answers, name, pems[name]) for name in ("anna", "dora"))
    status, token = anna.log_in("token")
    check("a token with a certificate", status == 200, (status, token))
    if status != 200:
        return
    line = WebSocket(anna.context)
    check("/ws takes the certificate", line.status == 101, line.status)
    answers.keep("ws-start", {"messages": line.messages(3)})
    matrix = token["matrix"]
    room, bot = matrix["roomMap"].get(channel), matrix["botUserId"]
    check("the new channel has a room", room, matrix["roomMap"])
    status, _ = anna.ask("versions", "GET", "/_matrix/client/versions")
    check("Matrix is behind the same port", status == 200, status)
    ask = {"channelIds": [int(channel)]}
    status, access = anna.ask("channel-access", "POST", "/chat/channel-access", ask)
    check("the rights of a channel", status == 200 and access["channels"][channel]["canRead"], (status, access))
    ask = {"channelIds": [int(channel), 999]}
    status, _ = anna.ask("channel-access-unknown", "POST", "/chat/channel-access", ask)
    fact("status for the rights of two channels, if one does not exist", status)
    status, wrong = anna.matrix("unknown-token", "GET", "/account/whoami", token="wrong")
    check("a wrong token has a name", (wrong or {}).get("errcode") == "M_UNKNOWN_TOKEN", (status, wrong))

    # Reading and writing.
    status, start = anna.sync("sync-first", [room])
    check("/sync with our filter", status == 200 and start.get("next_batch"), (status, start))
    since = start["next_batch"]
    transaction = secrets.token_hex(8)
    _, first = anna.send("send", room, {"msgtype": "m.text", "body": "hello <b> & é"}, transaction)
    _, again = anna.send(None, room, {"msgtype": "m.text", "body": "hello <b> & é"}, transaction)
    check("the same transaction makes one message", first == again and "event_id" in first, (first, again))
    found = anna.finds("sync-own-message", room, since, says("hello"))
    check("our message comes back once", len(found) == 1, found)
    others = [person for name, person in in_mumble.items() if name != "anna"]
    check("Matrix is not copied to Mumble", not any(person.texts for person in others))

    # The bridge from Mumble.
    html = 'one &lt; two<br/>\n<a href="https://a.example/?b=1&amp;c=2">https://a.example/?b=1&amp;c=2</a>'
    in_mumble["ben"].write(ROOM, html)
    found = anna.finds("sync-text-from-mumble", room, since, says("one <"))
    check("text of plain Mumble gets to Matrix", len(found) == 1, found)
    if found:
        check("it comes from the bot", found[0]["sender"] == bot, found[0])
        expected = "[ben]: one < two\nhttps://a.example/?b=1&c=2"
        check("without tags and with the line break", found[0]["content"]["body"] == expected, found[0])
    in_mumble["anna"].write(ROOM, "from a marked client")
    in_mumble["ben"].write(ROOM, "after it")
    # Two questions: a sum could not tell which of the two came.
    found = anna.finds(None, room, since, says("after it"))
    check("the next text of plain Mumble comes once", len(found) == 1, found)
    found = anna.finds(None, room, since, says("from a marked client"), seconds=2)
    check("text of a client with a token is not copied", not found, found)

    # What is more than one line of text.
    original = first["event_id"]
    edit = {
        "msgtype": "m.text",
        "body": "* better",
        "m.new_content": {"msgtype": "m.text", "body": "better"},
        "m.relates_to": {"rel_type": "m.replace", "event_id": original},
    }
    reply = {
        "msgtype": "m.text",
        "body": "> hello\n\nyes",
        "m.relates_to": {"m.in_reply_to": {"event_id": original}},
    }
    anna.send("send-edit", room, edit)
    anna.send("send-reply", room, reply)
    reaction = {"m.relates_to": {"rel_type": "m.annotation", "event_id": original, "key": "👍"}}
    anna.matrix("send-reaction", "PUT", f"/rooms/{quote(room)}/send/m.reaction/{secrets.token_hex(8)}", reaction)
    anna.finds("sync-edit-reply-reaction", room, since, lambda event: event["type"] == "m.reaction")
    _, bad = anna.send(None, room, {"msgtype": "m.text", "body": "a mistake"})
    remove = {"roomId": room, "eventId": bad["event_id"]}
    status, _ = anna.ask("delete", "POST", "/messages/delete", remove)
    check("we can delete our message", status == 200, status)
    status, _ = anna.ask("delete-again", "POST", "/messages/delete", remove)
    check("but only once", status == 409, status)
    found = anna.finds("sync-redaction", room, since, lambda event: event["type"] == "m.room.redaction")
    check("a redaction comes along", found, found)
    if found:
        forms = ["top"] * ("redacts" in found[0]) + ["content"] * ("redacts" in found[0]["content"])
        print("     form of a redaction:", forms)

    # Gaps and history.
    for count, name in ((6, "sync-six-for-limit-2"), (60, "sync-limited")):
        _, now = anna.sync(None, [room])
        for number in range(count):
            anna.send(None, room, {"msgtype": "m.text", "body": f"number {number}"})
        _, gap = anna.sync(name, [room], now["next_batch"], limit=2)
        timeline = gap["rooms"]["join"][room]["timeline"]
        got = [event["content"].get("body") for event in timeline["events"]]
        fact(f"limit 2 and {count} new messages: how many came", len(got))
        fact(f"limit 2 and {count} new messages: limited", timeline.get("limited"))
    check("too many messages leave a gap", timeline.get("limited") and timeline.get("prev_batch"), len(got))
    before = quote(timeline["prev_batch"])
    path = f"/rooms/{quote(room)}/messages?dir=b&limit=3&from={before}"
    status, page = anna.matrix("messages", "GET", path)
    bodies = [event["content"].get("body") for event in (page or {}).get("chunk", [])]
    first = 60 - len(got)
    expected = [f"number {first - back}" for back in (1, 2, 3)]
    check("the gap can be filled, without a hole or a double", bodies == expected, (first, bodies))
    status, _ = anna.matrix("read-markers", "POST", f"/rooms/{quote(room)}/read_markers", {"m.fully_read": original})
    check("a mark for what was read", status == 200, status)

    # Direct messages.
    status, other = dora.log_in("token-second-user")
    status, direct = anna.ask("dm-room", "POST", "/dm/room", {"targetMatrixUserId": other["matrix"]["userId"]})
    fact("status for a new room for direct messages", status)
    if status == 200:
        status, _ = anna.send("send-direct", direct["roomId"], {"msgtype": "m.text", "body": "psst"})
        check("a direct message", status == 200, status)
        status, _ = dora.sync("sync-direct", [direct["roomId"]])

    # Pictures.
    data = picture()
    status, up = anna.ask("upload", "POST", "/_matrix/media/v3/upload?filename=a.png", data, "image/png", True)
    check("a picture goes up", status == 200 and up.get("content_uri", "").startswith("mxc://"), (status, up))
    if status == 200:
        place = up["content_uri"].removeprefix("mxc://")
        status, _ = anna.ask("download", "GET", f"/_matrix/client/v1/media/download/{place}", matrix=True)
        check("and down with our token", status == 200, status)

    unread(answers, anna, dora, room, matrix["userId"])

    # The mark ends with the WebSocket.
    line.close()
    time.sleep(2)
    in_mumble["anna"].write(ROOM, "plain again")
    found = anna.finds(None, room, since, says("plain again"))
    check("without /ws our Mumble text is copied again", len(found) == 1, found)

    # How much is too much. Not a check: it only tells what to expect.
    limited = None
    for number in range(100):
        status, answer = anna.send(None, room, {"msgtype": "m.text", "body": f"fast {number}"})
        if status == 429:
            limited = number
            answers.keep("too-many", {"status": status, "body": answer})
            break
    print("     messages at once before a refusal:", limited if limited is not None else "over 100")
    for person in (*in_mumble.values(), boss):
        person.close()


def unread(answers, anna, dora, room, user):
    """Where the read position is, and which way back it has. The old client writes both marks at once."""
    check, fact = answers.check, answers.fact
    kinds = {
        "presence": {"types": []},
        "room": {
            "rooms": [room],
            "timeline": {"limit": 2, "types": ["m.room.message"]},
            "account_data": {"types": ["m.fully_read"]},
            "ephemeral": {"types": ["m.receipt"]},
        },
    }
    rules = quote(json.dumps(kinds, separators=(",", ":")))

    def state(name, since=None):
        path = f"/sync?timeout=0&filter={rules}" + (f"&since={quote(since)}" if since else "")
        _, answer = anna.matrix(name, "GET", path)
        joined = (((answer or {}).get("rooms") or {}).get("join") or {}).get(room) or {}
        marks = (joined.get("account_data") or {}).get("events") or []
        fully = [mark["content"].get("event_id") for mark in marks if mark["type"] == "m.fully_read"]
        receipts = [
            (event, kind)
            for item in (joined.get("ephemeral") or {}).get("events") or []
            for event, by_kind in item["content"].items()
            for kind, users in by_kind.items()
            if user in users
        ]
        count = (joined.get("unread_notifications") or {}).get("notification_count")
        return answer["next_batch"], fully, receipts, count

    def mark(name, event):
        body = {"m.fully_read": event, "m.read.private": event}
        return anna.matrix(name, "POST", f"/rooms/{quote(room)}/read_markers", body)[0]

    def stored(name=None):
        path = f"/user/{quote(user)}/rooms/{quote(room)}/account_data/m.fully_read"
        status, answer = anna.matrix(name, "GET", path)
        return (answer or {}).get("event_id") if status == 200 else status

    sent = [dora.send(None, room, {"msgtype": "m.text", "body": f"unread {n}"})[1]["event_id"] for n in range(6)]
    names = {event: f"unread {n}" for n, event in enumerate(sent)}
    status = mark("mark-read", sent[1])
    check("the marks of the old client are taken", status == 200, status)
    answer = stored("mark-stored")
    check("the server gives the read position back when asked", answer == sent[1], answer)
    since, fully, receipts, count = state("sync-first-with-marks")
    fact("first /sync has m.fully_read", [names.get(event, "another") for event in fully])
    fact("first /sync has our receipt", [(names.get(event, "another"), kind) for event, kind in receipts])
    fact("first /sync counts, with 4 not read", count)

    # The old client reads on while we listen.
    mark(None, sent[3])
    time.sleep(1)
    since, fully, receipts, count = state("sync-later-with-marks", since)
    fact("later /sync has m.fully_read", [names.get(event, "another") for event in fully])
    fact("later /sync has our receipt", [(names.get(event, "another"), kind) for event, kind in receipts])
    fact("later /sync counts, with 2 not read", count)
    check("asking again gives the new position", stored() == sent[3], stored())

    # A gap: the first answer holds 2 messages, and the position is further back.
    _, first = anna.sync(None, [room], limit=1)
    timeline = first["rooms"]["join"][room]["timeline"]
    fact("first /sync with limit 1: how many came", len(timeline["events"]))
    before = timeline["prev_batch"]
    path = f"/rooms/{quote(room)}/messages?dir=b&limit=50&from={quote(before)}"
    _, page = anna.matrix(None, "GET", path)
    found = [event["event_id"] for event in page["chunk"] + timeline["events"]]
    check("the read position is found behind a gap", sent[3] in found, len(found))

    # What the count of the server holds.
    mark(None, sent[5])
    fact("count after reading everything", state(None)[3])
    _, own = anna.send(None, room, {"msgtype": "m.text", "body": "my own"})
    fact("count after a message of our own", state(None)[3])
    edit = {
        "msgtype": "m.text",
        "body": "* changed",
        "m.new_content": {"msgtype": "m.text", "body": "changed"},
        "m.relates_to": {"rel_type": "m.replace", "event_id": sent[5]},
    }
    dora.send(None, room, edit)
    fact("count after an edit by somebody else", state(None)[3])
    mark(None, sent[2])
    answer = stored()
    fact("a position that goes back is", names.get(answer, answer))
    mark(None, own["event_id"])


def main():
    answers = Answers(sys.argv[1])
    folder = tempfile.mkdtemp(prefix="brmble-probe-")
    try:
        administrator = start_servers()
        probe(answers, administrator, folder)
    except Exception as error:  # the log says where it came from
        answers.check(f"the probe reached its end: {type(error).__name__}", False, error)
        traceback.print_exc()
        for name in (f"{RUN}-mumble", f"{RUN}-brmble"):
            state = docker("inspect", "--format", "{{.State.Status}} {{.State.ExitCode}}", name, check=False)
            print(f"     {name}: {answers.clean(state).strip()}")
            # Everything in here was made for this run and is gone after it.
            print(docker("logs", "--tail", "60", name, check=False))
    finally:
        failed = [what for what, good, _ in answers.checks if not good]
        if failed:
            log = answers.clean_all(docker("logs", f"{RUN}-brmble", check=False)).splitlines()
            wrong = [at for at, line in enumerate(log) if line.startswith(("fail:", "warn:"))]
            shown = sorted({near for at in wrong for near in range(at, min(at + 6, len(log)))})
            print("\n".join(log[at][:400] for at in shown[:200]))
        stop_servers()
        shutil.rmtree(folder, ignore_errors=True)
    print(f"{len(answers.checks) - len(failed)} of {len(answers.checks)} as expected, {answers.count} answers kept")
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        rows = [f"| {'yes' if good else '**no**'} | {what} |" for what, good, _ in answers.checks]
        with open(summary, "a", encoding="utf-8") as file:
            file.write("\n".join(["| As expected | What |", "|---|---|", *rows]) + "\n\n")
            facts = [f"| {what} | `{answers.clean(value)}` |" for what, value in answers.facts]
            file.write("\n".join(["| Fact | Value |", "|---|---|", *facts]) + "\n")
    sys.exit(bool(failed))


if __name__ == "__main__":
    main()
