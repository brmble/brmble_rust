"""The least of a Mumble client: logs in, creates and enters channels, writes and reads text."""

import socket
import ssl
import struct
import threading
import time

VERSION, AUTHENTICATE, PING, SERVER_SYNC, CHANNEL_STATE, USER_STATE, TEXT = 0, 2, 3, 5, 7, 9, 11
# More than one message a second is dropped by the server without a word.
PAUSE = 1.2


def varint(number):
    out = bytearray()
    while number > 0x7F:
        out.append(number & 0x7F | 0x80)
        number >>= 7
    out.append(number)
    return bytes(out)


def encode(fields):
    """Protobuf of (number, value): a value is a number, bytes or text."""
    out = b""
    for number, value in fields:
        if isinstance(value, int):
            out += varint(number << 3) + varint(value)
        else:
            value = value.encode() if isinstance(value, str) else value
            out += varint(number << 3 | 2) + varint(len(value)) + value
    return out


def decode(data):
    """The fields of a protobuf message, each with all its values."""
    fields, at = {}, 0

    def number():
        nonlocal at
        value = shift = 0
        while True:
            byte = data[at]
            at += 1
            value |= (byte & 0x7F) << shift
            shift += 7
            if byte < 0x80:
                return value

    while at < len(data):
        key = number()
        kind = key & 7
        if kind == 0:
            value = number()
        elif kind == 2:
            length = number()
            value = data[at : at + length]
            at += length
        else:
            length = {1: 8, 5: 4}[kind]
            value = data[at : at + length]
            at += length
        fields.setdefault(key >> 3, []).append(value)
    return fields


def insecure(certificate=None):
    """For a server that we started ourselves a moment ago, on this machine."""
    context = ssl.create_default_context()
    context.check_hostname = False
    context.verify_mode = ssl.CERT_NONE
    if certificate:
        context.load_cert_chain(certificate)
    return context


class Mumble:
    def __init__(self, name, certificate=None, password=None, port=64738):
        self.name, self.session = name, None
        self.channels, self.users, self.texts, self.welcome = {}, {}, [], ""
        self.error = None
        self.lock = threading.Lock()
        self.last = 0.0
        line = socket.create_connection(("127.0.0.1", port), timeout=30)
        self.line = insecure(certificate).wrap_socket(line)
        self.line.settimeout(None)
        self.send(VERSION, [(1, 0x010500), (5, 1 << 48 | 5 << 32), (2, "probe")])
        login = [(1, name), (5, 1)] + ([(2, password)] if password else [])
        self.send(AUTHENTICATE, login)
        threading.Thread(target=self.read, daemon=True).start()
        threading.Thread(target=self.ping, daemon=True).start()
        self.wait(lambda: self.session is not None, "login")

    def wait(self, ready, what, seconds=30):
        end = time.monotonic() + seconds
        while not ready():
            if self.error or time.monotonic() > end:
                raise RuntimeError(f"{self.name}: no {what} ({self.error})")
            time.sleep(0.05)

    def send(self, kind, fields):
        data = encode(fields)
        with self.lock:
            self.line.sendall(struct.pack(">HI", kind, len(data)) + data)

    def ping(self):
        while not self.error:
            time.sleep(5)
            try:
                self.send(PING, [(1, 1)])
            except OSError as error:
                self.error = self.error or error

    def exactly(self, length):
        data = b""
        while len(data) < length:
            part = self.line.recv(length - len(data))
            if not part:
                raise ConnectionError("closed by the server")
            data += part
        return data

    def read(self):
        try:
            while True:
                kind, length = struct.unpack(">HI", self.exactly(6))
                self.take(kind, self.exactly(length))
        except (OSError, ConnectionError) as error:
            self.error = error

    def take(self, kind, data):
        if kind == 1:
            return
        if kind == 4:
            raise ConnectionError(f"refused: {data!r}")
        fields = decode(data)
        first = {number: values[0] for number, values in fields.items()}
        if kind == SERVER_SYNC:
            self.welcome = first.get(3, b"").decode()
            self.session = first[1]
        elif kind == CHANNEL_STATE and 3 in first:
            self.channels[first[3].decode()] = first.get(1, 0)
        elif kind == USER_STATE:
            user = self.users.setdefault(first.get(1), {"channel": 0})
            if 3 in first:
                user["name"] = first[3].decode()
            if 5 in first:
                user["channel"] = first[5]
        elif kind == TEXT:
            self.texts.append(first[5].decode())

    def slowly(self, kind, fields):
        time.sleep(max(0, self.last + PAUSE - time.monotonic()))
        self.send(kind, fields)
        self.last = time.monotonic()

    def create(self, channel):
        self.slowly(CHANNEL_STATE, [(2, 0), (3, channel)])
        self.wait(lambda: channel in self.channels, "new channel")

    def enter(self, channel):
        self.wait(lambda: channel in self.channels, "channel")
        number = self.channels[channel]
        self.slowly(USER_STATE, [(1, self.session), (5, number)])
        self.wait(lambda: self.users[self.session]["channel"] == number, "way into the channel")

    def write(self, channel, html):
        self.slowly(TEXT, [(3, self.channels[channel]), (5, html)])

    def close(self):
        self.error = "closed"
        self.line.close()
