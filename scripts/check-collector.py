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
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TOKEN = secrets.token_hex(32)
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
    env = dict(RADAR_BIND=addr, RADAR_BASE_URL=origin, RADAR_ACCESS_SHA256=secrets.token_hex(32),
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
    finally:
        proc.terminate()
        proc.wait(timeout=5)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp:
        exercise(Path(temp))
    print("PASS: separate credential, 7 employer feeds, scoped boards, quiet backfill, deduplication and earliest discovery")
