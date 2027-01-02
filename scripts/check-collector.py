#!/usr/bin/env python3
"""Check the Cloudflare-to-Render handoff with loopback boards and a disposable DB."""
import hashlib
import http.client
import json
import re
import secrets
import socket
import sqlite3
import subprocess
import tempfile
import time
from urllib.parse import urlencode
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TOKEN = secrets.token_hex(32)
OWNER = secrets.token_hex(32)
DIGEST = hashlib.sha256(TOKEN.encode()).hexdigest()
NOW = int(time.time())
SEEN = NOW - 600
STAMP = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(NOW - 1800))


def exercise(folder):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        addr = "127.0.0.1:" + str(sock.getsockname()[1])
    origin = "http://" + addr
    config = (ROOT / "config.render.toml").read_text()
    (folder / "config.toml").write_text(re.sub(r'collector_sha256 = ".*?"', f'collector_sha256 = "{DIGEST}"', config))
    env = dict(RADAR_BIND=addr, RADAR_BASE_URL=origin, RADAR_ACCESS_SHA256=hashlib.sha256(OWNER.encode()).hexdigest(),
               RADAR_UI_DIR=str(ROOT / "frontend/dist"),
               RADAR_COMPANIES_DIR=str(folder))
    for source in ("greenhouse", "ashby", "workday", "lever", "smartrecruiters"):
        (folder / f"{source}.txt").write_text("demo:wd5:careers" if source == "workday" else "demo")
    for suffix in ("ORACLE_BASE", "GREENHOUSE_BASE", "LI_GUEST_BASE", "LEVER_BASE", "ASHBY_BASE",
                   "WORKDAY_BASE", "SMARTRECRUITERS_BASE", "AMAZON_URL"):
        env["RADAR_"+suffix] = origin+"/disabled"
    proc = subprocess.Popen([ROOT / "target/debug/hiring-radar"], env=env, cwd=folder, stdout=subprocess.DEVNULL)

    def send(rows, status=204, key=TOKEN, path="/internal/collector"):
        conn = http.client.HTTPConnection(addr, timeout=5)
        try:
            conn.request("POST" if rows is not None else "GET", path,
                         json.dumps(rows), {"Authorization":"Bearer "+key,"Content-Type":"application/json"})
            res = conn.getresponse()
            assert res.status == status, (res.status, status)
            if status == 204:
                assert not res.read()
        finally:
            conn.close()

    try:
        for _ in range(100):
            assert proc.poll() is None
            try:
                send([], 401, "")
                break
            except ConnectionRefusedError:
                time.sleep(.05)
        send([], 401, DIGEST)
        send(None, 401, path="/api/settings")
        send(None, 401, path="/api/coverage")
        send(None, 401, path="/api/coverage/lookup?lookup=42")
        send({}, 401, key="", path="/internal/coverage")
        send({}, 400, path="/internal/coverage")
        send({}, 400)
        title = "Software Engineer II"
        body = "Embedded C developer with 2-4 years of experience in Linux"
        base = dict(source="greenhouse", board="demo", id="42", seen=SEEN, baseline=True)
        job = dict(id=42,title=title,location={"name":"Pune, India"},first_published=STAMP,
                   content=body,absolute_url="https://example.org/apply")
        gh = dict(base, job=job)
        send([gh]*13,400)
        send([dict(gh,board="unknown"),dict(gh,seen=NOW-8*86400),dict(gh,job=dict(job,absolute_url="javascript:bad"))])
        with sqlite3.connect(folder/"hiring.db") as db:
            assert not db.execute("SELECT COUNT(*) FROM candidates").fetchone()[0]
        rows = [
            gh,
            dict(base,source="lever", job=dict(id="42",text=title,createdAt=(NOW-1800)*1000,
                hostedUrl="https://jobs.lever.co/demo/42",descriptionPlain=body,categories=dict(location="Pune, India"))),
            dict(base,source="ashby",job=dict(isListed=True,title=title,publishedAt=STAMP,
                jobUrl="https://jobs.ashbyhq.com/demo/42",descriptionPlain=body,location="Pune, India")),
            dict(base,source="smartrecruiters",job=dict(id="42",name=title,releasedDate=STAMP,location=dict(city="Pune",country="in"),
                company=dict(name="Demo",identifier="demo"),active=True,visibility="PUBLIC",
                postingUrl="https://jobs.smartrecruiters.com/demo/42",jobAd=dict(sections=dict(qualifications=dict(text=body))))),
            dict(base,source="oracle",board="india",job=dict(Id="42",Title=title,PrimaryLocationCountry="IN",
                ExternalPostedStartDate=STAMP,PrimaryLocation="Pune",ExternalDescriptionStr=body)),
            dict(base,source="amazon",board="india",job=dict(id_icims="42",title=title,country_code="IND",city="Pune",
                job_path="/en/jobs/42/sde",posted_date=time.strftime("%B %d, %Y",time.gmtime(SEEN)),basic_qualifications=body)),
            dict(base,source="workday",board="demo:wd5:careers",id="/job/Pune/42",job=dict(title=title,externalPath="/job/Pune/42",
                locationsText="Pune, India",postedOn="Posted Today"),detail=dict(jobDescription=body,location="Pune, India")),
        ]
        send(rows)
        send(rows)
        send([dict(gh,seen=SEEN-30)])
        with sqlite3.connect(folder/"hiring.db") as db:
            data = db.execute("SELECT source, detected_at, posted_at, status FROM matching_candidates").fetchall()
            assert len(data) == 7, data
            for source, seen, posted, status in data:
                assert status == "backfilled" and seen == (SEEN-30 if source == "greenhouse" else SEEN)
                if source not in ("amazon","workday"):
                    assert posted == NOW-1800
            # Render saw only a title and already exhausted its detail budget.
            db.execute("UPDATE seen SET detail_read=0,detail_failures=3 WHERE source='workday'")
            db.execute("UPDATE candidates SET body='' WHERE source='workday'")
            db.commit()
            send([dict(rows[-1], seen=SEEN+120, baseline=False)])
            assert db.execute("SELECT body,detected_at FROM candidates WHERE source='workday'").fetchall() == [(body, SEEN)]
            db.execute("UPDATE candidates SET status='applied',body='' WHERE source='workday'")
            db.execute("UPDATE seen SET detail_read=0 WHERE source='workday'")
            db.commit()
            send([rows[-1]])
            assert db.execute("SELECT body,status FROM candidates WHERE source='workday'").fetchall() == [("", "applied")]
            assert not db.execute("SELECT COUNT(*) FROM notifications").fetchone()[0]

        conn = http.client.HTTPConnection(addr, timeout=5)
        conn.request("POST", "/login", "key="+OWNER, {"Origin":origin, "Content-Type":"application/x-www-form-urlencoded"})
        res = conn.getresponse()
        assert res.status == 303, res.status
        cookie = res.getheader("Set-Cookie").split(";")[0]
        conn.close()

        def read(path="/api/coverage", **params):
            if "lookup" in params:
                path += "/lookup"
            conn = http.client.HTTPConnection(addr, timeout=5)
            try:
                conn.request("GET", path+"?"+urlencode(dict({"hours":168,"time":"found"}, **params)), headers={"Cookie":cookie})
                res = conn.getresponse()
                assert res.status == 200, (path, res.status)
                return json.loads(res.read())
            finally:
                conn.close()

        initial = read()
        assert initial["counts"]["listed"] == initial["counts"]["duplicates"] == 7, initial
        assert initial["reasons"] == {"shown":7}, initial
        assert read(lookup="42")["total"] == 7
        assert read(lookup="2")["total"] == 0
        assert read(lookup="https://example.org/apply/?utm_source=x")["total"] == 1
        assert read(lookup="https://example.org/apply/?gh_jid=989")["total"] == 0
        assert read(limit=2)["reasons"] == {"shown":2, "page":5}
        assert read(time="posted",hours=1)["reasons"] == {"shown":5,"precision":2}
        assert read(time="posted",hours=1,reason="precision",only=1)["total"] == 2
        report = dict(health=dict(at=NOW,boards=[dict(source="greenhouse",board="demo",every=3,attempts=5,
            success=SEEN,failed=NOW-20,issue=429,retry=NOW+1200,pending=1)],oldest=None,
            last_delivery=NOW,waiting=1,delivery_status=204,samples=1), jobs=[
            dict(source="greenhouse",external="demo:77",company="Demo",title="Embedded Engineer",url="https://example.org/77",
                 seen=SEEN,phase="detail",front=SEEN,posted=SEEN,sample=SEEN+60)])
        send(report, path="/internal/coverage")
        send(report, path="/internal/coverage")
        assert read()["health"]["boards"][0]["issue"]==429
        assert read(lookup="77")["reasons"]=={"detail":1}
        assert read()["counts"]["sampled"]==1
        def extra(n, **fields):
            return dict(base,id=str(n),job=dict(job,id=n,absolute_url="https://example.org/"+str(n),**fields))
        # Keep varied metadata in the same seven-day cohort, with one primary outcome per ID.
        send([extra(78,content="C++ developer with 8-12 years of experience"),
              extra(79,content="Embedded C developer with 2-4 years of experience",
                    first_published=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(NOW-2*86400))),
              extra(80,content="Linux"),extra(81,content="Linux"),extra(82,content="Linux")])
        with sqlite3.connect(folder/"hiring.db") as db:
            # Pin two independent, deliberate search mismatches, plus a real
            # two-gate rejection to check the one-filter preview.
            db.execute("UPDATE candidates SET countries=',US,',tags=',C,' WHERE url='https://example.org/80'")
            db.execute("UPDATE candidates SET countries=',IN,',tags=',Java,' WHERE url='https://example.org/81'")
            db.execute("UPDATE candidates SET countries=',US,',tags=',Java,' WHERE url='https://example.org/82'")
        report_view=read(time="posted",hours=24)
        assert report_view["reasons"] == dict(shown=7,detail=1,experience=1,window=1,country=2,language=1), report_view
        assert sum(report_view["reasons"].values()) == report_view["counts"]["listed"] == 13
        assert read(reason="country",only=1)["total"] == 1
        assert read(reason="experience",only=1)["total"] == 1
        assert read(reason="language",only=1)["total"] == 1
        assert read(reason="window",time="posted",hours=24,only=1)["total"] == 1
        assert read("/api/radar",time="posted",hours=24)["matching"] == report_view["counts"]["shown"]
        assert read(min=100)["reasons"]["minimum"] > 0
        assert read(lookup="missing")["total"] == 0
        send([extra(77)])
        assert read(lookup="77")["reasons"] == {"shown":1}
        assert read()["counts"]["listed"] == 13
        low=extra(83,title="Analyst",content="Spreadsheet reports")
        send([low,low])
        rejected=read(lookup="83")
        assert rejected["reasons"] == {"score":1}, rejected
        trace=rejected["examples"][0]
        assert trace["score"] < trace["floor"] and trace["duplicate"]
        assert "body" not in trace
        with sqlite3.connect(folder/"hiring.db") as db:
            db.execute("UPDATE job_trace SET posted=? WHERE external='demo:83'",(NOW-8*86400,))
        assert read(lookup="83")["total"] == 0
    finally:
        proc.terminate()
        proc.wait(timeout=5)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp:
        exercise(Path(temp))
    print("PASS: 7 feeds, private coverage, deduplication, URL/ID lookup, scoring, isolated filters, time windows and recovery")
