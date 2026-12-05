#!/usr/bin/env python3
"""Parallel stock-client trials.

Starts N variant servers on different ports, opens one TeamSpeak tab per
variant, and reads the per-connection status lines back from the single client
log. This is the fast path once the structural prefilter has passed: no client
relaunch, N variants per batch.

Usage: parallel_trials.py [variant ...]
"""
import glob
import os
import re
import shutil
import subprocess
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SERVER = f"{ROOT}/target/debug/litespeak-server"
LOGDIR = os.path.expanduser("~/Library/Application Support/TeamSpeak 3/logs")
BASE_PORT = 29500

STATUS = re.compile(r"\|(\d+)\s*\|.*Connect status: ([^ ]+)")
INITIATE = re.compile(r"\|(\d+)\s*\|.*Initiating connection: .*:(\d+)")


def newest_log():
    logs = glob.glob(os.path.join(LOGDIR, "*.log"))
    return max(logs, key=os.path.getmtime) if logs else None


def start(variant, index):
    port = BASE_PORT + index
    state = f"/tmp/parallel-state-{index}"
    shutil.rmtree(state, ignore_errors=True)
    os.makedirs(os.path.join(state, "files"))
    env = dict(os.environ)
    env.update(
        LITESPEAK_SERVER_STATE=os.path.join(state, "state.json"),
        LITESPEAK_FT_PORT="0",
        LITESPEAK_QUERY_PORT="0",
        LITESPEAK_HTTP_PORT="off",
        LITESPEAK_SSH_PORT="off",
    )
    if variant != "baseline":
        env["LITESPEAK_EXPERIMENT"] = variant
    proc = subprocess.Popen(
        [SERVER, f"127.0.0.1:{port}"],
        env=env,
        stdout=open(f"/tmp/parallel-server-{index}.log", "w"),
        stderr=subprocess.STDOUT,
    )
    return proc, port


def grade(statuses):
    if "Connection established" in statuses:
        return 2 if "Disconnected" in statuses else 3
    if "Establishing connection" in statuses:
        return 2
    if "Connected" in statuses:
        return 1
    return 0


def batch(variants):
    servers = [start(variant, i) for i, variant in enumerate(variants)]
    time.sleep(0.5)
    log = newest_log()
    offset = os.path.getsize(log) if log else 0
    for _, port in servers:
        subprocess.run(["open", f"ts3server://127.0.0.1?port={port}"], check=False)
        time.sleep(0.2)
    time.sleep(5.0)
    text = ""
    try:
        with open(log, "r", errors="ignore") as fh:
            fh.seek(offset)
            text = fh.read()
    except FileNotFoundError:
        pass
    for server, _ in servers:
        server.kill()
        server.wait()

    # The client logs `Initiating connection: host:port` together with its connection id,
    # so the port maps the tab to the variant without guessing tab order.
    cid_to_port = {}
    per_cid = {}
    for line in text.splitlines():
        init = INITIATE.search(line)
        if init:
            cid_to_port[int(init.group(1))] = int(init.group(2))
        match = STATUS.search(line)
        if not match:
            continue
        cid, status = int(match.group(1)), match.group(2)
        per_cid.setdefault(cid, []).append(status)
    results = []
    for index, variant in enumerate(variants):
        port = BASE_PORT + index
        statuses = [
            status
            for cid, statuses_for_cid in per_cid.items()
            if cid_to_port.get(cid) == port
            for status in statuses_for_cid
        ]
        results.append((variant, grade(statuses), " -> ".join(statuses[-3:])))
    time.sleep(0.6)
    return results


def main():
    variants = sys.argv[1:] or [
        "baseline",
        "error=afterinit",
        "notify=enteronly",
        "wait=none",
        "groups=211",
        "reason=0",
        "cid=after",
        "delay=300",
    ]
    width = 32
    for start_at in range(0, len(variants), 8):
        chunk = variants[start_at : start_at + 8]
        print(f"--- batch {start_at // 8 + 1} ({len(chunk)} variants) ---")
        for variant, g, detail in batch(chunk):
            print(f"{variant:{width}} grade={g}  {detail}")


if __name__ == "__main__":
    main()
