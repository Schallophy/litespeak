#!/usr/bin/env python3
"""Relay UDP packets and drop a configurable share of them.

Put this between a TeamSpeak client and a litespeak server to see how both
sides report packet loss:

    tools/udp-loss-proxy.py --listen 127.0.0.1:9996 --target 127.0.0.1:9994

`up` is client-to-server, `down` is server-to-client, both are fractions
(0.1 = 10%). Write them to --conf while the proxy runs to change the rate
without reconnecting the client:

    echo "up=0.05 down=0.2" > /tmp/litespeak-loss.conf

A dropped handshake packet is retransmitted like on a real lossy link, so a
client can still connect at 10%.
"""

import argparse
import os
import random
import select
import socket
import sys
import time


def address(value: str) -> tuple[str, int]:
    host, _, port = value.rpartition(":")
    if not host or not port.isdigit():
        raise argparse.ArgumentTypeError(f"expected host:port, got {value!r}")
    return host, int(port)


class Rates:
    """The live drop shares, reloaded from --conf when it changes."""

    def __init__(self, conf: str, up: float, down: float) -> None:
        self.conf = conf
        self.up = up
        self.down = down
        self._mtime: float | None = None
        self._checked: float | None = None

    def get(self) -> tuple[float, float]:
        now = time.monotonic()
        # One stat per second is enough; a voice connection sends many more
        # packets than that. The first call always reloads, even if the process
        # has only been up for a few milliseconds.
        if self._checked is None or now - self._checked >= 1.0:
            self._checked = now
            self._reload()
        return self.up, self.down

    def _reload(self) -> None:
        try:
            mtime = os.stat(self.conf).st_mtime
        except OSError:
            return
        if mtime == self._mtime:
            return
        self._mtime = mtime
        try:
            with open(self.conf, encoding="utf-8") as file:
                text = file.read()
        except OSError:
            return
        for line in text.splitlines():
            key, sep, value = line.partition("=")
            if not sep:
                continue
            try:
                share = float(value)
            except ValueError:
                continue
            share = min(max(share, 0.0), 1.0)
            key = key.strip().lower()
            if key == "up":
                self.up = share
            elif key == "down":
                self.down = share


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--listen", type=address, required=True)
    parser.add_argument("--target", type=address, required=True)
    parser.add_argument("--up", type=float, default=0.0, help="client-to-server share")
    parser.add_argument("--down", type=float, default=0.0, help="server-to-client share")
    parser.add_argument("--conf", default="/tmp/litespeak-loss.conf")
    parser.add_argument("--idle", type=float, default=120.0, help="drop an idle client after seconds")
    args = parser.parse_args()

    listener = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(args.listen)
    listener.setblocking(False)

    rates = Rates(args.conf, args.up, args.down)
    # Load the conf file once so the startup line names the effective rates.
    rates.get()
    # client address -> {"sock": upstream socket, "seen": monotonic time}
    clients: dict[tuple[str, int], dict] = {}
    counters = {"up_fwd": 0, "up_drop": 0, "down_fwd": 0, "down_drop": 0}
    last_stats = time.monotonic()
    last_sweep = last_stats

    print(
        f"loss proxy {args.listen[0]}:{args.listen[1]} -> "
        f"{args.target[0]}:{args.target[1]} "
        f"(up={rates.up:.3f} down={rates.down:.3f}, conf={args.conf})",
        file=sys.stderr,
        flush=True,
    )

    try:
        while True:
            sockets = [listener] + [entry["sock"] for entry in clients.values()]
            readable, _, _ = select.select(sockets, [], [], 1.0)

            for sock in readable:
                if sock is listener:
                    try:
                        data, addr = listener.recvfrom(65536)
                    except OSError:
                        continue
                    up, _ = rates.get()
                    if random.random() < up:
                        counters["up_drop"] += 1
                        continue
                    entry = clients.get(addr)
                    if entry is None:
                        upstream = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
                        upstream.connect(args.target)
                        upstream.setblocking(False)
                        entry = {"sock": upstream, "seen": time.monotonic()}
                        clients[addr] = entry
                    entry["seen"] = time.monotonic()
                    try:
                        entry["sock"].send(data)
                    except OSError:
                        continue
                    counters["up_fwd"] += 1
                    continue

                for addr, entry in clients.items():
                    if entry["sock"] is sock:
                        break
                else:
                    continue
                try:
                    data = sock.recv(65536)
                except OSError:
                    continue
                if not data:
                    continue
                entry["seen"] = time.monotonic()
                _, down = rates.get()
                if random.random() < down:
                    counters["down_drop"] += 1
                    continue
                try:
                    listener.sendto(data, addr)
                except OSError:
                    continue
                counters["down_fwd"] += 1

            now = time.monotonic()
            if now - last_sweep >= 30.0:
                last_sweep = now
                for addr, entry in list(clients.items()):
                    if now - entry["seen"] > args.idle:
                        entry["sock"].close()
                        del clients[addr]

            if now - last_stats >= 5.0 and any(counters.values()):
                last_stats = now
                up, down = rates.get()
                up_total = counters["up_fwd"] + counters["up_drop"]
                down_total = counters["down_fwd"] + counters["down_drop"]

                def share(dropped: int, total: int) -> float:
                    return 100.0 * dropped / total if total else 0.0

                print(
                    f"loss proxy: client→server {counters['up_fwd']}/{up_total} "
                    f"({share(counters['up_drop'], up_total):.1f}% dropped, "
                    f"configured {up * 100:.0f}%)  "
                    f"server→client {counters['down_fwd']}/{down_total} "
                    f"({share(counters['down_drop'], down_total):.1f}% dropped, "
                    f"configured {down * 100:.0f}%)  clients={len(clients)}",
                    file=sys.stderr,
                    flush=True,
                )
    except KeyboardInterrupt:
        pass
    finally:
        listener.close()
        for entry in clients.values():
            entry["sock"].close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
