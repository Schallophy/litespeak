#!/usr/bin/env python3
"""Long-running soak and metrics recorder for the Rust server.

Two modes:

* launch mode (default): starts the release binary in a temporary directory and
  drives query login/disconnect cycles. Use for local/development soak.
* attach mode (`--pid`): records metrics for an already running deployment and
  optionally sends a light query probe. It never stops the process.

Examples:

    # short local smoke soak
    python3 tools/server-soak.py --binary target/release/litespeak-server \
        --cycles 200

    # 24h soak beside a deployment (run under nohup/systemd)
    python3 tools/server-soak.py --pid "$(systemctl show -p MainPID --value litespeak)" \
        --hours 24 --interval 60 --metrics /var/lib/litespeak/soak.csv \
        --state /var/lib/litespeak/state.json --database /var/lib/litespeak/ts3server.sqlitedb \
        --query-port 10011 --password "$LITESPEAK_QUERY_PASSWORD"

The CSV has one row per sample: RSS, file descriptors, threads, state/database
sizes and whether the query probe answered. The script is deliberately small and
has no third-party dependencies.
"""

from __future__ import annotations

import argparse
import csv
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def query(address: str, port: int, password: str, lines: list[str]) -> str:
    deadline = time.time() + 15
    while True:
        try:
            sock = socket.create_connection((address, port), timeout=2)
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


def measure(pid: int) -> tuple[int, int, int]:
    """RSS (KiB), open file descriptors and thread count. -1 = unavailable."""
    rss = fd = threads = -1
    status = Path(f"/proc/{pid}/status")
    if status.exists():
        for line in status.read_text().splitlines():
            if line.startswith("VmRSS:"):
                rss = int(line.split()[1])
            elif line.startswith("Threads:"):
                threads = int(line.split()[1])
        fd = len(list(Path(f"/proc/{pid}/fd").iterdir()))
        return rss, fd, threads
    try:
        rss = int(subprocess.check_output(["ps", "-o", "rss=", "-p", str(pid)]).strip())
    except (subprocess.CalledProcessError, ValueError):
        rss = -1
    try:
        fd = int(
            subprocess.check_output(
                ["sh", "-c", f"lsof -p {pid} 2>/dev/null | wc -l"]
            ).strip()
        )
    except (subprocess.CalledProcessError, ValueError):
        fd = -1
    try:
        out = subprocess.check_output(["ps", "-M", "-p", str(pid)]).decode().splitlines()
        threads = max(0, len(out) - 1)
    except (subprocess.CalledProcessError, ValueError, FileNotFoundError):
        threads = -1
    return rss, fd, threads


def size_of(path: Path | None) -> int:
    if path is None:
        return -1
    try:
        return path.stat().st_size
    except OSError:
        return -1


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/release/litespeak-server")
    parser.add_argument("--cycles", type=int, default=200, help="launch mode only")
    parser.add_argument("--hours", type=float, default=0, help="attach/duration mode; 0 = until Ctrl-C")
    parser.add_argument("--interval", type=float, default=300, help="seconds between samples in duration mode")
    parser.add_argument("--voice-port", type=int, default=29498)
    parser.add_argument("--query-port", type=int, default=10023)
    parser.add_argument("--password", default="soak-password")
    parser.add_argument("--address", default="127.0.0.1")
    parser.add_argument("--pid", type=int, help="attach to an existing server instead of launching one")
    parser.add_argument("--metrics", type=Path, help="CSV output path")
    parser.add_argument("--state", type=Path, help="state file to size (json mode)")
    parser.add_argument("--database", type=Path, help="official SQLite database to size")
    parser.add_argument("--no-load", action="store_true", help="only sample metrics; send no query probe")
    args = parser.parse_args()

    launched = args.pid is None
    tmp: Path | None = None
    proc: subprocess.Popen | None = None
    log = None
    pid = args.pid or 0
    if launched:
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
        pid = proc.pid
        if args.state is None:
            args.state = tmp / "state.json"

    state_path = args.state
    metrics_path = args.metrics
    if metrics_path is None and tmp is not None:
        metrics_path = tmp / "soak.csv"
    csv_file = None
    writer = None
    if metrics_path:
        metrics_path.parent.mkdir(parents=True, exist_ok=True)
        new_file = not metrics_path.exists() or metrics_path.stat().st_size == 0
        csv_file = metrics_path.open("a", newline="")
        writer = csv.writer(csv_file)
        if new_file:
            writer.writerow(
                [
                    "timestamp",
                    "elapsed_s",
                    "rss_kb",
                    "fd",
                    "threads",
                    "state_bytes",
                    "db_bytes",
                    "wal_bytes",
                    "load_ok",
                ]
            )

    started = time.time()
    deadline = started + args.hours * 3600 if args.hours > 0 else None
    samples = []
    stop = False

    def handle_signal(_signum, _frame):
        nonlocal stop
        stop = True

    signal.signal(signal.SIGINT, handle_signal)
    signal.signal(signal.SIGTERM, handle_signal)

    load_lines = [
        "use sid=1",
        "serverinfo",
        "clientlist",
        "channellist -secondsempty",
        "permfind permsid=b_virtualserver_info_view",
    ]
    try:
        iteration = 0
        # Launch mode defaults to a bounded smoke run. Attach mode runs until
        # Ctrl-C/SIGTERM unless --hours or --cycles is given.
        cycle_limit = args.cycles if launched else 0
        while not stop:
            if deadline is not None:
                if time.time() >= deadline:
                    break
            elif cycle_limit > 0 and iteration >= cycle_limit:
                break
            load_ok = 1
            if not args.no_load:
                try:
                    query(args.address, args.query_port, args.password, load_lines)
                except Exception as error:
                    load_ok = 0
                    print(f"query probe failed: {error}", file=sys.stderr)
            try:
                rss, fd, threads = measure(pid)
            except Exception as error:
                print(f"metric read failed: {error}", file=sys.stderr)
                rss = fd = threads = -1
            state_bytes = size_of(state_path)
            db_bytes = size_of(args.database)
            wal_bytes = size_of(Path(str(args.database) + "-wal")) if args.database else -1
            elapsed = time.time() - started
            samples.append((rss, fd, threads, state_bytes, db_bytes, wal_bytes, load_ok))
            if writer:
                writer.writerow(
                    [
                        int(time.time()),
                        round(elapsed, 1),
                        rss,
                        fd,
                        threads,
                        state_bytes,
                        db_bytes,
                        wal_bytes,
                        load_ok,
                    ]
                )
                csv_file.flush()
            if launched and proc and proc.poll() is not None:
                print(f"server exited with {proc.returncode}", file=sys.stderr)
                return 1
            iteration += 1
            if args.hours > 0:
                time.sleep(min(args.interval, max(0.0, deadline - time.time())))
            elif not launched:
                time.sleep(args.interval)
            else:
                time.sleep(0.1)
    finally:
        if proc is not None:
            proc.terminate()
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
        if log:
            log.close()
        if csv_file:
            csv_file.close()
        if proc is not None and proc.returncode not in (0, -15):
            print("server log:", file=sys.stderr)
            assert tmp is not None
            print((tmp / "server.log").read_text()[-2000:], file=sys.stderr)
        if tmp is not None:
            shutil.rmtree(tmp, ignore_errors=True)

    if not samples:
        print("no samples taken", file=sys.stderr)
        return 1
    first, last = samples[0], samples[-1]
    print(f"samples: {len(samples)}")
    print(f"rss: first={first[0]} KiB last={last[0]} KiB max={max(s[0] for s in samples)} KiB")
    print(f"fd: first={first[1]} last={last[1]} max={max(s[1] for s in samples)}")
    print(f"threads: first={first[2]} last={last[2]} max={max(s[2] for s in samples)}")
    if metrics_path:
        print(f"metrics: {metrics_path}")
    if last[0] > first[0] * 2 and last[0] > first[0] + 20_000:
        print("RSS more than doubled and grew by >20 MiB", file=sys.stderr)
        return 1
    if first[1] >= 0 and last[1] > first[1] + 20:
        print("file descriptors grew by more than 20", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
