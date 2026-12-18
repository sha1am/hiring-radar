#!/usr/bin/env python3
"""Exercise crawler and portal together on loopback. Run cargo build --locked first."""
import hashlib
import http.client
import json
import secrets
import socket
import sqlite3
import subprocess
import tempfile
import threading
import time
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

ROOT = Path(__file__).resolve().parents[1]
KEY = secrets.token_hex(32)
PAGES = Counter()
SEARCHES = []
DETAILS = []
SLOW = threading.Event()


def listing(number, title="Senior Backend Engineer"):
    return dict(title=title, externalPath=f"/job/Bengaluru/R{number}",
                locationsText="Bengaluru, India", postedOn="Posted Today",
                bulletFields=[f"R{number}"])


class Boards(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, data, status=200):
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        if status == 429:
            self.send_header("Retry-After", "7200")
        self.end_headers()
        self.wfile.write(json.dumps(data).encode())

    def do_GET(self):
        if self.path.startswith("/search?"):
            query = parse_qs(urlsplit(self.path).query)
            assert query["location"] == ["India"]
            SEARCHES.append(query["keywords"][0])
            return self.reply({}, 429 if len(SEARCHES) == 1 else 200)
        if self.path.startswith("/wday/"):
            DETAILS.append(self.path)
            return self.reply({"jobPostingInfo": {
                "jobDescription": "Build distributed systems in Rust with Kafka and Kubernetes."
            }})
        job = dict(id=1, title="Senior Platform Engineer", company_name="Northstar",
                   absolute_url="https://example.org/apply/1",
                   first_published=str(int(time.time()) - 320),
                   location={"name": "Bengaluru, India"},
                   content="Build distributed systems using Rust, Kafka and Kubernetes.")
        self.reply({"jobs": [job]} if "?" in self.path else job)

    def do_POST(self):
        tenant = self.path.split("/")[3]
        offset = json.loads(self.rfile.read(int(self.headers["Content-Length"])))["offset"]
        PAGES[tenant, offset] += 1
        if tenant == "timeout":
            if PAGES[tenant, offset] == 1:
                # Let the request actually hit the 15s server timeout.
                time.sleep(16)
                return
            return self.reply({"jobPostings": []})
        if tenant == "slow":
            SLOW.wait(12)
            return self.reply({"jobPostings": [listing(101, "Senior Software Engineer")]})
        if tenant == "partial":
            if offset:
                return self.reply({}, 403)
            return self.reply({"jobPostings": [listing(100, "Senior Backend Engineer C++")] + [{}] * 19})
        if offset == 0:
            return self.reply({"jobPostings": [
                listing(n, "Recruiter") for n in range(20)
            ]})
        if PAGES[tenant, offset] == 1:
            return self.reply({}, 503)
        self.reply({"jobPostings": [listing(99), listing(99)]})


def exercise(folder, boards):
    (folder / "config.toml").write_text((ROOT / "config.render.toml").read_text())
    (folder / "greenhouse.txt").write_text("northstar")
    (folder / "lever.txt").write_text("")
    (folder / "workday.txt").write_text("acme:wd5:Jobs\nslow:wd5:Jobs\npartial:wd5:Jobs\ntimeout:wd5:Jobs")
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        addr = f"127.0.0.1:{sock.getsockname()[1]}"
    origin = "http://" + addr
    env = dict(RADAR_COMPANIES_DIR=str(folder), RADAR_GREENHOUSE_BASE=boards,
               RADAR_WORKDAY_BASE=boards, RADAR_LI_GUEST_BASE=boards + "/search",
               RADAR_UI_DIR=str(ROOT / "frontend/dist"), RADAR_BIND=addr, RADAR_BASE_URL=origin,
               RADAR_ACCESS_SHA256=hashlib.sha256(KEY.encode()).hexdigest())

    for boot in range(3):
        if boot == 1:
            # Simulate an existing database before search filters were added.
            with sqlite3.connect(folder / "hiring.db") as db:
                settings = json.loads(db.execute("SELECT json FROM settings").fetchone()[0])
                settings.pop("search")
                settings["settings_version"] = 1
                db.execute("UPDATE settings SET json=?", (json.dumps(settings),))
                db.execute("DROP VIEW matching_candidates")
                db.execute("DROP TABLE search_filters")
                db.execute("ALTER TABLE candidates DROP COLUMN countries")
                db.execute("UPDATE candidates SET tags=NULL")
        if boot == 2:
            # Expire the fixture cooldown without sleeping for two hours.
            with sqlite3.connect(folder / "hiring.db") as db:
                db.execute("UPDATE linkedin_guest_schedule SET retry_at=0")
        proc = subprocess.Popen([ROOT / "target/debug/hiring-radar"], env=env, cwd=folder,
                                stdout=subprocess.DEVNULL)
        headers = {"Origin": origin, "Content-Type": "application/x-www-form-urlencoded"}

        def request(path, body=None):
            conn = http.client.HTTPConnection(addr, timeout=4)
            try:
                method = "PUT" if path == "/api/search" and body else "POST" if body else "GET"
                conn.request(method, path, body, headers)
                res = conn.getresponse()
                if path == "/login":
                    assert res.status == 303, res.status
                    headers["Cookie"] = res.getheader("Set-Cookie").split(";")[0]
                else:
                    assert res.status == 200, (path, res.status)
                    return json.loads(res.read())
            finally:
                conn.close()

        try:
            started = int(time.time())
            for _ in range(100):
                assert proc.poll() is None
                try:
                    request("/login", "key=" + KEY)
                    break
                except ConnectionRefusedError:
                    time.sleep(0.05)
            for _ in range(450):
                state = request("/api/bootstrap?hours=1&time=found")
                sources = {s["name"]: s for s in state["status"]["sources"]}
                rows = state["radar"]["items"]
                wd, guest = sources["workday"], sources["linkedin_guest"]
                if boot == 0 and wd["running"] and any(r["company"] == "Acme" for r in rows):
                    SLOW.set()
                if all(s["last_run"] and not s["running"] for s in sources.values() if s["enabled"]):
                    break
                time.sleep(0.05)
            assert SLOW.is_set(), "fast Workday company was blocked by another company"
            assert wd["fetched"] == 43 and wd["last_success"], wd
            assert any("page 2" in n["text"] and "403" in n["text"] for n in wd["notes"])
            assert len(rows) == 4 and all(r["status"] == "backfilled" for r in rows), rows
            assert all(r["apply_target"].startswith("https://") for r in rows)
            assert len(request("/api/radar?hours=1")["items"]) == 1
            assert len(request("/api/radar?hours=1&time=found&source=workday")["items"]) == 3
            if boot == 0:
                assert PAGES["timeout", 0] == 2
                assert PAGES["partial", 20] == 1 and PAGES["acme", 20] == 2
                calls = [p for p in DETAILS if "/acme/" in p]
                assert len(calls) <= 8 and calls[0].endswith("/R99"), calls
                assert guest["next_run"] >= started + 7200
            defaults = {"countries": ["IN"], "languages": ["C++", "Go", "Rust"]}
            assert request("/api/search")["search"] == defaults
            assert state["search"] == defaults
            if boot == 1:
                headers["Content-Type"] = "application/json"
                other = {"countries": ["DE"], "languages": ["Golang"]}
                assert request("/api/search", json.dumps(other))["search"]["languages"] == ["Go"]
                assert not request("/api/radar?time=found")["items"]
                request("/api/search", json.dumps(defaults))
                assert len(request("/api/radar?time=found")["items"]) == 4
            assert guest["rate_limited"] == (boot < 2)
            assert SEARCHES == ["C++ engineer", "Golang engineer"][:1 + int(boot == 2)], SEARCHES
        finally:
            proc.terminate()
            proc.wait(timeout=5)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Boards) as httpd:
        threading.Thread(target=httpd.serve_forever, daemon=True).start()
        try:
            exercise(Path(tmp), f"http://127.0.0.1:{httpd.server_port}")
        finally:
            httpd.shutdown()
    print("PASS: incremental results, Workday retry and partial pages, rate limits across restarts, both timelines")
