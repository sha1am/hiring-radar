#!/usr/bin/env python3
"""Offline integration check. Run cargo build --locked first."""
import gzip
import hashlib
import http.client
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit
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
requests = []
published = int(time.time()) - 2 * 86400
release_time = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(published))
ASHBY_APPLY = "https://jobs.ashbyhq.com/delta/gateway/application"


def job(number):
    return dict(id=number, title="Senior Backend Engineer", company_name="Example",
                absolute_url=f"https://example.org/apply/{number}",
                first_published=str(int(time.time()) - 5),
                location={"name": "Bengaluru, India"})


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, obj, compressed=False):
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        body = json.dumps(obj).encode()
        if compressed:
            self.send_header("Content-Encoding", "gzip")
            body = gzip.compress(body)
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path.startswith("/oracle/recruitingCEJobRequisitions?"):
            assert "locationId=300000000106947" in self.path
            post = dict(Id="543", Title="Software Development Engineer II", PostedDate=release_time[:10],
                        PrimaryLocationCountry="IN")
            return self.reply({"items": [{"TotalJobsCount": 4,
                "requisitionList": [post, None, post, dict(post, Id="111", PrimaryLocationCountry="US")]}]})
        if self.path.startswith("/oracle/recruitingCEJobRequisitionDetails/543?"):
            requests.append("Oracle")
            return self.reply(dict(Id="543", Title="Software Development Engineer II", PrimaryLocation="Noida",
                PrimaryLocationCountry="IN", ExternalPostedStartDate=release_time,
                ExternalDescriptionStr="<p>Build distributed systems in C with Kafka</p>",
                ExternalQualificationsStr="4+ years of experience",
                InternalQualificationsStr="Private field must never appear"))
        if self.path.startswith("/smart/"):
            posting = dict(id="44", name="Software Engineer 2-4 years", releasedDate=release_time,
                           company=dict(name="Foxtrot", identifier="Foxtrot"),
                           location=dict(country="in", city="Pune", hybrid=True))
            if self.path.startswith("/smart/Foxtrot/postings?"):
                requests.append("search")
                assert parse_qs(urlsplit(self.path).query)["country"] == ["in"]
                if requests.count("search") > 1:
                    self.send_response(429)
                    self.send_header("Retry-After", "7200")
                    self.end_headers()
                    return
                return self.reply(dict(totalFound=4, content=[posting, posting, {},
                    dict(posting, id="47", releasedDate="2019-04-23T05:30:00Z")]))
            assert self.path == "/smart/Foxtrot/postings/44"
            requests.append("SmartRecruiters")
            return self.reply(dict(posting, active=True, visibility="PUBLIC",
                postingUrl="https://jobs.smartrecruiters.com/Foxtrot/44-job", applyUrl="javascript:invalid",
                jobAd={"sections":{"jobDescription":{"text":"<p>Design distributed services</p>"},
                                   "qualifications":{"text":"<li>Rust and Golang</li>"}}}))
        if self.path.startswith("/amazon?"):
            query = parse_qs(urlsplit(self.path).query)
            assert query["normalized_country_code[]"] == ["IND"]
            assert query["category[]"] == ["software-development"]
            date = time.strftime("%B %d, %Y", time.gmtime(time.time() - 2 * 86400))
            opening = dict(id_icims="100", title="Software Development Engineer",
                           job_path="/en/jobs/100/engineer", posted_date=date,
                           country_code="IND", city="Hyderabad",
                           basic_qualifications="3+ years of experience<br/>C++17 required")
            old = dict(opening, posted_date="June 15, 2020")
            if query["offset"] == ["0"]:
                return self.reply({"jobs": [old] * 48 + [opening, None]})
            assert query["offset"] == ["50"]
            return self.reply({"jobs": [opening, dict(opening, id_icims="101",
                                     job_path="/en/jobs/101/another-engineer")]})
        if self.path.startswith("/guest"):
            return self.reply([])
        if self.path == "/demo/jobs?content=false":
            return self.reply({"jobs": [None, {"id": "broken"}, *jobs]})
        if self.path == "/lever?mode=json":
            return self.reply([{}, dict(id="lever1", text="C++ Backend Engineer",
                hostedUrl="https://jobs.lever.co/lever/lever1", applyUrl="",
                createdAt=int(time.time() - 10) * 1000, categories={"location":"Bengaluru, India"},
                descriptionPlain="Backend services in C++17 with Kafka and PostgreSQL.")])
        if self.path == "/delta":
            # A successful, empty first scan must not silence the first real opening.
            if len(jobs) == 1:
                return self.reply({"jobs": []}, compressed=True)
            job_data = dict(title="Golang Backend Engineer", isListed=True,
                publishedAt=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time()-60)),
                location="Berlin, Germany", secondaryLocations=[{"location": "Bengaluru",
                    "address": {"addressCountry": "India"}}], workplaceType="Hybrid",
                descriptionHtml="<p>3+ years of experience building services in Go and Kafka.</p>",
                jobUrl=ASHBY_APPLY.removesuffix("/application"), applyUrl=ASHBY_APPLY)
            return self.reply({"jobs": [job_data, job_data, {},
                dict(job_data, isListed=False, jobUrl="https://jobs.ashbyhq.com/delta/hidden"),
                dict(job_data, publishedAt="2022-03-05T12:00:00Z",
                     jobUrl="https://jobs.ashbyhq.com/delta/old")]}, compressed=True)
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
    for source, name in dict(greenhouse="demo", lever="lever", ashby="delta", smartrecruiters="Foxtrot", workday="").items():
        (folder / f"{source}.txt").write_text(name)
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        addr = f"127.0.0.1:{sock.getsockname()[1]}"
    origin = "http://" + addr
    env = dict(RADAR_COMPANIES_DIR=str(folder), RADAR_ORACLE_BASE=server + "/oracle", RADAR_GREENHOUSE_BASE=server,
               RADAR_SMARTRECRUITERS_BASE=server + "/smart",
               RADAR_LEVER_BASE=server, RADAR_ASHBY_BASE=server, RADAR_AMAZON_URL=server+"/amazon", RADAR_LI_GUEST_BASE=server+"/guest",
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
                boards = {s["name"]: s for s in state["status"]["sources"]}
                if (all(boards[name]["last_run"] and not boards[name]["running"]
                        for name in ("amazon", "ashby", "greenhouse", "lever", "smartrecruiters", "oracle"))
                        and (not boot or len(pushes) >= 2)):
                    break
                time.sleep(0.05)
            assert boards["greenhouse"]["fetched"] == len(jobs)
            for name in ("greenhouse", "lever"):
                assert any(not n["ok"] and "unreadable" in n["text"] for n in boards[name]["notes"])
            assert boards["ashby"]["last_success"]
            rows = state["radar"]["items"]
            assert len(rows) == (2 if boot == 0 else 4), [(r["company"], r["title"]) for r in rows]
            assert state["radar"]["weekly_matching"] == len(rows) + 4
            for source, language in (("smartrecruiters", "Rust"), ("oracle", "C")):
                posted = request(f"/api/radar?hours=1&source={source}")
                assert posted["breakdown"]["posted"] == 0 and posted["breakdown"]["discovered"] == 1
                assert not posted["items"]
                discovered = request(f"/api/radar?time=found&hours=1&source={source}")
                assert discovered["matching"] == 1
                card = discovered["items"][0]
                assert card["posted_at"] == published < card["detected_at"]
                assert card["has_posting_time"] and language in card["tags"]
                assert card["apply_target"] == card["url"] and "Private field" not in card["excerpt"]
                if source == "smartrecruiters":
                    assert card["work_mode"] == "hybrid" and card["years"] == "2–4 yrs", (card["work_mode"], card["years"])
                    assert not card["sde2"]
                    assert state["profile_years"] == 3.5 and not card["dimensions"]
                    if boot == 0:
                        first_seen = card["detected_at"]
                    else:
                        assert card["detected_at"] == first_seen
            assert requests.count("Oracle") == requests.count("SmartRecruiters") == 1
            assert requests.count("search") == min(boot+1,2)
            assert boards["smartrecruiters"]["rate_limited"] == (boot > 0)
            assert boards["amazon"]["fetched"] == 52
            sde = request("/api/radar?hours=168&sde2=1")
            assert sde["matching"] == sde["breakdown"]["sde2"] == 1
            assert sde["items"][0]["sde2"] and sde["items"][0]["level"] == "mid"
            assert request("/api/radar?hours=168&q=SDE-2")["matching"] == 1
            assert request("/api/radar?hours=168&sde2=1&language=Rust")["matching"] == 0
            family = request("/api/radar?hours=168&language=C%2FC%2B%2B")
            assert family["matching"] == family["language_counts"]["C/C++"] == 4
            assert request("/api/radar?hours=168&q=C")["matching"] == 1
            assert request("/api/radar?hours=168&q=C%2B%2B")["matching"] == 3
            assert not request("/api/radar?hours=24&source=amazon")["items"]
            week = request("/api/radar?hours=168&source=amazon")
            assert len(week["items"]) == 2
            assert all(j["years"] == "3+ yrs" and "C++" in j["tags"] for j in week["items"])
            lever = next(r for r in rows if r["source"] == "lever")
            assert lever["apply_target"] == lever["url"]
            if boot == 0:
                assert all(row["status"] == "backfilled" for row in rows) and not pushes
                settings = request("/api/settings")
                assert not settings["fresh_topic"]
                settings["radar_hours"] = 48
                settings["fresh_topic"] = TOPIC
                assert request("/api/settings", "PUT", json.dumps(settings))["fresh_topic"] == TOPIC
            else:
                assert request("/api/bootstrap")["radar"]["window_hours"] == 48
                assert sorted(pushes) == [("/" + TOPIC, "https://example.org/apply/2"),
                                          ("/" + TOPIC, ASHBY_APPLY)], "unexpected delivery"
                ashby = next(r for r in rows if r["source"] == "ashby")
                assert ashby["years"] == "3+ yrs" and "India" in ashby["location"]
                assert ashby["work_mode"] == "hybrid" and "Go" in ashby["tags"]
                assert details == [1, 2], "description downloaded twice"
                assert sum(row["status"] == "notified" for row in rows) == 2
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
    print("PASS: sign-in, quiet backfill, empty-board recovery, mixed feeds and no repeat alerts after restart")
