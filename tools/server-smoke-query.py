#!/usr/bin/env python3
"""Release smoke: connect to a started server and drive the raw ServerQuery.

The workflow starts the freshly built binary on 127.0.0.1, then runs this
script. It waits for the query port, logs in as `serveradmin` with the password
the workflow exported, and fails unless the replies look like a joined server.

Usage: server-smoke-query.py <port> [password]
"""

from __future__ import annotations

import socket
import sys
import time


def main() -> int:
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 10034
    password = sys.argv[2] if len(sys.argv) > 2 else "smoke"

    deadline = time.time() + 20
    while True:
        try:
            sock = socket.create_connection(("127.0.0.1", port), timeout=2)
            break
        except OSError:
            if time.time() > deadline:
                raise
            time.sleep(0.2)

    with sock:
        sock.sendall(
            (
                f"login serveradmin {password}\n"
                "use sid=1\n"
                "serverinfo\n"
                "whoami\n"
                "quit\n"
            ).encode()
        )
        data = b""
        while True:
            chunk = sock.recv(65536)
            if not chunk:
                break
            data += chunk

    text = data.decode(errors="replace")
    if "virtualserver_name=" not in text:
        print(text, file=sys.stderr)
        return 1
    if "client_login_name=serveradmin" not in text:
        print(text, file=sys.stderr)
        return 1
    if text.count("error id=0 msg=ok") < 3:
        print(text, file=sys.stderr)
        return 1
    print("server smoke ok")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
