# Catching the right jobs early

**Goal** — Make a relevant India role easy to find and apply to within minutes
of its first public appearance, including when the laptop is off and Render
has to wake up. Preserve the existing Google access rules and seven-day cutoff.
Keep email and automatic application submission out of this work.

Start with the independent collector and measure where jobs are lost. Use
that evidence to decide which employers need faster polls, deeper searches or
better matching. The targets below are proposed acceptance criteria. A full
week of measurements is still needed.

## Current coverage

The [scheduler](../collector/boards.mjs) spreads 105 configured targets over
15-second batches. A full day simulated from tick zero schedules 5,760 alarms
and 33,432 listing requests, with at most seven boards in one batch. Detail
requests, delivery retries and Render's own scans are additional work.

| Feed | Boards | Target interval | Main gap to check |
| --- | ---: | ---: | --- |
| Greenhouse | 31 | 3 min | Description fetches after the listing arrives |
| Lever | 4 | 3 min | Creation time can precede publication |
| Oracle India | 1 | 4 min | Exact posting time waits for the detail page |
| Ashby | 16 | 5 min | Large responses and secondary office locations |
| SmartRecruiters | 10 | 5 min | Public, active descriptions and page boundaries |
| Workday | 42 | 7 min | First page only, employer-specific India filters |
| Amazon India | 1 | 10 min | First 50 listings and date-only timestamps |

Render continues deeper scans and LinkedIn guest search. A queued listing can
wake Render. Matching and phone alerts still depend on Render resuming. A
successful delivery only confirms that the receiver processed the batch.
Some rows can be duplicates, disabled, invalid or outside the search.

## 1. Make failures visible and recoverable

**First release.** Put collector freshness beside the existing source status.

- Record each board's last successful check, last failure, next retry and
  description backlog. Show the last successful delivery and oldest waiting
  listing. Distinguish “no new jobs” from “no successful checks.” Keep these
  details behind Google sign-in. Use only aggregate health data externally.
- Flag a board after two missed intervals. Flag an unacknowledged ready
  listing after five minutes. Track time spent rate-limited separately.
  Test the missing-alarm recovery without visiting the health endpoint.
- The [receiver](../src/sources/collector.rs) acknowledges ingestion before the
  next [database snapshot](../src/storage.rs). A restart in between can lose
  a match. Retain replayable batches until a checkpoint covers them, then
  clear the payload. Respect the seven-day expiry even during an outage.
- Gate changes to the deployment branch with the Rust, Worker and local
  handoff tests below. Check that the deployed Worker and Render receiver
  still agree after a board list change or credential rotation.

**Acceptance test.** Simulate 30 minutes of receiver failure, retry a delivery,
then restart between ingestion and checkpoint. Every eligible fixture returns
once, keeps its earliest discovery and retains any existing application state.
No repeat alerts. Use a disposable database for the outage test.

## 2. Answer “missing or filtered?” for each employer

**First week.** Extend [Status](../frontend/src/components/StatusPanel.tsx)
and the existing [Radar counts](../src/db.rs) to cover the full pipeline.

- Count unique openings at each stage. Track listed, description pending,
  received, deduplicated, eligible, shown and alerted. Keep scan attempts
  separate from unique jobs. Use one primary exclusion reason per job and
  expose examples for country, stack, experience, age and score.
- Compare the collector's first page with Render's deeper scan by employer
  and requisition ID. Check a rotating sample of original careers pages for
  openings missed by both. Record when a sampled job was first observed.
  Show the sample size alongside coverage estimates.
- Add an owner-only lookup by job URL or requisition ID. Return the latest
  known stage, why a job was excluded, or “never observed.” Offer a temporary
  view that relaxes just that filter without changing alerts.

**Acceptance test.** A fixture containing an old post, duplicate, out-of-country
role, missing description, incorrect language, experience mismatch and valid
role reconciles exactly. A repeat scan does not inflate the counts.

## 3. Spend the polling budget where it helps

**After collecting a baseline.** Rank employers by unique relevant openings,
misses on deeper pages, delay, rate limits and requests per match.

- Try 1–2 minute polls for a small set of productive boards that permit them.
  Prefer conditional requests and lower the frequency of repeatedly quiet
  boards. Respect Retry-After and avoid duplicate fast scans on both hosts.
- For high-volume Workday and Amazon boards, fetch another page when the
  current page has no overlap with the last successful crawl. Keep a bounded
  page budget and periodic deeper checks for out-of-order results.
- Prioritize fresh India roles with SDE II, systems, embedded or backend
  titles. Fetch descriptions for generic titles too. Rotate employers so
  one large backlog cannot consume every detail request.
- Review daily Worker requests, Durable Object duration, SQLite rows read
  and written, storage, and Render bandwidth. Keep headroom under the
  [Cloudflare free limits](https://developers.cloudflare.com/durable-objects/platform/pricing/).
  Reduce low-yield work first when usage approaches 80% of a limit.

**Targets.** Across seven days, find at least 95% of eligible jobs in the
independently checked sample. For priority sources with precise timestamps,
aim for 90% of fresh eligible jobs visible within five minutes of publication.
Report the slowest 5% and known outages separately. Include misses in coverage.
Use discovery-to-display delay for date-only and undated boards. Never
substitute discovery time for publication time.

## 4. Improve the shortlist and the time to apply

**After coverage is measurable.** Evaluate the [scorer](../src/ats.rs) with
a private, labeled sample of at least 50 roles. Include borderline results
and jobs previously excluded. Keep a separate set for checking changes.

- Test India, C or C++, Go or Golang, and Rust. Include generic software
  engineer titles with 2–4 years, SDE-2 aliases and 4+ minimums. Preserve
  the 3.5-year example with a two-year margin. Include false positives such
  as C# alone, “go to market,” and tools listed only as optional.
- Show the strongest résumé evidence and the most important unmet
  requirement. Give employment and project evidence more weight than a
  keyword in a skills list. Keep search preferences separate from evidence.
- Group duplicate postings by employer and requisition ID or canonical
  application link. Keep distinct requisitions separate. Prefer the original
  employer link and preserve the earliest sighting.
- Give the newest strong matches a compact mobile view with **Apply**,
  **Save** and **Dismiss**. Keep first-hour phone alerts opt-in. Explain
  whether a push was skipped due to its age, timestamp precision or alert cap.

**Targets.** At least 8 of the top 10 results are worth opening on the held-out
sample. Track eligible matches lost as well as irrelevant matches added.
When Render is awake, aim for 95% of discoveries to be visible within one
minute. Measure cold-start delay separately. Test a single tap to the correct
employer application on mobile, including duplicate and expired links.

## Verification before release

Run these commands from the repository root with Node supporting `node:sqlite`.
The Python checks use local fixtures and disposable databases.

```sh
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings -A dead_code
cargo build --locked
node --test collector/engine.test.mjs
python3 scripts/check-collector.py
python3 scripts/check-crawl.py
python3 scripts/check-fresh-alerts.py
npm --prefix frontend run build
```

For each deployment, verify that the alarm advances without browser activity,
the queue drains, the app passes readiness and anonymous requests to the inbox
and dashboard API fail. Keep the existing Render crawler available during
the rollout. Compare a full week before retiring overlapping polls.
