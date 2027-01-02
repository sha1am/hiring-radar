import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react'
import { dismissVisible, getBootstrap, getRadar } from './api'
import { useEvents, useFilters, useView, type View } from './hooks'
import type { Bootstrap, Card as CardT, OutboxPage, RadarPage, Status } from './types'
import { Card, RadarRow } from './components/Card'
import { FilterBar } from './components/Filters'
import { SearchPanel, searchLabel } from './components/SearchPanel'
import { SettingsPanel } from './components/SettingsView'
import { StatusPanel } from './components/StatusPanel'
import { Empty, Heading, Skeleton } from './ui'

const LEVEL_DOT: Record<string, string> = {
  ok: 'bg-emerald-400',
  info: 'bg-sky-400',
  warn: 'bg-amber-400',
  error: 'bg-rose-400',
}

function Nav({ view, go, counts, level }: {
  view: View
  go: (v: View) => void
  counts: Partial<Record<View, number>>
  level: string
}) {
  const tabs: [View, string][] = [
    ['radar', 'Radar'], ['saved', 'Saved'], ['search', 'Search'], ['queue', 'Queue'], ['outbox', 'Outbox'],
  ]
  return (
    <header className="sticky top-0 z-10 mb-4 border-b border-slate-800 bg-slate-950/95 backdrop-blur">
      <div className="mx-auto max-w-4xl px-4">
        <div className="flex items-center gap-3 py-2 text-xs text-slate-400">
          <button onClick={() => go('radar')} className="mr-auto flex items-center gap-2 font-semibold tracking-tight text-slate-100 sm:text-sm">
            <svg aria-hidden viewBox="0 0 24 24" className="h-6 w-6 text-sky-400" fill="none" stroke="currentColor" strokeWidth="1.6">
              <circle cx="12" cy="12" r="10" opacity=".55" />
              <circle cx="12" cy="12" r="6" opacity=".7" />
              <path d="M12 12L20 4" strokeLinecap="round" />
              <circle cx="12" cy="12" r="1.4" fill="currentColor" />
              <circle cx="6.5" cy="14" r="1.2" fill="currentColor" className="text-emerald-300" />
            </svg>
            Hiring Radar
          </button>
          <button onClick={() => go('status')} aria-current={view === 'status' ? 'page' : undefined}
            className="flex items-center gap-1.5 py-2 hover:text-white aria-[current=page]:text-sky-300">
            <span className={`h-1.5 w-1.5 rounded-full ${LEVEL_DOT[level] ?? 'bg-slate-600'}`} />
            Status
          </button>
          <button onClick={() => go('settings')} aria-current={view === 'settings' ? 'page' : undefined}
            className="py-2 hover:text-white aria-[current=page]:text-sky-300">Settings</button>
          <form method="post" action="/logout">
            <button type="submit" className="py-2 hover:text-white">Sign out</button>
          </form>
        </div>
        <nav aria-label="Jobs" className="flex justify-between gap-1 sm:justify-start sm:gap-6">
          {tabs.map(([v, label]) => (
            <button key={v} onClick={() => go(v)} aria-current={view === v ? 'page' : undefined}
              className={`flex items-center justify-center gap-1 border-b-2 py-2.5 text-xs font-medium transition-colors sm:gap-2 sm:text-sm ${
                view === v ? 'border-sky-400 text-sky-200' : 'border-transparent text-slate-400 hover:text-slate-200'
              }`}>
              {label}
              {!!counts[v] && (
                <span className={`rounded-full bg-slate-800 px-1.5 text-[11px] tabular-nums text-slate-200 ${v === 'saved' ? '' : 'hidden sm:inline'}`}>
                  {counts[v]}
                </span>
              )}
            </button>
          ))}
        </nav>
      </div>
    </header>
  )
}

/// The one-line diagnosis, on every tab except Status itself.
///
/// An empty queue and a broken crawler look identical, and finding out which
/// one you have should not require navigating.
function Banner({ status, go }: { status: Status; go: (v: View) => void }) {
  if (status.level === 'ok') return null
  const tone =
    status.level === 'error'
      ? 'bg-rose-500/10 text-rose-200 ring-rose-500/20'
      : status.level === 'warn'
        ? 'bg-amber-500/10 text-amber-200 ring-amber-500/20'
        : 'bg-sky-500/10 text-sky-200 ring-sky-500/20'
  return (
    <button
      onClick={() => go('status')}
      className={`mb-5 flex w-full items-center gap-3 rounded-lg px-3 py-2.5 text-left text-xs leading-relaxed ring-1 ${tone}`}
    >
      <span className="line-clamp-2 flex-1">{status.message}</span>
      <span className="shrink-0 whitespace-nowrap opacity-60">Details →</span>
    </button>
  )
}

function QueueView({ queue, reload, canSend }: { queue: CardT[]; reload: () => void; canSend: boolean }) {
  return (
    <section className="space-y-3">
      <Heading>Waiting on you</Heading>
      {queue.length === 0 ? (
        <Empty title="Nothing is waiting.">
          Alerts land here when a posting clears the strong bar. Everything crawled is on the Radar,
          and everything worth applying to is in the Outbox.
        </Empty>
      ) : (
        <div className="space-y-2">
          {queue.map((c) => (
            <Card key={c.id} card={c} onChanged={reload} canSend={canSend} />
          ))}
        </div>
      )}
    </section>
  )
}

function SavedView({ saved, languages, onChanged, go }: {
  saved: CardT[]
  languages: string[]
  onChanged: () => void
  go: (v: View) => void
}) {
  return (
    <section className="space-y-4">
      <div>
        <h1 className="text-lg font-semibold tracking-tight text-slate-100">Saved jobs</h1>
        <p className="mt-1 text-sm leading-5 text-slate-400">
          Your picks across searches, newest saves first. Jobs leave this list when you mark them as applied,
          dismiss them or they reach seven days old.
        </p>
      </div>
      {saved.length ? (
        <ul className="space-y-3">
          {saved.map((c) => (
            <RadarRow key={c.id} card={c} languages={languages} found={false} onChanged={onChanged} />
          ))}
        </ul>
      ) : (
        <Empty title="No saved jobs yet">
          Select Save on a match to keep it here.{' '}
          <button className="text-sky-300 hover:underline" onClick={() => go('radar')}>Browse Radar →</button>
        </Empty>
      )}
    </section>
  )
}

function RadarView({
  search,
  band,
  editSearch,
  openStatus,
  radar,
  status,
  filters,
  updating,
  setFilters,
  onChanged,
}: {
  search: Bootstrap['search']
  band: Bootstrap['experience_band']
  editSearch: () => void
  openStatus: () => void
  radar: RadarPage
  status: Status
  filters: ReturnType<typeof useFilters>[0]
  updating: boolean
  setFilters: ReturnType<typeof useFilters>[1]
  onChanged: () => void
}) {
  const boards = status.sources.filter((s) => s.enabled)
  const last = Math.max(0, ...boards.map((s) => s.last_success ?? 0))
  const scanning = boards.filter((s) => s.running)
  const clock = (ts: number) => new Date(ts * 1000).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
  const label = (name: string) => name === 'linkedin_guest' ? 'LinkedIn Jobs'
    : name === 'linkedin_voyager' ? 'LinkedIn Posts' : name[0].toUpperCase() + name.slice(1)

  return (
    <section className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1">
        <h1 className="text-lg font-semibold tracking-tight text-slate-100">Job radar</h1>
        {boards.length > 0 && (
          <button onClick={openStatus} className="flex items-center gap-2 text-xs text-slate-400 hover:text-sky-300">
            <span className={`h-1.5 w-1.5 rounded-full ${scanning.length ? 'animate-pulse bg-sky-400' : last ? 'bg-emerald-400' : 'bg-amber-400'}`} />
            {scanning.length ? `Checking ${scanning.map((s) => label(s.name)).join(', ')}…`
              : last ? `Latest scan at ${clock(last)}` : 'Waiting for a board scan'}
          </button>
        )}
      </div>
      <button onClick={editSearch} className="flex max-w-full items-center gap-2 text-left text-xs text-slate-300 hover:text-sky-200">
        <span className="truncate">{searchLabel(search, band)}</span>
        <span className="shrink-0 text-sky-300">Edit search →</span>
      </button>
      {boards.filter((s) => s.rate_limited).map((s) => (
        <button key={s.name} onClick={openStatus} className="block text-xs text-amber-300/90 hover:underline">
          {label(s.name)} rate limited · {s.next_run ? `Retry at ${clock(s.next_run)}` : 'Waiting to retry'}
        </button>
      ))}
      <button className="block text-xs text-sky-300 hover:underline" onClick={openStatus}>
        Missing a job? Check coverage and filters →
      </button>
      <FilterBar
        filters={filters}
        updating={updating}
        languages={search.languages}
        counts={radar.language_counts}
        allLanguages={radar.all_languages}
        setFilters={setFilters}
        sources={radar.sources}
        statuses={radar.statuses}
        regions={radar.regions}
        verdicts={radar.verdicts}
        roles={radar.roles}
        levels={radar.levels}
        workModes={radar.work_modes}
        tags={radar.tags}
        shown={radar.items.length}
        total={radar.matching}
        weeklyTotal={radar.weekly_matching}
        breakdown={radar.breakdown}
        excludedExperience={radar.excluded_experience}
        editSearch={editSearch}
        dismissible={radar.items.filter((c) => !c.saved && !['applied', 'sent', 'dismissed'].includes(c.status)).map((c) => c.id)}
        onDismissAll={async (ids) => {
          const r = await dismissVisible(ids)
          onChanged()
          return r.dismissed
        }}
      />

      {updating ? <Skeleton rows={3} /> : radar.items.length === 0 ? (
        <Empty title={filters.outsideExperience ? "No excluded jobs in this window." : `No matches in the last ${filters.hours === 168 ? '7 days' : filters.hours === 72 ? '3 days' : filters.hours + 'h'}.`}>
          {filters.sde2 && (
            <button className="block w-full pb-2 text-sky-300 hover:underline" onClick={() => setFilters({ ...filters, sde2: false })}>
              Remove SDE-2 filter
            </button>
          )}
          {filters.time === 'posted' && radar.breakdown.discovered > 0 && (
            <button className="block w-full pb-2 text-sky-300 hover:underline" onClick={() => setFilters({ ...filters, time: 'found' })}>
              View jobs discovered in this window ({radar.breakdown.discovered})
            </button>
          )}
          {!filters.outsideExperience && radar.weekly_matching === 0 && (
            <div>
              {filters.hours < 168 && <p className="pb-2">No matches for these filters in the last 7 days.</p>}
              <button className="text-sky-300 hover:underline" onClick={editSearch}>Review search preferences</button>
            </div>
          )}
        </Empty>
      ) : (
        <>
          <ul className="space-y-3">
            {radar.items.map((c) => (
              <RadarRow key={c.id} card={c} languages={search.languages} found={filters.time === 'found'} onChanged={onChanged} />
            ))}
          </ul>
          {radar.items.length < radar.matching && (
            filters.limit < 1000 ?
              <button className="w-full rounded-lg border border-slate-700 py-3 text-sm text-sky-300 hover:bg-slate-900"
                onClick={() => setFilters({ ...filters, limit: Math.min(1000, filters.limit + 200) })}>
                Show more jobs
              </button>
              : <p className="text-center text-sm text-slate-400">Narrow the search to see matches beyond the first 1,000.</p>
          )}
        </>
      )}

      {/* The one output an ATS never gives a candidate. Every assessment
          records what a posting wanted that you don't have; across a few
          hundred of them that stops being "you were rejected" and becomes
          "this is the thing that keeps rejecting you". */}
      {!updating && radar.gaps.length > 0 && (
        <div className="rounded-lg bg-slate-900/30 p-3 ring-1 ring-slate-800/60">
          <p className="mb-2 text-[11px] font-medium uppercase tracking-[0.08em] text-slate-500">
            What this board keeps asking for
          </p>
          <div className="flex flex-wrap gap-1.5">
            {radar.gaps.map((g) => {
              const on = filters.tags.includes(g.value)
              return (
                <button
                  key={g.value}
                  onClick={() =>
                    setFilters({
                      ...filters,
                      // Clicking a gap shows the postings that want it — the
                      // natural next question after "what am I missing".
                      tags: on ? filters.tags.filter((t) => t !== g.value) : [...filters.tags, g.value],
                    })
                  }
                  aria-pressed={on}
                  className={`rounded-full px-2 py-0.5 text-xs transition-colors ${
                    on
                      ? 'bg-slate-200 text-slate-900'
                      : 'bg-slate-800/70 text-slate-400 hover:bg-slate-800 hover:text-slate-200'
                  }`}
                >
                  {g.label}
                  <span className={`ml-1 ${on ? 'text-slate-500' : 'text-slate-400'}`}>{g.count}</span>
                </button>
              )
            })}
          </div>
          <p className="mt-2 text-[11px] leading-relaxed text-slate-400">
            Counted across postings you haven’t acted on yet. Click one to see who wants it.
          </p>
        </div>
      )}

      {/* The facts sharpen as the model works through the backlog, so a board
          that quietly changes under you says why. */}
      {!updating && radar.pending_enrichment > 0 && (
        <p className="text-center text-xs text-slate-400">
          {radar.pending_enrichment} posting{radar.pending_enrichment === 1 ? '' : 's'} still being
          read — role, level and years will sharpen as that finishes.
        </p>
      )}
    </section>
  )
}

function OutboxView({
  outbox,
  canSend,
  reload,
  go,
}: {
  outbox: OutboxPage
  canSend: boolean
  reload: () => void
  go: (v: View) => void
}) {
  return (
    <section className="space-y-3">
      <Heading
        right={
          <button
            onClick={() => go('settings')}
            className="text-xs text-slate-500 hover:text-slate-300"
          >
            Bar at {outbox.min_score} →
          </button>
        }
      >
        Worth applying to
      </Heading>
      {/* Deliberately not the same list as the queue. That one holds only what
          fired a notification, and notifications are capped at a few an hour —
          a posting that scored 88 on a busy morning is no less worth applying
          to for having missed a slot. */}
      {outbox.items.length === 0 ? (
        <Empty title={`Nothing at or above ${outbox.min_score} yet.`}>
          Lower the bar in settings, or wait for the next crawl.
        </Empty>
      ) : (
        <div className="space-y-2">
          {outbox.items.map((c) => (
            <Card key={c.id} card={c} onChanged={reload} canSend={canSend} />
          ))}
        </div>
      )}
    </section>
  )
}

export default function App() {
  const [view, go] = useView()
  // Zero omits the query parameter so the server applies the saved window.
  const [filters, setFilters] = useFilters(0)
  const [loadedFilters, setLoadedFilters] = useState<typeof filters | null>(null)
  const [data, setData] = useState<Bootstrap | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [stale, setStale] = useState(false)

  // Filters, the counters, and the list must describe the same snapshot.
  // A slow response for an older window must never overwrite the current one.
  const pending = useRef<AbortController | null>(null)
  const loadedWindow = useRef('')
  const refreshQueued = useRef(false)
  const reload = useCallback(async (filterChange = false) => {
    // Let an in-flight response finish on a busy board. A burst of crawl
    // updates during a slow request needs only one more refresh.
    if (pending.current && !filterChange) {
      refreshQueued.current = true
      return
    }
    const key = `${filters.time}/${filters.hours}`
    const controller = new AbortController()
    pending.current = controller
    try {
      do {
        refreshQueued.current = false
        if (filterChange && loadedWindow.current === key) {
          const radar = await getRadar(filters, controller.signal)
          if (controller.signal.aborted) return
          setData((old) => old && { ...old, radar })
        } else {
          const snapshot = await getBootstrap(filters, controller.signal)
          if (controller.signal.aborted) return
          loadedWindow.current = key
          setData(snapshot)
        }
        setLoadedFilters(filters)
        setError(null)
        setStale(false)
        filterChange = false
      } while (refreshQueued.current)
    } catch (e) {
      if (controller.signal.aborted) return
      setError(e instanceof Error ? e.message : 'unreachable')
      setStale(true)
    } finally {
      if (pending.current === controller) pending.current = null
    }
  }, [filters])

  useEffect(() => {
    void reload(true)
    return () => pending.current?.abort()
  }, [reload])

  useEffect(() => {
    window.scrollTo(0, 0)
  }, [view])

  // Settings edits (including résumé changes) can re-score the entire board.
  const previousView = useRef(view)
  useEffect(() => {
    if (previousView.current === 'settings' && view !== 'settings') void reload()
    previousView.current = view
  }, [view, reload])

  // A background tab can miss events. Refresh as soon as it becomes visible.
  useEffect(() => {
    if (view === 'settings') return
    const refresh = () => { if (!document.hidden && !pending.current) void reload() }
    const timer = window.setInterval(refresh, 60000)
    document.addEventListener('visibilitychange', refresh)
    return () => {
      window.clearInterval(timer)
      document.removeEventListener('visibilitychange', refresh)
    }
  }, [view, reload])

  useEvents(() => {
    if (view !== 'settings' && !document.hidden) void reload()
  })

  const shell = (children: ReactNode, level = 'info', counts: Partial<Record<View, number>> = {}) => (
    <div className="min-h-screen">
      <Nav view={view} go={go} counts={counts} level={level} />
      <main className="mx-auto max-w-4xl px-4 pb-24">{children}</main>
    </div>
  )

  if (!data) {
    return shell(
      error ? (
        <Empty title="Can’t reach the radar.">
          {error}. <button className="text-sky-300 hover:underline" onClick={() => void reload()}>Try again</button>
        </Empty>
      ) : (
        <Skeleton rows={6} />
      ),
    )
  }

  const body =
    view === 'saved' ? (
      <SavedView saved={data.saved} languages={data.search.languages} onChanged={reload} go={go} />
    ) : view === 'search' ? (
      <SearchPanel onSaved={async () => {
        await reload()
        if (filters.language) setFilters({ ...filters, language: '' })
      }} go={go} />
    ) : view === 'settings' ? (
      <SettingsPanel />
    ) : view === 'status' ? (
      <StatusPanel status={data.status} filters={filters} owner={data.role === 'owner'}/>
    ) : view === 'outbox' ? (
      <OutboxView outbox={data.outbox} reload={reload} go={go} canSend={data.role === 'owner'} />
    ) : view === 'queue' ? (
      <QueueView queue={data.queue} reload={reload} canSend={data.role === 'owner'} />
    ) : (
      <RadarView
        search={data.search}
        band={data.experience_band}
        editSearch={() => go('search')}
        openStatus={() => go('status')}
        radar={data.radar}
        status={data.status}
        filters={filters.hours ? filters : { ...filters, hours: data.radar.window_hours }}
        updating={loadedFilters !== filters}
        setFilters={setFilters}
        onChanged={reload}
      />
    )

  return shell(
    <>
      {data.role === 'member' && (
        <p className="mb-4 rounded-lg bg-sky-400/5 px-3 py-2 text-xs leading-5 text-sky-200 ring-1 ring-sky-400/20">
          <strong>Shared dashboard.</strong> Changes to jobs, the résumé and settings apply to both accounts.
        </p>
      )}
      {stale && (
        <p className="mb-5 rounded-lg bg-rose-500/10 px-3 py-2.5 text-xs text-rose-200 ring-1 ring-rose-500/20">
          Can’t refresh Radar ({error}). <button onClick={() => void reload()} className="underline">Try again</button>
        </p>
      )}
      {view !== 'status' && view !== 'search' && view !== 'settings' && !(view === 'radar' && data.status.level === 'info') && (
        <Banner status={data.status} go={go} />
      )}
      {body}
    </>,
    data.status.level,
    { saved: data.saved.length, queue: data.queue.length, outbox: data.status.outbox_count },
  )
}
