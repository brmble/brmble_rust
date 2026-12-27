"""Smallest possible stand-in for the UDP proxy: proves that the hook in run.sh works.

usage: forward.py LISTEN_PORT TARGET_PORT DELAY_MS

Forwards TCP unchanged and UDP with a fixed extra delay per direction. It has no traces, loss or
jitter: those belong to the proxy in crates/brmble-testkit.
"""

import asyncio
import sys

LISTEN, TARGET, DELAY = int(sys.argv[1]), int(sys.argv[2]), float(sys.argv[3]) / 1000


async def pump(reader, writer):
    try:
        while data := await reader.read(65536):
            writer.write(data)
            await writer.drain()
    except ConnectionError:
        pass
    writer.close()


async def on_tcp(reader, writer):
    r2, w2 = await asyncio.open_connection("127.0.0.1", TARGET)
    await asyncio.gather(pump(reader, w2), pump(r2, writer))


class Upstream(asyncio.DatagramProtocol):
    """One socket per client address, so the server sees separate clients."""

    def __init__(self, down, addr):
        self.down, self.addr = down, addr

    def datagram_received(self, data, _):
        asyncio.get_running_loop().call_later(DELAY, self.down.sendto, data, self.addr)


class Downstream(asyncio.DatagramProtocol):
    def __init__(self):
        self.up = {}

    def connection_made(self, transport):
        self.transport = transport

    def datagram_received(self, data, addr):
        asyncio.get_running_loop().create_task(self.forward(data, addr))

    async def forward(self, data, addr):
        loop = asyncio.get_running_loop()
        if addr not in self.up:
            self.up[addr] = loop.create_task(
                loop.create_datagram_endpoint(lambda: Upstream(self.transport, addr), remote_addr=("127.0.0.1", TARGET))
            )
        transport, _ = await self.up[addr]
        loop.call_later(DELAY, transport.sendto, data)


async def main():
    loop = asyncio.get_running_loop()
    await loop.create_datagram_endpoint(Downstream, local_addr=("127.0.0.1", LISTEN))
    server = await asyncio.start_server(on_tcp, "127.0.0.1", LISTEN)
    print(f"forwarding {LISTEN} to {TARGET}, UDP delay {DELAY * 1000:g} ms per direction", flush=True)
    await server.serve_forever()


asyncio.run(main())
