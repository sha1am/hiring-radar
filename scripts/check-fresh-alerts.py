#!/usr/bin/env python3
"""Offline integration check. Run cargo build --locked first."""
import hashlib
import http.client
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import secrets
import socket
import subprocess
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
KEY = secrets.token_hex(32)
TOPIC = secrets.token_hex(16)
jobs, details, pushes = [], [], []


def job(number):
    return dict(id=number, title="Senior Backend Engineer", company_name="Example",
                absolute_url=f"https://example.org/apply/{number}",
                first_published=str(int(time.time()) - 5),
                location={"name": "Bengaluru, India"})


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, obj):
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(obj).encode())

    def do_GET(self):
        if self.path == "/demo/jobs?content=false":
            return self.reply({"jobs": jobs})
        number = int(self.path.rsplit("/", 1)[-1])
        details.append(number)
        self.reply(dict(job(number), content="5+ years of Rust, Kafka and Kubernetes experience."))

    def do_POST(self):
        self.rfile.read(int(self.headers["Content-Length"]))
        pushes.append((self.path, self.headers["Click"]))
        self.reply({"ok": True})


def exercise(folder, server):
    config = (ROOT / "config.render.toml").read_text()
    config = config[:config.index("[[crawl.linkedin_queries]]")] + config[config.index("[linkedin_voyager]"):]
    (folder / "config.toml").write_text(config.replace("https://ntfy.sh", server))
    for source in ("greenhouse", "lever", "workday"):
        (folder / f"{source}.txt").write_text("demo" if source == "greenhouse" else "")
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        addr = f"127.0.0.1:{sock.getsockname()[1]}"
    origin = "http://" + addr
    env = dict(RADAR_COMPANIES_DIR=str(folder), RADAR_GREENHOUSE_BASE=server,
               RADAR_BIND=addr, RADAR_BASE_URL=origin,
               RADAR_ACCESS_SHA256=hashlib.sha256(KEY.encode()).hexdigest())
    for boot in range(3):
        if boot < 2:
            jobs.append(job(boot + 1))
        proc = subprocess.Popen([ROOT / "target/debug/hiring-radar"], cwd=folder, env=env,
                                stdout=subprocess.DEVNULL)
        headers = {"Origin": origin}

        def request(path, method="GET", body=None, expected=200):
            conn = http.client.HTTPConnection(addr, timeout=5)
            try:
                conn.request(method, path, body, headers=headers)
                res = conn.getresponse()
                data = res.read()
                assert res.status == expected, (path, res.status)
                if expected == 303:
                    headers["Cookie"] = res.getheader("Set-Cookie").split(";")[0]
                if expected == 200:
                    return json.loads(data)
            finally:
                conn.close()

        try:
            for _ in range(100):
                assert proc.poll() is None, "server terminated"
                try:
                    request("/api/settings", expected=401)
                    break
                except ConnectionRefusedError:
                    time.sleep(0.05)
            headers["Content-Type"] = "application/x-www-form-urlencoded"
            request("/login", "POST", "key=" + KEY, 303)
            headers["Content-Type"] = "application/json"
            for _ in range(100):
                state = request("/api/bootstrap?hours=1")
                board = next(s for s in state["status"]["sources"] if s["name"] == "greenhouse")
                if board["last_run"] and not board["running"]:
                    break
                time.sleep(0.05)
            assert board["fetched"] == len(jobs), board
            rows = state["radar"]["items"]
            assert len(rows) == len(jobs), board
            if boot == 0:
                assert rows[0]["status"] == "backfilled" and not pushes
                settings = request("/api/settings")
                assert not settings["fresh_topic"]
                settings["fresh_topic"] = TOPIC
                assert request("/api/settings", "PUT", json.dumps(settings))["fresh_topic"] == TOPIC
            else:
                assert pushes == [("/" + TOPIC, "https://example.org/apply/2")], "unexpected delivery"
                assert details == [1, 2], "description downloaded twice"
                assert sum(row["status"] == "notified" for row in rows) == 1
        finally:
            proc.terminate()
            proc.wait(timeout=5)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp, ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as httpd:
        threading.Thread(target=httpd.serve_forever, daemon=True).start()
        try:
            exercise(Path(temp), f"http://127.0.0.1:{httpd.server_port}")
        finally:
            httpd.shutdown()
    print("PASS: sign-in, quiet backfill, one direct application alert, no repeat after restart")
