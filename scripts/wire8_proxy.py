"""TCP proxy in front of a MongoDB-compatible server that makes it look like
MongoDB 4.2: every handshake reply gets maxWireVersion = 8.

usage: python3 wire8_proxy.py LISTEN_PORT UPSTREAM_PORT
"""
import asyncio
import struct
import sys

import bson

OP_REPLY, OP_MSG = 1, 2013
TARGET = 8


def patch_doc(raw: bytes) -> bytes:
    doc = bson.decode(raw)
    if "maxWireVersion" in doc:
        doc["maxWireVersion"] = TARGET
        doc["minWireVersion"] = min(doc.get("minWireVersion", 0), TARGET)
        return bson.encode(doc)
    return raw


def patch_message(msg: bytes) -> bytes:
    length, req, resp, op = struct.unpack("<iiii", msg[:16])
    body = msg[16:]
    if op == OP_MSG:
        flags = struct.unpack("<I", body[:4])[0]
        end = len(body) - (4 if flags & 1 else 0)
        flags &= ~1  # we drop any checksum after rewriting
        out, pos = [struct.pack("<I", flags)], 4
        while pos < end:
            kind = body[pos]
            if kind == 0:
                size = struct.unpack("<i", body[pos + 1:pos + 5])[0]
                out.append(b"\x00" + patch_doc(body[pos + 1:pos + 1 + size]))
                pos += 1 + size
            else:
                size = struct.unpack("<i", body[pos + 1:pos + 5])[0]
                out.append(body[pos:pos + 1 + size])
                pos += 1 + size
        body = b"".join(out)
    elif op == OP_REPLY:
        head, pos, docs = body[:20], 20, []
        while pos < len(body):
            size = struct.unpack("<i", body[pos:pos + 4])[0]
            docs.append(patch_doc(body[pos:pos + size]))
            pos += size
        body = head + b"".join(docs)
    return struct.pack("<iiii", 16 + len(body), req, resp, op) + body


async def pipe(reader, writer, rewrite):
    try:
        while True:
            header = await reader.readexactly(16)
            length = struct.unpack("<i", header[:4])[0]
            msg = header + await reader.readexactly(length - 16)
            writer.write(patch_message(msg) if rewrite else msg)
            await writer.drain()
    except (asyncio.IncompleteReadError, ConnectionError):
        pass
    finally:
        writer.close()


async def main(listen, upstream):
    async def handle(cr, cw):
        ur, uw = await asyncio.open_connection("127.0.0.1", upstream)
        await asyncio.gather(pipe(cr, uw, False), pipe(ur, cw, True))

    server = await asyncio.start_server(handle, "127.0.0.1", listen)
    async with server:
        await server.serve_forever()


if __name__ == "__main__":
    asyncio.run(main(int(sys.argv[1]), int(sys.argv[2])))
