#!/usr/bin/env python3
"""Two-stage join-packet experiment matrix.

Stage 1 runs `crates/core/tests/join_probe.rs` against the variant server: our
own client must parse the stream and see `connected` + `user_joined`.
Stage 2 reuses one TeamSpeak 3.6.2 process and only restarts the server, so a
trial costs seconds instead of a client launch. Variants are selected through
`LITESPEAK_EXPERIMENT` (see `session.rs`); no rebuild between variants.

Stage 1 (prefilter): connect with this project's own client and require the
structural events (`connected`, `user_joined`). A variant that cannot survive
this is never worth a GUI trial.
Stage 2 (stock client): reuse one TeamSpeak 3.6.2 process, restart only the
server, and wait for `Connection established` (and that it stays up).
"""
import glob
import os
import shutil
import subprocess
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SERVER = f"{ROOT}/target/debug/litespeak-server"
PORT = 29487
STATE = "/tmp/matrix-state"
LOGDIR = os.path.expanduser("~/Library/Application Support/TeamSpeak 3/logs")

# Single factors tried alone and then in pairs. More than one condition may be
# required, so a single-variable failure is not evidence that a factor is
# irrelevant: the grade is what matters.
FACTORS = [
    "error=clientinit",
    "error=afterinit",
    "wait=none",
    "wait=ack",
    "delay=100",
    "delay=300",
    "notify=enteronly",
    "cid=after",
    "groups=211",
    "groups=empty",
    "reason=0",
    "welcome=1",
    "defaults=official",
]


def pairwise():
    out = ["baseline"]
    out.extend(FACTORS)
    for i, a in enumerate(FACTORS):
        for b in FACTORS[i + 1 :]:
            out.append(f"{a},{b}")
    return out


def newest_log():
    logs = glob.glob(os.path.join(LOGDIR, "*.log"))
    return max(logs, key=os.path.getmtime) if logs else None


def ensure_client():
    if subprocess.run(["pgrep", "-f", "ts3client_mac"], capture_output=True).returncode != 0:
        subprocess.run(["open", "-a", "TeamSpeak 3 Client"], check=False)
        time.sleep(3)


def start_server(variant, log_path):
    shutil.rmtree(STATE, ignore_errors=True)
    os.makedirs(os.path.join(STATE, "files"))
    env = dict(os.environ)
    env.update(
        LITESPEAK_SERVER_STATE=os.path.join(STATE, "state.json"),
        LITESPEAK_FT_PORT="0",
        LITESPEAK_QUERY_PORT="0",
        LITESPEAK_HTTP_PORT="off",
        LITESPEAK_SSH_PORT="off",
    )
    if variant != "baseline":
        env["LITESPEAK_EXPERIMENT"] = variant
    server = subprocess.Popen(
        [SERVER, f"127.0.0.1:{PORT}"],
        env=env,
        stdout=open(log_path, "w"),
        stderr=subprocess.STDOUT,
    )
    time.sleep(0.8)
    return server


def prefilter(variant):
    server = start_server(variant, "/tmp/prefilter-server.log")
    env = dict(os.environ, LITESPEAK_PROBE_SERVER=f"127.0.0.1:{PORT}")
    out = subprocess.run(
        [
            "cargo",
            "test",
            "-q",
            "-p",
            "litespeak-core",
            "--test",
            "join_probe",
            "--",
            "--ignored",
            "--nocapture",
        ],
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
        timeout=120,
    )
    server.kill()
    server.wait()
    if "PREFILTER ok" in out.stdout:
        return "structural-ok", out.stdout
    detail = [
        line for line in (out.stdout + out.stderr).splitlines() if "EVENT" in line or "missing" in line
    ]
    return "structural-fail", " | ".join(detail[-3:])


def grade(text):
    """How far the stock client got, not just pass/fail.

    0 = never left Connecting / first notification rejected
    1 = Connected but never reached Establishing
    2 = reached Establishing (or established and then dropped)
    3 = Connection established and stayed up for the stability window
    """
    if "Connection established" in text:
        return 2 if "Connect status: Disconnected" in text else 3
    if "Establishing connection" in text:
        return 2
    if "Connect status: Connected" in text:
        return 1
    return 0


FRESH = "--reuse" not in sys.argv


def stock_trial(variant):
    server = start_server(variant, "/tmp/stock-server.log")
    if FRESH:
        # A long-lived client accumulates tabs and then silently stops opening
        # new ones, which showed up as bogus "Connecting" timeouts. A fresh
        # process costs ~2 s and gives one clean log per trial.
        subprocess.run(["pkill", "-f", "ts3client_mac"], check=False)
        time.sleep(0.6)
        open("/tmp/trial-marker", "w").close()
        subprocess.run(["open", f"ts3server://127.0.0.1?port={PORT}"], check=False)
        log = None
        deadline = time.time() + 6
        while time.time() < deadline:
            candidate = newest_log()
            if candidate and os.path.getmtime(candidate) > os.path.getmtime("/tmp/trial-marker"):
                log = candidate
                break
            time.sleep(0.1)
        offset = 0
    else:
        log = newest_log()
        offset = os.path.getsize(log) if log else 0
        subprocess.run(["open", f"ts3server://127.0.0.1?port={PORT}"], check=False)
    deadline = time.time() + 18
    established = None
    while time.time() < deadline:
        text = ""
        try:
            with open(log, "r", errors="ignore") as fh:
                fh.seek(offset)
                text = fh.read()
        except FileNotFoundError:
            pass
        if established is None and "Connection established" in text:
            established = time.time()
        if established is not None and time.time() - established >= 1.2:
            dropped = "Connect status: Disconnected" in text
            status = "dropped" if dropped else "ok"
            break
        if "Disconnected from server" in text and established is None:
            status = "fail"
            break
        time.sleep(0.05)
    else:
        status = "timeout"
    server.kill()
    server.wait()
    if FRESH:
        subprocess.run(["pkill", "-f", "ts3client_mac"], check=False)
    time.sleep(0.4)
    return status, text


def stock_result(variant):
    status, text = stock_trial(variant)
    return grade(text), status, text


def main():
    if not FRESH:
        ensure_client()
    selected = [arg for arg in sys.argv[1:] if not arg.startswith("--")] or pairwise()
    print(f"{'variant':34} {'structure':16} {'grade':5} {'stock':10} detail")
    for variant in selected:
        structural, detail = prefilter(variant)
        if structural != "structural-ok":
            print(f"{variant:34} {structural:16} {'-':5} {'skipped':10} {detail[:110]}")
            continue
        g, status, text = stock_result(variant)
        keys = [
            line.split("|", 2)[-1].strip()
            for line in text.splitlines()
            if "Connect status" in line or "SCHandler" in line
        ]
        print(f"{variant:34} {structural:16} {g:5} {status:10} {' | '.join(keys[-3:])[:110]}")


if __name__ == "__main__":
    main()
