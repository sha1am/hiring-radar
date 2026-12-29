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


class BoardServer(ThreadingHTTPServer):
    # Several sources start together. Loopback also skips production pacing.
    request_queue_size = 64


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
        if self.path.startswith("/oracle/recruitingCEJobRequisitions?"):
            return self.reply({"items": [{"TotalJobsCount": 0, "requisitionList": []}]})
        if self.path.startswith("/amazon?"):
            return self.reply({"jobs":[]})
        if self.path.startswith("/search?"):
            query = parse_qs(urlsplit(self.path).query)
            assert query["location"] == ["India"]
            assert query["sortBy"] == ["DD"] and query["f_TPR"] == ["r3600"]
            SEARCHES.append(query["keywords"][0])
            return self.reply({}, 429 if len(SEARCHES) == 1 else 200)
        if self.path.startswith("/wday/"):
            DETAILS.append(self.path)
            if "/overflow/" in self.path:
                number = int(self.path.rsplit("R", 1)[1])
                language = "Python" if number < 208 else "Rust"
                return self.reply({"jobPostingInfo": {
                    "jobReqId": f"alternate-id-{number}",
                    "jobDescription": f"<p>Build services in {language}</p><ul><li>3–5 years required</li></ul>"
                }})
            return self.reply({"jobPostingInfo": {
                "jobDescription": "Build distributed systems in Rust with Kafka and Kubernetes."
            }})
        job = dict(id=1, title="Senior Platform Engineer", company_name="Northstar",
                   absolute_url="https://example.org/apply/1",
                   first_published=str(int(time.time()) - 320),
                   location={"name": "Bengaluru, India"},
                   content=("&lt;p&gt;Build distributed systems using Rust, Kafka and Kubernetes.&lt;/p&gt;"
                            + "&lt;p&gt;Collaborate with our engineering teams to deliver reliable services.&lt;/p&gt;" * 7
                            + "&lt;p&gt;Final requirement for this position.&lt;/p&gt;"))
        self.reply({"jobs": [job]} if "?" in self.path else job)

    def do_POST(self):
        tenant = self.path.split("/")[3]
        query = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        offset, filters = query["offset"], query["appliedFacets"]
        PAGES[tenant, offset] += 1
        if tenant == "busy":
            return self.reply({}, 429)
        if tenant in ("acme", "fallback"):
            if offset == 0 and not filters:
                group = dict(facetParameter="locationHierarchy1", values=[
                    dict(descriptor="India", id="tenant-india"),
                    dict(descriptor="Germany", id="tenant-germany")])
                return self.reply(dict(total=2100, jobPostings=[None] + [
                    listing(n, "Recruiter") for n in range(19)],
                    facets=[dict(facetParameter="locationMainGroup", values=[group])]))
            if tenant == "fallback":
                if filters:
                    return self.reply({}, 422)
                assert offset == 20
                return self.reply(dict(jobPostings=[]))
            assert filters == {"locationHierarchy1": ["tenant-india"]}
        if tenant == "timeout":
            if PAGES[tenant, offset] == 1:
                # Let the request actually hit the 15s server timeout.
                time.sleep(16)
                return
            return self.reply({"jobPostings": []})
        if tenant == "slow":
            SLOW.wait(12)
            return self.reply({"jobPostings": [listing(101, "Senior Software Engineer")]})
        if tenant == "overflow":
            return self.reply({"jobPostings": [listing(n) for n in range(200, 210)]})
        if tenant == "partial":
            if offset == 0 and PAGES[tenant, offset] == 1:
                # Drop the connection before headers. Retry this page once.
                self.close_connection = True
                return
            if offset:
                if PAGES[tenant, offset] == 1:
                    return self.reply({}, 403)
                return self.reply({"jobPostings": []})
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
    (folder / "workday.txt").write_text("acme:wd5:Jobs\nslow:wd5:Jobs\npartial:wd5:Jobs\ntimeout:wd5:Jobs\noverflow:wd5:Jobs\nfallback:wd5:Jobs\nbusy:wd5:Jobs")
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        addr = f"127.0.0.1:{sock.getsockname()[1]}"
    origin = "http://" + addr
    env = dict(RADAR_COMPANIES_DIR=str(folder), RADAR_ORACLE_BASE=boards + "/oracle", RADAR_GREENHOUSE_BASE=boards,
               RADAR_AMAZON_URL=boards + "/amazon", RADAR_WORKDAY_BASE=boards, RADAR_LI_GUEST_BASE=boards + "/search",
               RADAR_UI_DIR=str(ROOT / "frontend/dist"), RADAR_BIND=addr, RADAR_BASE_URL=origin,
               RADAR_ACCESS_SHA256=hashlib.sha256(KEY.encode()).hexdigest())

    for boot in range(3):
        if boot == 1:
            # Simulate an existing database before search filters were added.
            with sqlite3.connect(folder / "hiring.db") as db:
                settings = json.loads(db.execute("SELECT json FROM settings").fetchone()[0])
                settings.pop("search")
                settings["score_floor"] = 98
                db.execute("UPDATE candidates SET body='<p>Rust</p><p>4 yrs experience</p>' WHERE source='greenhouse'")
                db.execute("PRAGMA user_version=0")
                settings["settings_version"] = 1
                settings["years_experience"] = 3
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
                method = "PUT" if body and (path in ("/api/search", "/api/settings") or path.endswith("/saved")) else "POST" if body else "GET"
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
            assert wd["fetched"] == 93 and wd["last_success"], wd
            assert PAGES["busy", 0] == 1, "Workday Retry-After was lost across a restart"
            assert PAGES["fallback", 20] == boot + 1
            assert any("IN targeted" in n["text"] for n in wd["notes"])
            assert any("global fallback" in n["text"] for n in wd["notes"])
            assert any("skipped 1 unreadable" in n["text"] for n in wd["notes"])
            if boot == 0:
                assert any("page 2" in n["text"] and "403" in n["text"] for n in wd["notes"])
            expected = 4 if boot == 0 else 6
            assert len(rows) == expected and all(r["status"] == "backfilled" for r in rows), rows
            assert all(r["apply_target"].startswith("https://") for r in rows)
            assert len(request("/api/radar?hours=1")["items"]) == 1
            assert len(request("/api/radar?hours=1&time=found&source=workday")["items"]) == expected - 1
            partial = next(r for r in rows if r["company"] == "Partial")
            overflow = [p for p in DETAILS if "/overflow/" in p]
            assert len(overflow) == (8 if boot == 0 else 10) == len(set(overflow)), overflow
            assert all("<p>" not in r["excerpt"] for r in rows)
            if boot == 0:
                original = partial["id"], partial["detected_at"]
                assert not partial["excerpt"]
            else:
                assert (partial["id"], partial["detected_at"]) == original and "Rust" in partial["excerpt"]
                assert all("3–5 years" in r["excerpt"] for r in rows if r["company"] == "Overflow")
                assert not wd["new_posts"], wd
                assert next(r for r in rows if r["company"] == "Northstar")["years"] == "4+ yrs"
                with sqlite3.connect(folder / "hiring.db") as db:
                    assert db.execute("SELECT COUNT(*) FROM notifications").fetchone()[0] == 0
                    assert db.execute("""SELECT COUNT(*) FROM candidates c JOIN seen s ON s.urn=c.urn
                                         WHERE c.company='Overflow' AND c.detected_at!=s.first_seen""").fetchone()[0] == 0
            if boot == 0:
                assert PAGES["timeout", 0] == 2
                assert PAGES["partial", 0] == 2
                assert PAGES["partial", 20] == 1 and PAGES["acme", 20] == 2
                calls = [p for p in DETAILS if "/acme/" in p]
                assert len(calls) <= 8 and calls[0].endswith("/R99"), calls
                assert guest["next_run"] >= started + 7200
            defaults = {"countries": ["IN"], "languages": ["C/C++", "Go", "Rust"], "experience": "profile"}
            assert request("/api/search")["search"] == defaults
            assert state["search"] == defaults
            if boot == 1:
                headers["Content-Type"] = "application/json"
                shortlist = partial["id"]
                saved_path = f"/api/candidate/{shortlist}/saved"
                assert request(saved_path, '{"saved":true}')["saved"]
                assert request("/api/radar/dismiss", json.dumps([shortlist]))["dismissed"] == 0
                other = {"countries": ["DE"], "languages": ["Golang"]}
                assert request("/api/search", json.dumps(other))["search"]["languages"] == ["Go"]
                assert not request("/api/radar?time=found")["items"]
                assert request("/api/bootstrap")["saved"][0]["id"] == shortlist
                request("/api/search", json.dumps(defaults))
                assert len(request("/api/radar?time=found")["items"]) == expected
            if boot == 2:
                assert state["saved"][0]["id"] == shortlist and partial["saved"]
                headers["Content-Type"] = "application/json"
                assert not request(saved_path, '{"saved":false}')["saved"]
                assert not request("/api/bootstrap")["saved"]
                # A résumé change immediately updates visible jobs and scores.
                headers["Content-Type"] = "multipart/form-data; boundary=radarfixture"
                text = ("Experience\nBackend Engineer Jan 2021 - Jan 2024\n"
                        "Built high volume services in Go with Kafka, PostgreSQL, Kubernetes, "
                        "distributed systems and secure transaction processing. "
                        "Designed and deployed backend APIs at scale.\nSkills: Go, Rust, C++")
                request("/api/settings/resume", '--radarfixture\r\nContent-Disposition: form-data; '
                        'name="text"\r\n\r\n' + text + '\r\n--radarfixture--\r\n')
                search = request("/api/search")
                assert search["profile"]["years"] == 3.5 and search["profile"]["role_months"]["Go"] == 36
                assert "Rust" not in search["profile"]["employment_stack"]
                assert search["experience_band"] == {"min": 1.5, "max": 5.5}
                page = request("/api/radar?time=found")
                assert len(page["items"]) == 6 and page["breakdown"]["nearby"] == 1
                assert page["excluded_experience"] == 0
                assert request("/api/radar?time=found&yrs_have=3.5")["matching"] == 6
                four = next(r for r in page["items"] if r["company"] == "Northstar")
                assert four["years"] == "4+ yrs" and four["verdict"] != "apply"
                headers["Content-Type"] = "application/json"
                focused = request("/api/radar?time=found&language=C%2FC%2B%2B&limit=1")
                assert focused["all_languages"] == 6
                assert focused["matching"] == focused["language_counts"]["C/C++"]
                assert len(focused["items"]) == 1 and "C++" in focused["items"][0]["tags"]
                assert focused["items"][0]["verdict"] == "stretch"
                assert "no experience range" in focused["items"][0]["reason"]
                request("/api/search", json.dumps(dict(defaults, experience="stated")))
                stated = request("/api/radar?time=found")["items"]
                assert len(stated) == 3 and {r["company"] for r in stated} == {"Northstar", "Overflow"}
                request("/api/search", json.dumps(dict(defaults, experience="all")))
                assert len(request("/api/radar?time=found")["items"]) == 6
                settings = request("/api/settings")
                assert settings["years_experience"] == 3.5
                settings["years_experience"] = None
                request("/api/settings", json.dumps(settings))
                assert request("/api/search")["profile"]["years"] == 3
                request("/api/settings/resume/clear", "{}")
                cleared = request("/api/radar?time=found")["items"]
                assert all(not r["dimensions"] and not r["verdict"] for r in cleared)
                request("/api/radar/dismiss", json.dumps([cleared[0]["id"]]))
                assert len(request("/api/radar?time=found")["items"]) == 5
            assert guest["rate_limited"] == (boot < 2)
            assert SEARCHES == ['"C++" OR "Embedded C" OR "C Developer" OR "C programming"', "Golang engineer"][:1 + int(boot == 2)], SEARCHES
        finally:
            proc.terminate()
            proc.wait(timeout=5)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, BoardServer(("127.0.0.1", 0), Boards) as httpd:
        threading.Thread(target=httpd.serve_forever, daemon=True).start()
        try:
            exercise(Path(tmp), f"http://127.0.0.1:{httpd.server_port}")
        finally:
            httpd.shutdown()
    print("PASS: incremental results, Workday retry and partial pages, rate limits across restarts, both timelines")
