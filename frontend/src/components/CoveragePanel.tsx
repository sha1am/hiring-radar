import { useEffect, useState } from 'react'
import { getCoverage, toQuery } from '../api'
import type { BoardCheck, Coverage, CoverageHealth, CoverageItem, Filters } from '../types'

const labels: Record<string, string> = {
  shown: 'On Radar',
  page: 'Beyond page limit',
  country: 'Location',
  language: 'Language',
  experience: 'Experience',
  window: 'Outside time window',
  precision: 'Posting time unavailable',
  minimum: 'Radar minimum score',
  score: 'Below scoring cutoff',
  filters: 'Other Radar filters',
  detail: 'Missing description',
  queued: 'Awaiting delivery',
  title: 'Title screen',
  skipped: 'Unavailable details',
  status: 'Dismissal filter',
  discipline: 'Different field',
  hiring: 'Not a hiring post',
  unknown: 'Earlier decision unknown',
  unconfirmed: 'Receipt unconfirmed',
  removed: 'Removed from Radar',
  failed: 'Processing failed',
}
const origins: Record<string, string> = {
  both: 'Both crawlers',
  cloud: 'Cloudflare only',
  render: 'Render only',
  sample: 'Extra page only',
  unknown: 'Origin unknown',
}
const preview: Record<string, string> = {
  country: 'Ignore country',
  language: 'Ignore language',
  experience: 'Reverse experience filter',
  window: 'Expand to seven days',
  precision: 'Use discovery time',
  minimum: 'Remove minimum score',
}
const why: Record<string, string> = {
  detail:
    'The listing was found, but the description is missing. A language mentioned only in the description can be missed.',
  title:
    'Cloudflare saw this title and skipped it before requesting the description. No scoring decision is recorded.',
  queued: 'The collector has the job. It is waiting for Render to accept it.',
  skipped:
    'The collector could not use the details. The vacancy may have closed or the response was incomplete.',
  unconfirmed:
    'The batch was acknowledged, but we have no matching processing record. The job may be invalid, disabled or missing after a restart.',
  unknown: 'This ID was seen earlier. Its original scoring decision was not recorded.',
  page: 'This job matches. Use Show more on Radar or narrow the search to see it.',
  country:
    'The job did not match a selected country or location rule. Check the location and any remote restrictions.',
  language:
    'The job did not match the selected languages or stack requirements. Check the detected skills below.',
  experience: 'The experience filter excluded this job. Check its stated years and seniority.',
  filters:
    'A temporary Radar filter excluded this job. Check the keyword, language, SDE-2 and advanced filters.',
  precision: 'The source did not supply a precise posting time for this window. Try Discovered.',
  window: 'The job falls outside the selected time window.',
  score: 'The job reached scoring but fell below the cutoff in effect when it arrived.',
  minimum: 'The job was saved, but its score falls below your temporary Radar minimum.',
  failed: 'The service encountered an error while processing the job.',
  discipline: 'The job title was classified outside engineering before scoring.',
  status: 'The current view and the dismissal status of the job differ.',
  shown: 'This job is included on the current Radar page.',
}
const field =
  'min-w-0 rounded-md border border-slate-700 bg-slate-950 px-2.5 py-2 text-xs text-slate-200 focus:border-sky-400 focus:outline-none'
const link = 'text-sky-300 hover:underline disabled:text-slate-500 disabled:no-underline'
const num = (n: number) => n.toLocaleString()
function when(t: number | null, at: number) {
  if (!t) return '—'
  const d = Math.max(0, at - t)
  return d < 60
    ? 'just now'
    : d < 3600
      ? Math.floor(d / 60) + 'm ago'
      : d < 86400
        ? Math.floor(d / 3600) + 'h ago'
        : Math.floor(d / 86400) + 'd ago'
}
function stamp(t: number | null, dateOnly = false) {
  if (!t) return 'Unknown'
  return new Date(t * 1000).toLocaleString(undefined, {
    month: 'short',
    day: 'numeric',
    ...(dateOnly ? { timeZone: 'UTC' } : { hour: 'numeric', minute: '2-digit' }),
  })
}

function CollectorHealth({ health: h, at }: { health: CoverageHealth; at: number }) {
  const [filter, setFilter] = useState('')
  const late = (b: BoardCheck) => !!b.success && h.at - b.success > 120 * b.every + 45
  const priority = (b: BoardCheck) => (b.issue ? 3 : late(b) ? 2 : !b.success ? 1 : 0)
  const boards = h.boards
    .filter((b) => (b.board + ' ' + b.source).toLowerCase().includes(filter.toLowerCase()))
    .sort((a, b) => priority(b) - priority(a) || a.board.localeCompare(b.board))
  const stale = at - h.at > 600
  const issues = h.boards.filter((b) => b.issue || late(b)).length
  const delayed = h.oldest && at - h.oldest > 300
  return (
    <details className="rounded-xl border border-slate-800 bg-slate-900/40 text-xs text-slate-400">
      <summary className="cursor-pointer px-4 py-3 leading-6">
        <span className="font-medium text-slate-200">
          Cloudflare · {h.boards.length} {h.boards.length === 1 ? 'board' : 'boards'}
        </span>
        <span className={stale ? 'text-rose-300' : issues ? 'text-amber-300' : 'text-emerald-300'}>
          {' · '}
          {stale
            ? 'Report overdue'
            : issues
              ? issues + (issues === 1 ? ' needs' : ' need') + ' attention'
              : 'No recent errors'}
        </span>
        <span className="ml-2 inline-block">
          Updated {when(h.at, at)} · {h.waiting} pending
        </span>
      </summary>
      <div className="space-y-3 border-t border-slate-800 p-4">
        <p>
          Last batch accepted {when(h.last_delivery, at)} · {h.boards.filter((b) => b.issue === 429).length}{' '}
          rate limited
          {' · '}
          {h.samples} extra pages checked since tracking began
        </p>
        {h.oldest && (
          <p className={delayed ? 'text-amber-300' : ''}>
            Oldest ready job queued {when(h.oldest, at)} · Last delivery status{' '}
            {h.delivery_status || 'pending'}
          </p>
        )}
        <input
          type="search"
          aria-label="Find board"
          placeholder="Find a board or source"
          className={field + ' w-full'}
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
        />
        <div className="max-h-72 overflow-auto">
          <table className="w-full text-left text-xs tabular-nums">
            <thead className="sticky top-0 bg-slate-900 text-slate-300">
              <tr>
                {['Board', 'Checks', 'Last success', 'Last failure', 'Status / next retry', 'Pending'].map(
                  (t) => (
                    <th className="whitespace-nowrap px-2 py-2 font-medium" key={t}>
                      {t}
                    </th>
                  ),
                )}
              </tr>
            </thead>
            <tbody>
              {boards.map((b) => (
                <tr key={b.source + b.board} className="border-t border-slate-800">
                  <td className="max-w-64 break-words p-2 text-slate-200">
                    {b.board}
                    <div className="text-slate-400">
                      {b.source} · ~{b.every}m
                    </div>
                  </td>
                  <td className="px-2">{num(b.attempts)}</td>
                  <td className="whitespace-nowrap px-2" title={stamp(b.success)}>
                    {when(b.success, at)}
                  </td>
                  <td className="whitespace-nowrap px-2" title={stamp(b.failed)}>
                    {when(b.failed, at)}
                  </td>
                  <td className={'px-2 ' + (b.issue || late(b) ? 'text-amber-300' : '')}>
                    {b.issue ? (
                      <>
                        {b.issue < 0 ? 'Fetch error' : 'HTTP ' + b.issue}
                        <div className="whitespace-nowrap">
                          {b.retry > at ? 'After ' + stamp(b.retry) : 'Retry due'}
                        </div>
                      </>
                    ) : late(b) ? (
                      'Overdue'
                    ) : b.success ? (
                      'OK'
                    ) : (
                      'Waiting'
                    )}
                  </td>
                  <td className="px-2">{b.pending}</td>
                </tr>
              ))}
            </tbody>
          </table>
          {!boards.length && <p className="py-3">No board matches this search.</p>}
        </div>
        <p>
          Checks count listing requests. An overdue board missed two intervals. Rate limits can pause checks
          and descriptions.
        </p>
      </div>
    </details>
  )
}

function Listing({ item: j }: { item: CoverageItem }) {
  const years =
    j.years_min != null
      ? j.years_min + (j.years_max == null ? '+' : '–' + j.years_max) + ' years'
      : j.years_max != null
        ? 'Up to ' + j.years_max + ' years'
        : ''
  const langs = (j.tags || '').split(',').filter(Boolean).slice(0, 6).join(' · ')
  const exact = !['workday', 'amazon', 'linkedin_guest'].includes(j.source)
  return (
    <article className="space-y-1.5 border-t border-slate-800 py-3 text-xs leading-5 text-slate-400">
      <div className="flex flex-wrap items-center justify-between gap-1">
        <span className="font-medium text-slate-300">
          {j.company} · {j.source}
        </span>
        <span className={j.reason === 'shown' ? 'text-emerald-300' : 'text-amber-200'}>
          {labels[j.reason] || j.reason}
        </span>
      </div>
      <h4 className="break-words text-sm font-medium text-slate-100">
        {j.url.startsWith('https://') ? (
          <a href={j.url} target="_blank" rel="noreferrer" className="hover:text-sky-300 hover:underline">
            {j.title} ↗
          </a>
        ) : (
          j.title
        )}
      </h4>
      <p className="break-words">
        {[
          j.location,
          years,
          j.score != null
            ? 'Score ' + Number(j.score.toFixed(1)) + (j.floor != null ? ' / cutoff ' + j.floor : '')
            : '',
          langs,
        ]
          .filter(Boolean)
          .join(' · ')}
      </p>
      <p>
        {j.source === 'lever' ? 'Created' : 'Posted'} {stamp(j.posted, !exact)} · Discovered{' '}
        {stamp(j.first_at)}
      </p>
      <details>
        <summary className="cursor-pointer text-sky-300">Trace this job</summary>
        <dl className="mt-2 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 rounded-md bg-slate-950/70 p-3">
          {Object.entries({
            Requisition: j.external || 'Unavailable',
            Cloudflare: j.cloud_at ? stamp(j.cloud_at) : 'No first-page record',
            Render: j.render_at ? stamp(j.render_at) : 'No direct scan record',
            'Extra page': j.sample_at ? stamp(j.sample_at) : 'No sample record',
            Processing: j.received ? stamp(j.received) : 'No confirmed receipt',
            'Repeated ID': j.duplicate ? 'Yes' : 'No repeat recorded',
            Alert: j.alerted ? 'Delivered' : 'No delivery recorded',
          }).map(([key, value]) => (
            <div className="contents" key={key}>
              <dt>{key}</dt>
              <dd className="break-all text-slate-300">{value}</dd>
            </div>
          ))}
        </dl>
      </details>
    </article>
  )
}

const initial = { lookup: '', employer: '', origin: '', reason: '', only: false, offset: 0 }
export function CoveragePanel({ filters, owner }: { filters: Filters; owner: boolean }) {
  const [selection, set] = useState(initial)
  const [draft, setDraft] = useState('')
  const [data, setData] = useState<Coverage | null>(null)
  const [error, setError] = useState(false)
  const [busy, setBusy] = useState(false)
  const [refresh, update] = useState(0)
  const { lookup, employer, origin, reason, only, offset } = selection
  const query = new URLSearchParams(toQuery(filters))
  for (const [k, v] of Object.entries(selection)) if (v) query.set(k, v === true ? '1' : String(v))
  const params = query.toString()
  useEffect(() => {
    const controller = new AbortController()
    async function load() {
      setBusy(true)
      try {
        const result = await getCoverage(params, !!lookup, controller.signal)
        if (!controller.signal.aborted) {
          setData(result)
          setError(false)
        }
      } catch {
        if (!controller.signal.aborted) setError(true)
      } finally {
        if (!controller.signal.aborted) setBusy(false)
      }
    }
    void load()
    const timer = window.setInterval(() => {
      if (!document.hidden) void load()
    }, 60000)
    return () => {
      controller.abort()
      window.clearInterval(timer)
    }
  }, [params, lookup, refresh])
  const reset = () => {
    setDraft('')
    set(initial)
  }
  const pick = (reason: string) => set({ ...selection, reason, only: false, offset: 0 })
  const c = data?.counts
  return (
    <section className="space-y-3 text-xs text-slate-400" aria-label="Job coverage">
      <div className="flex items-center justify-between">
        <h2 className="text-lg font-semibold tracking-tight text-slate-100">Job coverage</h2>
        <button className={link} disabled={busy} onClick={() => update((v) => v + 1)}>
          {busy ? 'Updating…' : 'Refresh'}
        </button>
      </div>
      {data?.health ? (
        <CollectorHealth health={data.health} at={data.at} />
      ) : data ? (
        <p>Waiting for the first Cloudflare report. Local results are available below.</p>
      ) : null}
      {owner && (
        <form
          className="flex gap-2"
          onSubmit={(e) => {
            e.preventDefault()
            set({ ...initial, lookup: draft.trim() })
          }}
        >
          <input
            type="search"
            aria-label="Job URL or requisition ID"
            required
            maxLength={1500}
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            className={field + ' flex-1'}
            placeholder="Paste a job URL or requisition ID"
          />
          <button
            className="rounded-md bg-sky-300 px-3 py-2 font-semibold text-slate-950 hover:bg-sky-200"
            disabled={!draft.trim()}
          >
            Find job
          </button>
          {lookup && (
            <button type="button" className={link} onClick={reset}>
              Clear
            </button>
          )}
        </form>
      )}
      {error ? (
        <p role="alert" className="text-rose-300">
          Couldn’t load coverage.{' '}
          <button className={link} onClick={() => update((v) => v + 1)}>
            Try again
          </button>
        </p>
      ) : data && c ? (
        <div aria-busy={busy} className={'space-y-3 ' + (busy ? 'opacity-60' : '')}>
          {lookup && <p className="break-all text-slate-300">Seven-day history for “{lookup}”</p>}
          {lookup && data.total === 1 && data.examples.length === 1 && (
            <div role="status" className="rounded-xl border border-sky-900 bg-sky-950/25 px-4 pt-3">
              <p className="pb-3 leading-5 text-sky-200">
                {why[data.examples[0].reason] || labels[data.examples[0].reason]}
              </p>
              <Listing item={data.examples[0]} />
            </div>
          )}
          {lookup && !Object.keys(data.companies).length ? (
            <div
              role="status"
              className="space-y-2 rounded-xl border border-dashed border-slate-700 p-5 leading-5"
            >
              <p className="text-sm font-medium text-slate-200">No observation in the last seven days</p>
              <p>
                There’s no recorded scoring decision. The source may have been paused, the listing may be
                older, or it may have been outside the pages checked. Try the employer’s requisition ID if you
                used a redirect link.
              </p>
            </div>
          ) : (
            <>
              <div className="grid grid-cols-2 gap-2">
                <select
                  aria-label="Employer"
                  className={field}
                  value={employer}
                  onChange={(e) => set({ ...initial, lookup, employer: e.target.value })}
                >
                  <option value="">All employers</option>
                  {Object.entries(data.companies).map(([k, n]) => (
                    <option key={k} value={k}>
                      {k} ({num(n)})
                    </option>
                  ))}
                </select>
                <select
                  aria-label="Discovery source"
                  className={field}
                  value={origin}
                  onChange={(e) => set({ ...initial, lookup, employer, origin: e.target.value })}
                >
                  <option value="">All discovery paths</option>
                  {Object.entries(origins).map(([k, label]) => (
                    <option key={k} value={k}>
                      {label} ({num(data.origins[k] || 0)})
                    </option>
                  ))}
                </select>
              </div>
              <div className="overflow-hidden rounded-xl border border-slate-800 bg-slate-900/40">
                <dl className="grid grid-cols-3 gap-px bg-slate-800 sm:grid-cols-6">
                  {(
                    [
                      ['listed', 'Observed'],
                      ['received', 'Received'],
                      ['stored', 'Stored'],
                      ['eligible', 'Saved search'],
                      ['matched', 'Radar matches'],
                      ['shown', 'On page'],
                    ] as const
                  ).map(([key, label]) => (
                    <div key={key} className="bg-slate-900 px-2 py-3 text-center">
                      <dt className="text-[11px]">{label}</dt>
                      <dd
                        className={
                          'mt-1 text-xl font-semibold tabular-nums ' +
                          (key === 'shown' ? 'text-sky-300' : 'text-slate-100')
                        }
                      >
                        {num(c[key])}
                      </dd>
                    </div>
                  ))}
                </dl>
                <div className="space-y-1 px-3 py-2 leading-5">
                  <p>
                    Unique openings over seven days · {num(c.duplicates)} repeated IDs · {num(c.alerted)}{' '}
                    alerts delivered
                  </p>
                  <p>
                    Radar uses your current filters and {data.found ? 'discovery' : 'posting'} window of{' '}
                    {data.window}h. Each job has one primary result below.
                  </p>
                  {c.sampled > 0 && (
                    <p>
                      Extra pages found {c.sampled} {c.sampled === 1 ? 'job' : 'jobs'}, including{' '}
                      {c.sample_only} unseen on the main scans.
                    </p>
                  )}
                  <details>
                    <summary className="cursor-pointer text-sky-300">How to read these counts</summary>
                    <p className="mt-2">
                      Observed counts recent listings recorded by either crawler. Received counts jobs that
                      reached processing, and Stored counts jobs retained after scoring. Saved search applies
                      your country, language and experience settings.
                    </p>
                    <p className="mt-1">
                      Radar matches include your current view and temporary filters. On page includes the
                      display limit. Repeated IDs and alerts overlap these counts. Off-page samples cover
                      selected boards, so jobs absent from both crawlers can still be missing.
                    </p>
                  </details>
                </div>
              </div>
              <div className="grid gap-4 sm:grid-cols-[14rem_minmax(0,1fr)]">
                <div>
                  <h3 className="mb-2 font-medium text-slate-300">Where jobs ended up</h3>
                  <div className="flex flex-wrap gap-1 sm:block sm:space-y-1">
                    {[
                      ['', c.listed] as [string, number],
                      ...Object.entries(data.reasons).sort((a, b) => b[1] - a[1]),
                    ].map(([key, n]) => (
                      <button
                        key={key}
                        onClick={() => pick(key)}
                        aria-pressed={key === reason}
                        className="relative flex items-center justify-between gap-2 overflow-hidden rounded-md px-2.5 py-2 text-left text-slate-300 hover:bg-slate-800 aria-pressed:bg-sky-400/15 aria-pressed:text-sky-200 sm:w-full"
                      >
                        <span>{key ? labels[key] || key : 'All outcomes'}</span>
                        <span className="font-medium tabular-nums">{num(n)}</span>
                        {key && (
                          <span
                            aria-hidden
                            className="absolute bottom-0 left-0 hidden h-0.5 bg-sky-400/50 sm:block"
                            style={{ width: (100 * n) / Math.max(1, c.listed) + '%' }}
                          />
                        )}
                      </button>
                    ))}
                  </div>
                </div>
                <div className="min-w-0">
                  <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
                    <h3 className="font-medium text-slate-300">
                      {labels[reason] || 'All outcomes'} · {num(data.total)}
                    </h3>
                    {(reason || origin || employer) && (
                      <button className={link} onClick={() => set({ ...initial, lookup })}>
                        Reset view
                      </button>
                    )}
                  </div>
                  {preview[reason] && (
                    <label className="mb-3 flex items-start gap-2 rounded-lg bg-slate-900 p-2.5 leading-5 text-slate-300">
                      <input
                        className="mt-1"
                        type="checkbox"
                        checked={only}
                        onChange={(e) => set({ ...selection, only: e.target.checked, offset: 0 })}
                      />
                      <span>
                        {preview[reason]} for this preview. Show only jobs that would match. Saved settings
                        and alerts stay unchanged.
                      </span>
                    </label>
                  )}
                  {!data.total && <p className="py-5 text-center">No jobs in this view.</p>}
                  {reason && why[reason] && !lookup && <p className="mb-3 leading-5">{why[reason]}</p>}
                  {(!lookup || data.total !== 1) &&
                    data.examples.map((j, i) => (
                      <Listing key={[j.source, j.external, j.url, i].join('|')} item={j} />
                    ))}
                  {(offset > 0 || data.total > 10) && (
                    <div className="flex items-center justify-between border-t border-slate-800 py-3">
                      <button
                        className={link}
                        disabled={!offset}
                        onClick={() => set({ ...selection, offset: Math.max(0, offset - 10) })}
                      >
                        ← Previous
                      </button>
                      <span>
                        {offset + 1}–{offset + data.examples.length} of {num(data.total)}
                      </span>
                      <button
                        className={link}
                        disabled={offset + 10 >= data.total}
                        onClick={() => set({ ...selection, offset: offset + 10 })}
                      >
                        Next →
                      </button>
                    </div>
                  )}
                </div>
              </div>
            </>
          )}
        </div>
      ) : (
        <p>Reading job history…</p>
      )}
    </section>
  )
}
