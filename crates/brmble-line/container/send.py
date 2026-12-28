"""Sends packets that the server should refuse: send.py HOST PORT SIZE PER_SECOND SECONDS [AT_ONCE].

A speed of 0 is as fast as it goes. Prints how many were sent.
"""

import os
import socket
import sys
import time


def main():
    host, port = sys.argv[1], int(sys.argv[2])
    size, speed, seconds = int(sys.argv[3]), int(sys.argv[4]), float(sys.argv[5])
    at_once = int(sys.argv[6]) if len(sys.argv) > 6 else 1
    packet = bytearray(os.urandom(size))
    if size > 34:
        packet[34] = 0  # a code that exists, so that the signature gets checked
    line = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    line.connect((host, port))
    sent = 0
    start = time.monotonic()
    while (now := time.monotonic() - start) < seconds:
        if speed and sent >= now * speed:
            time.sleep(max(0.0, sent / speed - now))
            continue
        for _ in range(at_once):
            try:
                line.send(packet)
                sent += 1
            except OSError:
                pass  # the queue of this computer is full, or nobody listens
    print(sent)


main()
