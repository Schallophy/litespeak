#!/usr/bin/env python3
"""Short soak test for the Rust server.

Starts the server in a temporary directory, drives repeated login/query/
disconnect cycles over the raw ServerQuery port, and reports RSS and file
descriptor growth. This is a smoke soak, not the multi-day release soak; use it
to catch obvious leaks during development and in CI.

    python3 tools/server-soak.py --binary target/release/litespeak-server \
        --cycles 30 --query-port 10023 --voice-port 29498
"""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def query(address: str, port: int, password: str, lines: list[str]) -> str:
    import socket as _socket

    deadline = time.time() + 15
    while True:
        try:
            sock = _socket.create_connection((address, port), timeout=2)
            break
        except OSError:
            if time.time() > deadline:
                raise
            time.sleep(0.2)
    sock.sendall((f"login serveradmin {password}\n" + "\n".join(lines) + "\nquit\n").encode())
    data = b""
    while True:
        chunk = sock.recv(65536)
        if not chunk:
            break
        data += chunk
    sock.close()
    text = data.decode(errors="replace")
    if "error id=0 msg=ok" not in text:
        raise RuntimeError(f"query failed: {text[:400]}")
    return text


def measure(pid: int) -> tuple[int, int]:
    """RSS in KiB and open file descriptor count for the process."""
    rss = 0
    fd = 0
    if Path(f"/proc/{pid}/status").exists():
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("VmRSS:"):
                rss = int(line.split()[1])
        fd = len(list(Path(f"/proc/{pid}/fd").iterdir()))
    else:
        rss = int(subprocess.check_output(["ps", "-o", "rss=", "-p", str(pid)]).strip())
        try:
            fd = int(
                subprocess.check_output(
                    ["sh", "-c", f"lsof -p {pid} 2>/dev/null | wc -l"]
                ).strip()
            )
        except subprocess.CalledProcessError:
            fd = -1
    return rss, fd


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/release/litespeak-server")
    parser.add_argument("--cycles", type=int, default=20)
    parser.add_argument("--voice-port", type=int, default=29498)
    parser.add_argument("--query-port", type=int, default=10023)
    parser.add_argument("--password", default="soak-password")
    parser.add_argument("--address", default="127.0.0.1")
    args = parser.parse_args()

    tmp = Path(tempfile.mkdtemp(prefix="litespeak-soak-"))
    files = tmp / "files"
    files.mkdir()
    env = os.environ.copy()
    env.update(
        {
            "LITESPEAK_SERVER_STATE": str(tmp / "state.json"),
            "LITESPEAK_FILES_DIR": str(files),
            "LITESPEAK_QUERY_PORT": str(args.query_port),
            "LITESPEAK_QUERY_PASSWORD": args.password,
            "LITESPEAK_FT_PORT": "0",
            "LITESPEAK_HTTP_PORT": "off",
            "LITESPEAK_SSH_PORT": "off",
        }
    )
    log = open(tmp / "server.log", "w")
    proc = subprocess.Popen(
        [args.binary, f"{args.address}:{args.voice_port}"],
        env=env,
        stdout=log,
        stderr=subprocess.STDOUT,
    )
    max_rss = 0
    max_fd = 0
    try:
        samples = []
        for cycle in range(args.cycles):
            query(
                args.address,
                args.query_port,
                args.password,
                [
                    "use sid=1",
                    "serverinfo",
                    "clientlist",
                    "channellist -secondsempty",
                    "permfind permsid=b_virtualserver_info_view",
                ],
            )
            if proc.poll() is not None:
                raise RuntimeError(f"server exited with {proc.returncode}")
            rss, fd = measure(proc.pid)
            samples.append((rss, fd))
            max_rss = max(max_rss, rss)
            max_fd = max(max_fd, fd)
            time.sleep(0.1)
        first, last = samples[0], samples[-1]
        print(f"cycles: {args.cycles}")
        print(f"rss: first={first[0]} KiB last={last[0]} KiB max={max_rss} KiB")
        print(f"fd: first={first[1]} last={last[1]} max={max_fd}")
        if last[0] > first[0] * 2 and last[0] > first[0] + 20_000:
            print("RSS more than doubled and grew by >20 MiB", file=sys.stderr)
            return 1
        if max_fd >= 0 and first[1] >= 0 and last[1] > first[1] + 20:
            print("file descriptors grew by more than 20", file=sys.stderr)
            return 1
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
        log.close()
        if proc.returncode != 0 and proc.returncode != -15:
            print("server log:", file=sys.stderr)
            print((tmp / "server.log").read_text()[-2000:], file=sys.stderr)
        shutil.rmtree(tmp, ignore_errors=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
