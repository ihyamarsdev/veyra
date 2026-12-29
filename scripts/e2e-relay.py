"""Lets pods reach a server on the host without opening the host's firewall.

Runs in a container. The test connects *in* on port 7001 and parks connections; each client that
arrives on port 8080 is joined to a parked one.
"""
import asyncio

parked = asyncio.Queue()


async def pipe(reader, writer):
    try:
        while data := await reader.read(65536):
            writer.write(data)
            await writer.drain()
    except OSError:
        pass
    writer.close()


async def client(reader, writer):
    while True:
        r, w = await parked.get()
        if not r.at_eof():
            break
    w.write(b"\1")
    await asyncio.gather(pipe(reader, w), pipe(r, writer))


async def main():
    await asyncio.start_server(lambda r, w: parked.put((r, w)), "0.0.0.0", 7001)
    await (await asyncio.start_server(client, "0.0.0.0", 8080)).serve_forever()


asyncio.run(main())
