# Hiring Radar

Hiring Radar watches employer boards for new openings and ranks them against
your titles, locations, technology list and optional résumé. Open **Radar** to
see recent matches. Use **Apply** to open the employer's form or listing.
You decide whether to submit an application.

**Posted** uses the date supplied by the employer or job board. The 1h and
6h windows require a timestamp. This includes the first publication time from
Greenhouse, publication times from Ashby, Oracle and SmartRecruiters, and the
original time of a LinkedIn post. Lever supplies a creation time, labeled
**Created**. Windows of 24 hours or longer include calendar dates from Amazon
Jobs, Workday and LinkedIn guest search. Jobs with only a date or no date
never trigger first-hour alerts.

**Discovered** uses the first time the crawler saw a listing. A job published
two days ago and first seen five minutes ago counts under **Discovered → 1h**.
It stays out of **Posted → 1h**. A late description or a restart preserves the
recorded discovery time. The dashboard shows both counts for the same filters
and both dates on each card. Undated listings appear only under **Discovered**
with the label **Posting date unknown**.

Open **Job details** to read the full description when available,
mark an application or dismiss a job. Marking a job as applied only updates
your tracker. Bulk dismissal uses the IDs visible at the start of confirmation,
so newly arriving openings survive. Saved, applied and sent jobs are protected
from bulk dismissal. Time ranges and filters are bookmarkable.

Use **Save** to put a job on the **Saved** tab across devices. Select **Saved**
on a card to remove it from that list. A job stays on the shortlist when you
change Search, and leaves when you mark it applied, send an application,
dismiss it or reach the seven-day cutoff. Saving never extends that cutoff.

Select a language above the feed to focus on it temporarily. Counts cover
all matches for the current time window and filters, including those beyond
the first 200. A job mentioning two languages counts under both and once under
**All**. Exact language searches such as “Go” and “Golang” use the technology
tags extracted from titles and descriptions. Choose **Newest** to catch recent
openings or **Best fit** to rank by match score.

**SDE-2 only** focuses on explicit level-two titles such as SDE II, SDE2,
SWE II, Software Development Engineer 2 and Software Engineer II. Searching
for an exact alias such as `SDE-2` finds the same variants. Leave the filter off
to include roles advertised by years alone. The card shows **In range** when
your experience earns full credit. You can combine this filter with any
language and time window, then bookmark the result.

### Find out why a job is missing

Open **Status → Job coverage**, or choose **Missing a job?** on Radar. The
owner can paste a public employer URL or a requisition ID. Lookup reads the
local seven-day history and never visits the pasted link. A missing record
can mean an expired job, a different URL or a gap in collection. A job with
no record cannot be diagnosed as a scoring rejection.

Select an employer or discovery path to compare Cloudflare and Render.
Each opening counts once per source and requisition. **Trace this job** shows
the first observation, processing, duplicate and alert information. Older
records may have an unknown origin or an unavailable decision. The coverage
index retains short listing metadata and decisions for seven days. It omits
descriptions and résumé data.

Choose an outcome to see examples. Each opening has one primary outcome.
**Below scoring cutoff** shows the score and threshold at intake. **Radar
minimum score** reflects a temporary filter. For a location, language,
experience, time or minimum score exclusion, tick the preview checkbox to
see which stored jobs would match with just that change. The preview never
changes Search, the normal feed or alerts.

Expand **Cloudflare** to review last successful checks, failures, rate limits
and pending descriptions. Reports arrive about every four minutes over
the authenticated machine endpoint. A rotating extra page checks selected
healthy paginated boards every ten minutes. This is a sample of possible
gaps. It cannot establish complete coverage of an employer's openings.

### Search and résumé matching

Open **Search** to set active countries and programming languages. The initial
selection is India with C/C++, Golang and Rust. **C/C++** includes C, C++ and
mixed listings. A mixed listing counts once. Cards and résumé evidence still
show each language separately. Type `C` or `C++` into Radar to focus on one.
The grouped search includes embedded C and excludes C# and Objective-C
unless the job also mentions a selected language. A job qualifies when its location
matches any selected country and its title or description mentions any selected
language. Remote jobs need a country or recognized place. Clear a group to
remove its search restriction. The corresponding older location or stack rules
in Settings then apply. Changing Search keeps the retained jobs available.

The hosted profile starts at 3.5 years. Change **Your experience, in years**
under **Settings** or clear it to use dated work from your résumé. A one-time
upgrade sets 3.5 for the hosted profile when the prior value was 3 or unset.
Other overrides stay in place.

**Match my experience** allows two years on either side of your experience
in Settings or the estimate from your résumé. For example, **3.5 years**
gives a search range of **1.5–5.5 years**. A Software Engineer opening requiring
2–4 years earns full experience credit. A 4+ minimum is six months away and
still appears, as do jobs requiring 5+ or 5–8 years. A 6+ minimum falls
outside the window. Select **Review** below the filters to inspect excluded
jobs without changing your saved search or alert eligibility. Jobs without a number
stay visible except for clear seniority mismatches. Choose **Stated
requirements only** to hide those listings too, or **All experience levels**
to review all retained matches. The temporary **I have** filter in Radar uses
the same two-year margin and applies alongside your saved search.
Scoring still compares the job with your actual experience.
If a job is above your résumé level and gives no experience range, it can
score at most **Stretch**. A stated range that includes your experience can
still earn **Strong fit**. Jobs outside the range cannot earn Strong fit.
Without a known experience level the filter waits for a résumé or a value in Settings.

LinkedIn guest searches rotate through the selected country and language
combinations. India adds a level-two title query to the same rotation.
With both groups cleared, custom queries resume. Workday uses
these preferences to prioritize description requests. The Radar, Queue, Outbox
and alert queries use the same filters before sorting and pagination.

In **Job details**, review the score breakdown, résumé matches and gaps.
The search criteria never count as résumé evidence. Scoring runs locally by
default. Language aliases, explicit alternatives and required or preferred
phrasing are interpreted heuristically and can be imperfect.

### Phone alerts

1. Open **Settings → First-hour phone alerts → Generate a topic**.
2. In the [ntfy app](https://ntfy.sh/), subscribe to the generated topic and
   enable notifications. Anyone with this topic can read or send messages.
3. Save settings. New matches at the score floor or above, plus watched
   technologies, can now send a push immediately after detection. The default
   rolling limits are four per hour and one per company. Backfill stays silent.

The topic replaces the configured ntfy topic while this mode is on. Disabling it
restores the server configuration. The hosted default has no outbound alerts.
The push service sees the job title, employer, location, match score and links.
Keep the topic secret and disable it before generating a replacement.

## Running it

```bash
cp config.example.toml config.toml   # your profile, boards, ntfy topic, smtp user
cp .env.example .env                 # SMTP_PASSWORD, and LI_* only if you use voyager
./scripts/create-key.py | grep ^RADAR_ACCESS_SHA256= >> .env
docker compose up -d --build
```

Sign in at <http://127.0.0.1:8080> with the key in `~/.config/hiring-radar/access-key.txt`. That's the whole operating procedure —
`docker compose up -d` and nothing else. First build compiles ~400 crates;
after that, source edits rebuild in seconds because dependencies live in their
own layer.

Pick an **unguessable** ntfy topic (anyone who knows it can read your alerts),
then subscribe to it in the ntfy app on your phone.

State — the queue, the seen-set, the rolling budget, your settings and the
resume — lives on a named volume at `/data`, so it survives
`docker compose down`.

Both the volume and the container are named after the directory this repo sits
in, so **renaming or moving the directory starts you on a fresh, empty volume**.
The old one is still there under the old name (`docker volume ls`) — nothing is
lost, but the new instance bootstraps from scratch. That is usually what you
want after a rename; if not, copy the old volume across before starting.

## Owner access and hosting

The server uses a generated key for initial setup. Google sign-in replaces it
after the owner verifies their Gmail account. Keep the file private and save the
key in your password manager. Only its SHA-256 verifier belongs in the server
environment. Use the generator above, since a short human password would be
easy to guess offline. To rotate, move the key file aside, rerun the script,
replace the verifier on the hosting service and redeploy. Restarting invalidates
all sessions. Sessions also expire after 24 hours or when you sign out.

Keep local Docker bound to loopback. Hosted deployments need HTTPS and
`RADAR_BASE_URL` set to the exact public origin. Render supplies this through
`RENDER_EXTERNAL_URL`. Browser writes require a matching Origin. Only the
login endpoints and data-free checks at `/healthz` and `/readyz` are public.
For Vite development, set `RADAR_BASE_URL=http://127.0.0.1:5173` on the
backend and use that exact address in the browser.

### Sign in with Google

1. In [Google Auth Platform](https://console.cloud.google.com/auth/clients)
   select a project and complete branding. For a personal Gmail account, choose
   an external audience and add the owner as a test user if in testing.
2. Create a **Web application** client and add the exact site origin under
   **Authorized JavaScript origins**. For this deployment use
   `https://hiring-radar-19mh.onrender.com` without a path. The
   [Google Identity Services](https://developers.google.com/identity/gsi/web/guides/get-google-api-clientid)
   popup uses a same-origin POST. No redirect URI or client secret is needed.
3. Open **Settings → Manage Google sign-in**. Confirm the owner address, enter
   the public Web client ID ending in `.apps.googleusercontent.com` and sign
   in with the chosen Google account. The address is locked once saved.
4. The server verifies the signature, issuer, audience, time, one-time nonce,
   and verified Gmail address. The first successful sign-in binds Google's
   account ID in the private database, revokes old sessions and disables key
   login. Keep the verifier configured for startup. Rotating it does not
   override a linked account.

The hosted and local databases have separate owner settings. For a local client
register the exact local origin in Google Cloud. Keep the client available in
Google Cloud after linking it. Removing it can lock you out.

### Share the dashboard with one more Google account

Both accounts use the same résumé, searches, settings, saved jobs, drafts and
application history. Either person can edit them. Only the owner can manage
sign-in, revoke access, access the storage provisioning key or send email.
Sharing uses the existing crawler and database.

Sharing is off unless the server config contains a `[server.google_share]`
section with `owner` and `member` fingerprints. Each is the lowercase hex
SHA-256 digest of the exact site origin (no trailing slash), Google Web client
ID and lowercase Gmail address, joined by two newline characters with no
trailing newline. The fingerprints keep literal addresses out of the config.
Someone who knows a possible address can check it against the fingerprint.

The owner must link Google first. The member then uses the same **Sign in
with Google** button. The first successful sign-in binds the member's Google
account ID in the private database. No invitation email is sent. The owner
can see the verified address under **Settings → Account** after sign-in.
**Revoke access** cancels a pending invitation or signs out the member and
blocks future sign-ins. Revocation survives restarts and redeploys with the
same configuration. It leaves all shared data and the owner's access intact.

### Render

The Blueprint in `render.yaml` uses a single free Docker web service.
Use the output of `./scripts/create-key.py` to set `RADAR_ACCESS_SHA256`
in the Render dashboard. Do not upload the key file, local config, or .env.
The hosted configuration uses public job boards and dashboard-only alerts.
The running service asks its private backup Site to check the public readiness
endpoint every six minutes. The Site checks for a saved snapshot and a completed
crawl and keeps the most recent 240 results on its [owner-only status page](https://hiring-radar-store-19mh.fair-wave-2715.chatgpt.site/).
Only the fixed public readiness URL is requested. Keep the Site private.

[Render Free](https://render.com/articles/do-render-apps-sleep-or-have-cold-starts)
sleeps after 15 minutes of inactivity. These checks provide inbound traffic
while the app is running. If the app stops completely, a visitor or the separate
GitHub check can restart it. A 31-day month uses up to 744 of the workspace's
750 free hours. Other services share those hours and the bandwidth allowance.
Set `server.external_monitor = false` in the hosted config to allow idle sleep.
Local Docker has no external monitor and still uses its named volume.

The hosted service restores the last compressed SQLite snapshot on startup.
The first checkpoints run after about one and ten minutes. While the monitor
is healthy, later automatic checkpoints scale with compressed size from nine
minutes to two hours, targeting about 2 GB per month for routine transfers.
The target excludes unusually large snapshots, restarts, edits, and alerts.
Authenticated edits and successful alerts trigger immediate checkpoints.
A restart can lose unsaved scan results. The next scan rediscovers live listings.
A failed restore stops startup
to protect the remote data. A conflicting write fails instead of replacing
a newer snapshot. A single instance is required. Snapshot size is capped at
32 MiB compressed, 192 MiB expanded. Listings expire after seven days, including jobs marked applied, sent or dismissed.
Cleanup runs at startup and every 15 minutes, using publication time where available
and discovery time otherwise. Hashed listing IDs remain to prevent duplicate alerts.
Your résumé and preferences have their own storage and do not expire.

To pair or rotate storage, keep the Render-generated `RADAR_STORAGE_SEED`
private. Read `/api/storage/public-key` while signed in and pass that public
value to `cargo run --locked --example seal-storage -- PUBLIC_KEY`. Supply
the private Site service token through secure standard input. Set the encrypted
output as `RADAR_STORAGE_SEALED` and the Site HTTPS URL ending in `/snapshot`
as `RADAR_STORAGE_URL` in Render. Only sealed ciphertext and the endpoint may appear in the Blueprint. Never commit the token or the seed.
A new seed requires resealing. Verify a normal start and a subsequent restart
before relying on a new pairing.

[The independent recovery check](.github/workflows/radar-check.yml) is scheduled
for minutes 11 and 41 each hour on the default GitHub branch. It checks sign-in
enforcement, completed board ingestion and checkpoint health without credentials.
A cold start runs a scan. [Render Free](https://render.com/docs/free) sleeps
after 15 idle minutes, and [GitHub schedules](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#schedule)
can run late or be disabled after 60 days of inactivity on a public repository.
While awake, the hosted configuration polls Greenhouse, Lever, Ashby, Oracle
and SmartRecruiters about every three minutes plus crawl time and up to 30
seconds of jitter. Amazon India runs every ten minutes. Workday checks up to
three pages per employer at ten-minute intervals between full scans. A full
scan becomes due 30 minutes after the last one finishes. Completed employer
boards appear while slower boards are still scanning.

On large Workday boards the first page provides each employer’s country
or office filters. When one filter covers all selected countries, the remaining
pages target them, up to nine per full scan. Unsupported filters fall back to
global pagination. **Status** shows the strategy and page limit. The crawler
spaces requests across employers, retries a temporary page failure once and
remembers per-employer HTTP 429 cooldowns across restarts. Each employer has
eight description requests per scan. The crawler prioritizes location,
experience, languages, SDE-2 titles and job type. It retries missing
descriptions on later scans up to three failures per job. Recovered openings
keep their original discovery time and never trigger a second alert.

[Oracle Careers](https://careers.oracle.com/en/sites/jobsearch/jobs) and
[SmartRecruiters](https://developers.smartrecruiters.com/docs/endpoints)
use public India listings and load descriptions separately to find languages
missing from job titles. Add SmartRecruiters company identifiers to
[`companies/smartrecruiters.txt`](companies/smartrecruiters.txt). Each scan
checks up to three pages per board and loads up to 32 new Oracle descriptions
and 12 per SmartRecruiters employer. The service records the first sighting
before requesting descriptions and persists rate limits across restarts.

The public [Amazon Jobs India search](https://www.amazon.jobs/en/search?normalized_country_code%5B%5D=IND&category%5B%5D=software-development)
provides software roles, descriptions and qualifications. The service checks
up to three pages of 50 results. It skips this source when the country
selection excludes India. Requisition IDs identify openings across pages.
The source supplies a calendar date, so first-hour alerts exclude these jobs.

The [Ashby posting API](https://developers.ashbyhq.com/docs/public-job-posting-api)
provides descriptions, application links and additional office locations.
Add one employer name from `jobs.ashbyhq.com/<board>` per line to
[`companies/ashby.txt`](companies/ashby.txt). Only listed openings with a valid
publication timestamp qualify. Requests run sequentially, pause on rate limits
and use conditional requests once a board's recent IDs have been recorded.
Other listings can still reach Radar when one fails to parse. **Status** reports skipped listings.

LinkedIn guest search rotates through one query every ten minutes plus jitter.
After HTTP 429 it waits 15, 30, then 60 minutes for consecutive limits, or
longer if the server requests it. The schedule is saved in SQLite. See
**Status** for retry times and incomplete scans.

Run `cargo build --locked` and `python3 scripts/check-crawl.py` for the offline
crawler check. It exercises partial results, a real request timeout, retry
limits across restarts and both time filters using local fixtures.
Run `python3 scripts/check-fresh-alerts.py` to test empty first scans, malformed
listings, multi-office jobs and notification delivery to a local test receiver.

### Independent India collector

The optional [Cloudflare Worker](collector/worker.mjs) uses a SQLite Durable
Object alarm to poll public employer feeds even when Render is asleep. It spreads
requests over 15-second batches. Target intervals are three minutes for Greenhouse
and Lever, four for Oracle, five for Ashby and SmartRecruiters, seven for Workday
and ten for Amazon. Polling covers the first results page. Workday uses the
employer's India filter when available and falls back to global listings if
rejected. Rate limits, outages and free-plan quotas can delay scans. Render
continues deeper scans and LinkedIn.

A separate Cloudflare schedule checks every five minutes for a missing alarm
and restarts it if needed. Only the alarm runs the board scans. The collector
can start and recover with no dashboard visitors and no running laptop.

The collector queues recent engineering listings for India and retries delivery
after a cold start. Queue entries expire after seven days. Render validates each
listing against the configured boards, preserves the earliest discovery, and
applies the normal search, résumé and alert rules. The first scan of each board
is silent. The collector has no dashboard, résumé or backup access.

To pair your own deployment, set the fixed HTTPS inbox in `collector/worker.mjs`
to your Render service's `/internal/collector`. From `collector/`, deploy with
`npx wrangler deploy` in your Cloudflare account. Open the Worker's `/healthz`
to start the alarm and copy its public `fingerprint` to `server.collector_sha256`
in the app configuration. Redeploy the app. Removing this setting disables
ingestion. The private credential stays in the Durable Object. Deploy the Worker
again after changing board files. Health reports the schedule, board coverage
and queue totals. A delivery status of 204 confirms receipt of a batch before
filtering. Acknowledged jobs use the app's regular snapshot schedule.

Run `node --test collector/engine.test.mjs` with a Node version supporting
`node:sqlite`. After `cargo build --locked`, run `python3 scripts/check-collector.py`
to test the receiving endpoint using fixtures for all seven sources.

## The one interesting problem

You want alerts **the moment** a post is detected — but you also don't want 40
pings an hour. Instant-fire and a rate cap fight each other: if you fire on the
first decent post at 2:05 you can burn your last slot right before a great post
at 2:25, and you can't un-send a notification. This is an online decision under
a budget you can't take back.

The resolution is a **tiered release policy** over a **rolling-60-minute
budget**, not one rule (`src/release.rs`):

| Tier | Score | Behaviour | Latency |
|------|-------|-----------|---------|
| Exceptional | ≥ 92 | fire immediately, jump the queue | seconds |
| Strong | 75–92 | short **settling window**, then release best-of-window if a slot is free | a few min |
| Marginal | 55–75 | never instant — hourly digest only | ≤ 1h |
| —     | < 55  | dropped, never stored | — |

Plus: a hard cap of **4 sent/hour**, a **per-poster cap** (one recruiter can't
eat all four slots), **rollover** (a strong post that loses this hour keeps
competing until it expires, ~12h), priority = **match × freshness** (2h
half-life, so a newer post of equal match wins the slot), and an optional
**adaptive threshold** that relaxes the bar as the hour drains so a quiet hour
doesn't waste the budget.

Every threshold in that table is editable in Settings without a rebuild.

## Matching against your resume

Upload a PDF (or paste the text) in **Settings → Resume**. It is read once into
a profile — years, level, discipline, stack — and every posting is scored
against that profile instead of against a keyword list you maintain by hand.

Reading the resume is the part that is easy to get wrong, because a resume is
two documents in one: a record of what you did, and an index of words you want a
search to hit. So the reader separates them. Roles and level come from the
experience and projects sections only — a line reading `Frontend: React, HTML5,
CSS3` is a vocabulary claim, not a job, and reading it as one had every frontend
posting scoring as though frontend were the work. The stack comes from the whole
document, because the skills list is exactly where a resume names its
technologies and is the one section that means what it says.

Experience comes from the dates in the jobs, merged so a project running
alongside a job is not double counted and gaps between jobs are not counted at
all — and not from the degree four lines below, which would have added four
years of professional experience to every new graduate. Level follows from the
years; a level claimed in the work section can only raise it, never lower it.
("St. Michael's Sr. Sec. School" is not a claim to be senior. It was making
one.)

Disciplines are ranked by evidence rather than by presence. One mention of
"full-stack" in a project title is not the same claim as backend work described
across nine bullets, and a secondary discipline counts for less when a posting
is scored.

Settings shows exactly what was read — years, level, discipline, the technology
list — because every score on the board is downstream of it, and a profile you
cannot see is one you cannot correct.

## Scoring: an ATS, pointed the other way

`src/ats.rs` asks what a real applicant tracking system asks — does this person
meet the requirements, and which ones do they miss — and answers it in the
direction that is useful to the candidate. Five dimensions, weighted to a
hundred:

| dimension | weight | the question |
|-----------|--------|--------------|
| stack     | 35     | do you write what they need written? |
| years     | 20     | are you experienced enough? |
| role      | 20     | is this the kind of engineering you do? |
| level     | 15     | is it pitched at your level? |
| location  | 10     | can you take it? |

The weighted sum is then scaled by a relevance factor built from the stack and
role fits. A flat sum let years, level and location — three things true of you
wherever you apply — carry a frontend posting to 49 for a backend engineer, and
nobody is hired for a frontend role because they live in the right city.

Languages carry twice the weight of other technologies. Within that comparison,
a skill mentioned in the title has twice its usual weight, a required skill
has 1.5 times its weight and an optional skill has 0.3 times its weight.
Employment evidence receives full credit, projects receive 93% and a listed
skill receives 82%. An explicit choice such as Go or Rust uses the strongest
matching language. Optional skills only add a small bonus. Search preferences
control visibility independently of the score and the instant alert list.

If a job requires a specific duration in a language, the scorer checks dated
jobs that mention it. Their combined duration is an estimate and overlapping
months count once. A three-year role with Rust in its stack can be an Apply
match for someone with three years of experience and Rust under Skills.
When the posting specifically asks for three years **in Rust**, a résumé
without that dated evidence gets a reminder to verify the requirement.
The job stays visible when its overall experience range fits.

The recommendation limits the final score. Stretch tops out at 71, Reach at
54 and Skip at 34. Title-only listings and unverified language durations
receive at most Stretch until the evidence supports a stronger match.
Open Job details to see the evidence, gaps and weighted breakdown.

Scoring itself is arithmetic — no call, no waiting — so the number on the card is
the number the release engine acted on and you can reproduce it by hand. What a
model changes is what goes *into* it, plus one dimension of its own:

| dimension | weight | the question |
|-----------|--------|--------------|
| judgement | 15     | what does a model make of you against this posting? |

Added on top of the hundred rather than carved out of it, and the total is
divided by the weight actually present. Two reasons. With no model configured,
every number on the board is exactly what it was — turning one on is the only
thing that moves scores, not an invisible rebalancing of the five dimensions
that were already there. And with one, fifteen out of a hundred and fifteen is
about right for an opinion: enough to separate two postings the dimensions score
identically, never enough to carry a job you cannot do past a stack score of
zero. It is a dimension like any other, so it appears in the breakdown with the
model's own sentence saying why.

Postings from other departments are ruled out before any of this: recruiting,
sales, clinical, operations and the rest arrive on the same company boards as
the engineering roles, name no technology and no discipline, and would otherwise
collect the benefit of the doubt on both and pass on years, level and location
alone. A title carrying an engineering word as a whole word is engineering
whatever else it says, which is what keeps "Software Engineer, Sales Platform"
and drops "Engineering Recruiter".

## Letting a model read the postings

Optional, and off by default. With `[llm] provider = "none"` the heuristics do
all the reading: the board still works, the filters still fill, the scores are
just blunter.

With a model configured, every posting gets one call — in the background, never
on the crawl path, because inference takes seconds per posting and a crawl that
waits for it would turn a ninety-second cycle into an hour and miss the posts it
exists to catch. What comes back is stored in full:

- **must-have versus nice-to-have.** The single biggest thing a model adds. "5+
  years of Go" and "exposure to Kubernetes a plus" were worth exactly the same
  before, because a flat list of technologies cannot express the difference —
  and the difference is most of what a requirement means. A preferred
  technology is now worth about a third of a required one and never appears in
  the list of things you are missing: a list of things to go and learn should
  not be padded with things the posting called a bonus.
- **what the job involves, and what business it is in** — responsibilities and a
  domain, both closed-vocabulary where it matters.
- **pay, when it is stated**, formatted the way it was quoted: lakhs for rupees,
  because every Indian posting says LPA and "3500k" is a number nobody says out
  loud.
- **visa sponsorship**, and **red flags** — an unpaid task, equity instead of
  salary, ten years wanted for a mid-level title.
- **a one-sentence summary**, which sits above the assessment on the card,
  because "what is this job" comes before "how well does it suit you".
- **its own 0-100 read of the fit**, with the sentence that decided it.
- **the reply exactly as it arrived.** A schema is a guess about what will
  matter later, and this is the only copy of what was actually said: re-reading
  a stored reply is free, re-asking is a call per posting.

The candidate goes into the prompt alongside the posting, which is what makes
the call worth paying for — "does this want five years of Kafka" is a question
about the text, "is this worth your evening" is a question about both.

Configure it in `config.toml`:

```toml
[llm]
provider = "openai"                     # "none" | "openai" | "ollama"
base_url = "https://api.openai.com/v1"  # or OpenRouter, Groq, Ollama's /v1
model    = "gpt-5.4-mini"
```

and put `OPENAI_API_KEY` in `.env` — a key in a mounted config file is a key in
your shell history and your backups. Everything hosted speaks the same
chat-completions shape, so pointing `base_url` somewhere else is the whole
migration. JSON mode rather than a strict schema, because the strict one is not
understood everywhere and the reply has to be validated in Rust regardless: a
model *will* occasionally return a string where a number belongs, and one bad
reply must not poison a batch.

The Status tab shows which model is reading, how many postings it has got
through, how many are queued and how many tokens it has spent. That last number
is there because this is the only part of the system billed per posting, and a
counter you can see is the difference between an experiment and a surprise.

## Watching for a technology

**Settings → Tell me the moment you see** is a list of technologies — `go` by
default. A posting naming one of them skips the score floor, skips the settling
window and skips the release bar: it lands on the board and goes out the moment
it is found, whatever else it scored. The hourly cap still holds, so this
changes what is worth an interruption, not how many interruptions there are.

It is a standing alert, not a filter. "Tell me about every Go job" and "hide the
jobs that are not Go" are different requests — the second is `stack` plus
`stack policy` — and answering the first with the second gets you a quiet board
and no idea what you missed. Rows that came in this way carry an amber dot.

## The outbox

Every post scoring at or above the **outbox bar** (Settings, default 70) gets a
ready-to-edit draft and sits in `/outbox` until you send, apply or dismiss it.

This is deliberately independent of the alert budget. The 4/hour cap limits how
often your phone buzzes; it should not limit how much you can work through. A
post that scored 88 on a busy morning is no less worth applying to for having
missed a notification slot, and tying the two together is how a job-hunting tool
quietly loses you the job.

Backfilled posts are stored without a draft — drafting hundreds during the first
crawl would stall it, badly so with a local LLM configured — so the outbox fills
them in for what is actually on screen and persists them, which happens once.

## Filtering the board

Radar opens on the window saved in Settings unless a bookmark specifies
another duration. The weekly shortcut shows how many matches you would see
over seven days with the same filters. Expand **How filters affect results**
to see how many retained jobs remain after each filter and how many the
two-year margin added. Counts cover the entire result set before pagination.
The starting count excludes dismissed jobs unless you are viewing them.
**Status** shows what each source fetched and what the crawler discarded
before storage.

Filters apply before pagination. Text searches cover titles, companies,
locations and matched résumé terms. An exact language query uses technology
tags from the title and description. Multiple technology chips match any
selected tag. The language focus applies on top of these filters.

## Modes

Choose a preset under **Settings → Sources**, or select individual sources.

| Mode | What it watches | Needs |
|------|-----------------|-------|
| **Employer boards only** | Amazon India, Ashby, Greenhouse, Lever, Oracle, SmartRecruiters and Workday | Public listings |
| **LinkedIn feed only** | Hashtag searches of feed posts | `li_at` cookie and a live queryId |
| **All boards and LinkedIn** | Employer boards, guest listings and configured feed posts | Feed posts require the credentials above |

Changing a checkbox selects **Custom** and preserves the other choices. Existing
Custom and LinkedIn-only installations keep newly added sources off until you select them.

### LinkedIn posts mode

This is the mode the project was originally about — actual posts from people
hiring, not formal listings. Setup:

1. Put your cookie in `.env`: `LI_AT=...` (and `LI_JSESSIONID=...`). These are
   secrets, so they stay out of the web form and out of git. **Changing `.env`
   needs a container restart** — the environment is read once at boot.
2. Open a LinkedIn content search with DevTools → Network, find the
   `voyager/api/graphql` request, and copy its `queryId`. Paste it into
   Settings → Sources. It is not a secret — just a constant that breaks whenever
   LinkedIn ships — so it lives in settings and needs no rebuild.
3. Set your searches, one per line. Hashtags work best: `#hiring`, `#hiringnow`.
   Each runs as its own search rather than one OR'd blob, which returns a better
   mix.

### Covering a window

"Every #hiring post from the last 24 hours" needs two things that one request
does not give you.

**Real post times.** Voyager reports no timestamp, so a 24-hour window would
otherwise measure when *we crawled*, not when anything was posted — a week-old
post looks brand new the moment it is first seen. LinkedIn activity ids are
Snowflake-style, with creation time in the high 41 bits, so the time comes out
of the URN with no extra request. The bit layout is undocumented, so the result
goes through the same plausibility gate as every other timestamp: if it is
wrong the answer lands decades away, gets rejected, and detection time is used
instead.

**Pagination.** One request returns one page, which on a busy hashtag can be
under an hour. Each search now walks back page by page until it passes the
window, sorted by date so walking pages walks backwards in time.

That walk happens **once**. Repeating it every crawl would be three hashtags
times eight pages every 90 seconds — roughly a thousand authenticated requests
an hour against an API that bans accounts for much less. Once the window is
filled, only new posts matter and new posts are on page one, so later crawls
read `Pages when polling` (default 2) instead. Both are in Settings, along with
`Collect posts from the last (h)`.

If a search hits its page limit before covering the window, the status panel
says so — `#hiring: 100 posts in last 24h (5 pages, reached 16.5h back), page
limit hit` — rather than quietly giving you a partial window.

A feed post has no title field, so its "title" is just the first line. Matching
job titles against that is meaningless, so for these posts the title budget is
redistributed into the content score, where the post's own text can earn it.
Without that, every feed post would forfeit 40 points and sit below any sane
floor — the mode would look broken rather than empty.

When it breaks — and it will, because Voyager is LinkedIn's private API — the
status panel says how. A 200 that yields no posts reports the payload's actual
shape, so you can correct the field names in `looks_like_post` instead of
guessing. 401/403 means the cookie expired; 400 means the queryId or variables
were rejected.

## Location

`locations` used to be worth ten points out of a hundred, which meant it never
actually decided anything: a San Francisco role with a strong resume match
cleared the floor and alerted anyway. Settings → **Location matching** now
chooses how hard the list bites:

- **Only these locations** — anything elsewhere is discarded outright, like a
  dealbreaker. This is what "only send me India jobs" has to mean.
- **Prefer these locations** — the old behaviour: adds points, never decides.
- **Ignore location** — score on the work alone.

Place names are canonicalised on both sides, which matters more than it sounds:
you write "Gurugram", the post says "Gurgaon"; you write "India", the post says
"Bengaluru". Plain substring matching misses both, and under a hard filter it
discards exactly the jobs you set the filter up to keep. A country therefore
matches every city inside it, aliases resolve to one canonical name, and
matching is whole-word so "Pune" does not match "Puneet".

Feed posts state no location at all, so one is inferred from the post text
before scoring — otherwise an India-only filter would silently pass every
LinkedIn post for want of a value. When nothing can be determined, that is
treated as its own case rather than as a miss: **Keep posts whose location I
can't determine** decides it, because rejecting unknowns is defensible but does
throw away real matches.

Posts dropped this way are counted separately on the status panel
("3 wrong location") rather than vanishing into the score-floor number, so
turning the filter on never looks like the profile suddenly matching nothing.

## Settings

`/settings` edits, live, with no restart:

- **Matching** — resume, years of experience, titles, keywords, locations,
  remote-ok, seniority, languages you write + stack policy, the instant list,
  dealbreakers, min salary.
- **Sources** — Greenhouse board tokens, LinkedIn queries, per-source on/off.
- **Alert budget** — hourly cap, per-company cap, tier thresholds, settling
  window, rollover TTL, adaptive bar, radar window.

`config.toml` is mounted read-only, so it is the *seed* and the only place
secrets are referenced; a single JSON row in SQLite is the live truth. On boot
the stored row wins if it exists. Values are clamped on save, so the tier ladder
can't be inverted and the cap can't be zeroed.

Voyager credentials (`LI_AT`, `LI_JSESSIONID`) and its `query_id` stay in
config/env — secrets and a fragile constant don't belong in a web form. The
dashboard toggle only decides whether to use them.

## How the pieces map to files

```
src/
  main.rs            wiring: config, DB, one crawl loop per source, release ticker, digest, server
  config.rs          config.toml + ENV secrets + deployment overrides
  settings.rs        live, user-editable configuration (persisted as JSON in SQLite)
  model.rs           RawPost, ApplyChannel, Tier, Candidate; unix-time helpers
  timeparse.rs       normalises source-reported post times; rejects implausible values
  db.rs              SQLite: schema, dedup/seen, candidates, budget, settings, IDF corpus
  pipeline.rs        ingest: classify → score → tier → draft-ahead → persist
  classify.rs        is-this-a-hiring-post filter (drops "open to work" posts)
  score.rs           structural signals + content signal; freshness-weighted priority()
  resume.rs          >>> tokenizer, IDF corpus, resume vector, similarity <<<
  draft.rs           TemplateDrafter (offline) + OllamaDrafter (local LLM); channel-shaped
  release.rs         >>> the tiered release engine <<<
  notify.rs          ntfy push, self-alert email, outbound application send, digest
  web.rs             axum dashboard: SSE live updates, radar view, settings, editable drafts
  sources/
    amazon/              India software development listings and qualifications
    ashby/               public postings and alternate offices
    greenhouse/          public boards and individual descriptions
    lever/               public employer postings
    workday/             paged listings and description recovery
    linkedin/guest/      public job listings
    linkedin/voyager/    authenticated content search
```

Flow: `crawl → dedup(URN) → classify → score → tier(drop if <floor) →
draft-ahead (strong+) → pool`. Then, on every tick and right after each crawl:
`expire → check budget → walk pool best-first under per-poster cap + adaptive
bar → fire → ntfy + email + dashboard SSE`.

On the **first** crawl of a source, everything it returns is ingested as
`backfilled`: scored and visible on the radar, but excluded from the release
pool, so history populates the board without firing a single notification. Only
new posts after that can fire. A successful empty first scan is recorded too,
so the first subsequent opening can generate an alert.

## Testing without hitting a live source

`RADAR_GREENHOUSE_BASE` overrides the board API host, so the whole pipeline can
be exercised against a fixture server. It logs a warning whenever it's set.

```bash
cargo test          # timeparse, salary detection, freshness decay, resume ranking
```

## GitHub Actions Deployment

This project includes comprehensive GitHub Actions workflows for automated CI/CD:

### Automated Workflows

- **CI/CD Pipeline** (`.github/workflows/ci-cd.yml`)
  - Builds and tests Rust code with clippy and formatting checks
  - Builds and pushes Docker images to GitHub Container Registry (GHCR)
  - Deploys React frontend to GitHub Pages
  - Creates GitHub releases on version tags
  - Runs on every push to main/develop, pull requests, and version tags

- **Maintenance** (`.github/workflows/maintenance.yml`)
  - Nightly builds to ensure code stays working
  - Security audits for dependencies
  - Dependency checks for outdated packages
  - Runs daily at 2 AM UTC

- **Automated Release** (`.github/workflows/release.yml`)
  - Manual workflow to create versioned releases
  - Creates semantic version tags (e.g., v1.2.3)
  - Generates GitHub releases with changelog

### Setting Up GitHub Pages

1. Go to your repository Settings → Pages
2. Set Source to "GitHub Actions"
3. The frontend will be automatically deployed on push to main

### Creating a Release

Run the "Automated Release" workflow manually with a version number:
- Navigate to Actions → Automated Release → Run workflow
- Enter version in semantic format (e.g., 1.2.3)
- This creates a Git tag and GitHub release

### Docker Images

Images are automatically built and pushed to GHCR:
```bash
docker pull ghcr.io/yourusername/hiring-radar:latest
docker pull ghcr.io/yourusername/hiring-radar:v1.2.3
```

### Required GitHub Settings

- Enable GitHub Actions in repository settings
- Enable GitHub Pages for frontend deployment
- Ensure repository has appropriate permissions for workflows

## Honest caveats

- **Finding 4 is still open**: a candidate is marked fired *before* dispatch, so
  if ntfy and SMTP both fail, a slot is burned and that post can never re-fire.
  Check `reviews/` for the current punch list.
- **LinkedIn Voyager is the fragile part.** The `query_id` and JSON shape change
  when LinkedIn ships. It's disabled by default; when you enable it, expect to
  grab a fresh `query_id` from DevTools and adjust `looks_like_post` in
  `linkedin_voyager.rs`. Authenticated scraping also carries real account-ban
  risk — use one dedicated account, keep polling gentle, keep the jitter on.
- **The guest endpoint returns formal listings**, not personal "we're hiring"
  posts, and its cards carry no description body — so they score on title and
  company alone. Voyager is what gets the people-posts.
- **Auto-send is email-only.** LinkedIn DMs are always drafted for you to send
  by hand; the dashboard gives you Copy draft + Open profile.
- A wrong Greenhouse board token is a silent 404, not an error. An empty radar
  and a misspelled token look identical.

## Reviews

`reviews/` is the project's punch list: one dated file per review pass, findings
struck off only when the fix is committed.
