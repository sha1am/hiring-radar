import { useEffect, useState } from 'react'
import type { Facet, Filters as F, RadarPage, SortKey } from '../types'
import { emptyFilters } from '../types'
import { useDebounced } from '../hooks'
import { Segmented, inputClass, languageLabel } from '../ui'

/// Two questions that want opposite orderings. "What just landed" is a feed you
/// read newest-first and stop when you recognise something; "what is worth my
/// afternoon" is a ranking, where the best match from six hours ago beats a
/// fresh mediocre one.
const SORTS: [SortKey, string, string][] = [
  ['newest', 'Newest', 'Newest first'],
  ['score', 'Best fit', 'Highest match score first'],
  ['oldest', 'Oldest', 'Oldest first — for working back through a backlog'],
]

const TIMELINES: [F['time'], string, string][] = [
  ['posted', 'Posted', 'Use the posting date supplied by the source'],
  ['found', 'Discovered', 'Use the time Hiring Radar first found the listing'],
]

const WINDOWS: [number, string, string][] = [
  [1, '1h', 'Last hour'],
  [6, '6h', 'Last 6 hours'],
  [24, '24h', 'Last day'],
  [72, '3d', 'Last 3 days'],
  [168, '7d', 'Last week'],
]

/// The stored keys are terse; these are what a person reads.
/// The verdict keys are terse; these say what they mean.
const VERDICT_LABEL: Record<string, string> = {
  apply: 'Strong fit',
  stretch: 'Stretch',
  reach: 'Reach',
  skip: 'Skip',
}

const REGION_LABEL: Record<string, string> = {
  india: 'India',
  gulf: 'Gulf',
  sea: 'SE Asia',
  apac: 'APAC',
  europe: 'Europe',
  americas: 'Americas',
  other: 'Elsewhere',
}

/// How many separate things the board is currently narrowed by.
///
/// This number is what makes folding the panel safe. A hidden filter you have
/// forgotten about is how you end up staring at an almost-empty board and
/// concluding nobody is hiring.
export function activeCount(f: F): number {
  return (
    (f.q ? 1 : 0) +
    (f.source ? 1 : 0) +
    (f.status ? 1 : 0) +
    (f.tier ? 1 : 0) +
    (f.min ? 1 : 0) +
    (f.yrsHave ? 1 : 0) +
    f.regions.length +
    f.verdicts.length +
    f.roles.length +
    f.levels.length +
    f.modes.length +
    f.tags.length
  )
}

function ChipRow({
  label,
  facets,
  selected,
  onChange,
  labelFor,
  max = 14,
}: {
  label: string
  facets: Facet[]
  selected: string[]
  onChange: (v: string[]) => void
  labelFor?: Record<string, string>
  max?: number
}) {
  if (facets.length === 0) return null
  const toggle = (v: string) =>
    onChange(selected.includes(v) ? selected.filter((x) => x !== v) : [...selected, v])

  return (
    <div className="grid grid-cols-[3.5rem_1fr] items-start gap-2">
      <span className="pt-1 text-right text-[10px] uppercase tracking-[0.08em] text-slate-400">
        {label}
      </span>
      <div className="flex flex-wrap gap-1">
        {facets.slice(0, max).map((f) => {
          const on = selected.includes(f.value)
          return (
            <button
              key={f.value}
              onClick={() => toggle(f.value)}
              aria-pressed={on}
              className={`rounded-full px-2 py-0.5 text-xs transition-colors ${
                on
                  ? 'bg-slate-200 text-slate-900'
                  : 'bg-slate-800/70 text-slate-400 hover:bg-slate-800 hover:text-slate-200'
              }`}
            >
              {labelFor?.[f.value] ?? f.label}
              {f.count !== null && (
                <span className={`ml-1 ${on ? 'text-slate-500' : 'text-slate-400'}`}>{f.count}</span>
              )}
            </button>
          )
        })}
      </div>
    </div>
  )
}

function MatchCounts({ counts, total, dismissed, editSearch, outside }: {
  counts: RadarPage['breakdown']
  total: number
  dismissed: boolean
  outside: boolean
  editSearch: () => void
}) {
  const stages: [string, number][] = [
    [dismissed ? 'Dismissed in the 7-day list' : 'Retained over 7 days, excluding dismissed jobs', counts.retained],
    ['After country selection', counts.in_country],
    ['After language selection', counts.in_language],
    ['In this time window', counts.in_window],
    ['After other Radar filters', counts.before_experience],
    [outside ? 'Outside your saved experience range' : 'After experience filter', total],
  ]
  return (
    <details className="text-xs text-slate-400">
      <summary className="cursor-pointer select-none hover:text-sky-200">
        <span className="font-medium text-sky-300">How filters affect results</span>
        {counts.nearby > 0 && <span> · {counts.nearby} extra {counts.nearby === 1 ? 'match' : 'matches'} with ±2 years</span>}

      </summary>
      <div className="mt-2 rounded-lg border border-slate-800 bg-slate-900/50 p-3">
        <div className="mb-2 flex items-center justify-between gap-2 text-[11px] uppercase tracking-wide">
          <span>Filter</span><span>Jobs left</span>
        </div>
        <dl className="space-y-1.5">
          {stages.map(([label, left], i) => {
            const removed = i ? stages[i - 1][1] - left : 0
            return (
              <div key={label} className="flex items-baseline justify-between gap-2 last:border-t last:border-slate-700 last:pt-2 last:font-semibold last:text-sky-200">
                <dt>{label}</dt>
                <dd className="flex shrink-0 gap-2 tabular-nums">
                  {removed > 0 && <span className="text-slate-400">−{removed}</span>}
                  <span className="min-w-10 text-right text-slate-100">{left}</span>
                </dd>
              </div>
            )
          })}
        </dl>
        <p className="mt-3 leading-5">Counts start with jobs saved by the crawler. Each row applies one more filter.</p>
        <button onClick={editSearch} className="mt-1 text-sky-300 hover:underline">Review search →</button>
      </div>
    </details>
  )
}

/// The filter bar.
///
/// One line stays visible — window, search, ordering — and everything else
/// folds behind a toggle. There are eleven ways to narrow this board, and
/// having all eleven on screen meant the list you came to read started halfway
/// down the page.
///
/// Selections within a group OR together; groups AND with each other. "Backend
/// or SRE, in India or the Gulf" is the question people actually ask, and the
/// intersection of two roles is empty by definition.
export function FilterBar({
  filters,
  languages,
  counts,
  allLanguages,
  updating,
  setFilters,
  sources,
  statuses,
  regions,
  verdicts,
  roles,
  levels,
  workModes,
  tags,
  shown,
  total,
  weeklyTotal,
  breakdown,
  excludedExperience,
  editSearch,
  dismissible,
  onDismissAll,
}: {
  filters: F
  languages: string[]
  counts: Record<string, number>
  allLanguages: number
  updating: boolean
  setFilters: (f: F) => void
  sources: Facet[]
  statuses: Facet[]
  regions: Facet[]
  verdicts: Facet[]
  roles: Facet[]
  levels: Facet[]
  workModes: Facet[]
  tags: Facet[]
  shown: number
  total: number
  weeklyTotal: number
  breakdown: RadarPage['breakdown']
  excludedExperience: number
  editSearch: () => void
  /// Dismiss everything currently listed. Returns how many rows went.
  dismissible: number[]
  onDismissAll: (ids: number[]) => Promise<number>
}) {
  const [q, setQ] = useState(filters.q)
  const debounced = useDebounced(q)
  useEffect(() => {
    if (debounced !== filters.q) setFilters({ ...filters, q: debounced, limit: 200 })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [debounced])
  useEffect(() => setQ(filters.q), [filters.q])

  // Freeze the IDs on the first click. Live updates can add jobs during confirmation.
  const [armed, setArmed] = useState<number[] | null>(null)
  const [clearing, setClearing] = useState(false)
  const [failure, setFailure] = useState(false)
  useEffect(() => { setArmed(null); setFailure(false) }, [filters, q])

  const n = activeCount(filters)
  // Open when something is already narrowing the board — usually a reload of a
  // filtered URL, where a collapsed panel would hide why the list is short.
  const [open, setOpen] = useState(n > (filters.q ? 1 : 0))

  const set = (patch: Partial<F>) => setFilters({ ...filters, limit: 200, ...patch })
  // Keep an old bookmark removable even after the active search changes.
  const choices = [...new Set(['', ...languages, filters.language])]
  const timelines = TIMELINES.map(([key, label, hint]): typeof TIMELINES[number] => {
    const count = key === 'posted' ? breakdown.posted : breakdown.discovered
    return [key, updating ? label : `${label} ${count}`, hint]
  })
  const windows = WINDOWS.some(([h]) => h === filters.hours) ? WINDOWS
    : [...WINDOWS, [filters.hours, `${filters.hours}h`, 'Saved window'] as typeof WINDOWS[number]]
      .sort(([a], [b]) => a - b)

  return (
    <div className="space-y-3">
      {choices.length > 1 && (
        <div role="group" aria-label="Focus on one language" className="flex flex-wrap items-center gap-1.5 sm:gap-2">
          {choices.map((lang) => {
            const selected = lang === filters.language
            const count = lang ? (Object.hasOwn(counts, lang) ? counts[lang] : 0) : allLanguages
            return (
              <button key={lang} aria-pressed={selected} onClick={() => set({ language: lang })}
                className={`flex min-h-9 items-center gap-1.5 rounded-lg border px-2 text-xs font-medium sm:gap-2 sm:px-3 sm:text-sm ${
                  selected ? 'border-sky-400/60 bg-sky-400/15 text-sky-100' : 'border-slate-800 bg-slate-900/50 text-slate-300 hover:border-slate-600'
                }`}>
                {lang ? languageLabel(lang) : 'All'}
                <span className={`text-xs tabular-nums ${selected ? 'text-sky-300' : 'text-slate-400'}`}>
                  {updating ? '…' : count}
                </span>
              </button>
            )
          })}
        </div>
      )}
      <div className="flex flex-wrap items-center justify-between gap-2 sm:justify-start">
        <Segmented options={timelines} value={filters.time} onChange={(time) => set({ time })} />
        <Segmented options={windows} value={filters.hours} onChange={(hours) => set({ hours })} />
        <button aria-pressed={filters.sde2} onClick={() => set({ sde2: !filters.sde2 })}
          title="Focus on explicit level-two titles, including SDE II, SDE2 and Software Engineer II"
          className={`flex min-h-9 items-center gap-2 rounded-lg border px-3 text-xs font-medium ${
            filters.sde2 ? 'border-sky-400/60 bg-sky-400/15 text-sky-100'
              : 'border-slate-800 bg-slate-900/50 text-slate-300 hover:border-slate-600'
          }`}>
          SDE-2 only <span className="tabular-nums">{updating ? '…' : breakdown.sde2}</span>
        </button>
        <div className="flex min-w-0 grow basis-full items-center gap-2 sm:basis-64">
          <input
            type="search" aria-label="Search titles, companies, locations and languages"
            value={q}
            onChange={(e) => setQ(e.target.value)}
            placeholder="Title, company, language…"
            className={`${inputClass} h-9 min-w-0 flex-1 placeholder:text-slate-400`}
          />
          <button onClick={() => setOpen(!open)} aria-expanded={open}
            className={`flex h-9 shrink-0 items-center gap-1.5 rounded-md px-2.5 text-xs transition-colors ${
              n > 0 || open ? 'bg-sky-400/15 text-sky-200 ring-1 ring-sky-400/40'
                : 'text-slate-300 ring-1 ring-slate-800 hover:text-white'
            }`}>
            <svg aria-hidden viewBox="0 0 20 20" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="1.5">
              <path d="M2 6h4m4 0h8M2 14h8m4 0h4" />
              <circle cx="8" cy="6" r="2" /><circle cx="12" cy="14" r="2" />
            </svg>
            Filters{n > 0 && ` (${n})`}
          </button>
        </div>
      </div>

      {open && (
        <div className="space-y-2.5 rounded-lg bg-slate-900/40 p-3 ring-1 ring-slate-800/80">
          {/* The verdict first: it is the assessment's own summary, and the
              one cut that answers "what should I do today" rather than "what
              is out there". */}
          <ChipRow
            label="verdict"
            facets={verdicts}
            selected={filters.verdicts}
            onChange={(verdicts) => set({ verdicts })}
            labelFor={VERDICT_LABEL}
          />
          {/* Region next: the coarsest cut of what is out there, and the one
              you make before you care what the role is. */}
          <ChipRow
            label="where"
            facets={regions}
            selected={filters.regions}
            onChange={(regions) => set({ regions })}
            labelFor={REGION_LABEL}
          />
          <ChipRow
            label="role"
            facets={roles}
            selected={filters.roles}
            onChange={(roles) => set({ roles })}
          />
          <ChipRow
            label="level"
            facets={levels}
            selected={filters.levels}
            onChange={(levels) => set({ levels })}
          />
          <ChipRow
            label="setup"
            facets={workModes}
            selected={filters.modes}
            onChange={(modes) => set({ modes })}
          />
          <ChipRow
            label="stack"
            facets={tags}
            selected={filters.tags}
            onChange={(tags) => set({ tags })}
            max={20}
          />

          <div className="grid grid-cols-[3.5rem_1fr] items-start gap-2 border-t border-slate-800/60 pt-2.5">
            <span className="pt-1.5 text-right text-[10px] uppercase tracking-[0.08em] text-slate-400">
              more
            </span>
            <div className="flex flex-wrap items-center gap-2">
              <select
                aria-label="Source" value={filters.source}
                onChange={(e) => set({ source: e.target.value })}
                className={inputClass}
              >
                <option value="">any source</option>
                {sources.map((o) => (
                  <option key={o.value} value={o.value}>
                    {o.label}
                  </option>
                ))}
              </select>
              <select
                aria-label="Status" value={filters.status}
                onChange={(e) => set({ status: e.target.value })}
                className={inputClass}
              >
                <option value="">any status</option>
                {statuses.map((o) => (
                  <option key={o.value} value={o.value}>
                    {o.value === 'expired' ? 'Alert window ended' : o.label}
                  </option>
                ))}
              </select>
              <select
                aria-label="Tier" value={filters.tier}
                onChange={(e) => set({ tier: e.target.value })}
                className={inputClass}
              >
                <option value="">any tier</option>
                <option value="exceptional">exceptional</option>
                <option value="strong">strong</option>
                <option value="marginal">marginal</option>
              </select>
              <label className="flex items-center gap-1.5 text-xs text-slate-500">
                score ≥
                <input
                  type="number"
                  value={filters.min}
                  onChange={(e) => set({ min: e.target.value })}
                  className={`${inputClass} w-16`}
                />
              </label>
              <label
                className="flex items-center gap-1.5 text-xs text-slate-500"
                title="Adds a temporary experience filter alongside your saved search"
              >
                I have
                <input
                  type="number"
                  min={0}
                  max={50}
                  step="any"
                  value={filters.yrsHave}
                  onChange={(e) => set({ yrsHave: e.target.value })}
                  className={`${inputClass} w-14`}
                />
                yrs (±2)
              </label>
            </div>
          </div>
        </div>
      )}

      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-slate-400" aria-live="polite">
          {updating ? 'Updating matches…' : (
            <span className="font-semibold text-slate-200">
              {shown !== total && `${shown} of `}{total} {filters.outsideExperience ? (total === 1 ? 'job' : 'jobs') : (total === 1 ? 'match' : 'matches')}
            </span>
          )}
          {!updating && filters.hours < 168 && weeklyTotal > total && (
            <button onClick={() => set({ hours: 168 })}
              className="rounded-md bg-sky-400/10 px-2.5 py-1.5 font-medium text-sky-300 hover:bg-sky-400/20">
              View {weeklyTotal} over 7 days →
            </button>
          )}
        </div>
        <Segmented options={SORTS} value={filters.sort} onChange={(sort) => set({ sort })} />
      </div>
      {filters.outsideExperience ? (
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg bg-amber-400/10 px-3 py-2 text-xs text-amber-100">
          <span>Reviewing only jobs excluded by your saved experience filter.</span>
          <button onClick={() => set({ outsideExperience: false })} className="font-semibold hover:underline">
            Back to matches →
          </button>
        </div>
      ) : !updating && excludedExperience > 0 && (
        <button className="block text-left text-xs font-medium text-sky-300 hover:underline"
          onClick={() => set({ outsideExperience: true })}>
          Review {excludedExperience} {excludedExperience === 1 ? 'job' : 'jobs'} outside your experience filter →
        </button>
      )}
      {!updating && <MatchCounts outside={filters.outsideExperience} counts={breakdown} total={total}
        dismissed={filters.status === 'dismissed'} editSearch={editSearch} />}
      <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-1 text-xs leading-5 text-slate-400">
        <span className="flex-1 basis-44">
          {filters.time === 'found' ? 'First seen in this window. Jobs may be older.'
            : filters.hours < 24 ? 'Exact source times only. Discovered includes date-only and undated jobs.'
              : filters.sort === 'score' ? 'Highest match scores first.' : 'Source dates only. Undated jobs appear under Discovered.'}
        </span>
        <div className="flex flex-wrap items-center gap-3">
          {(n > 0 || filters.language || filters.sde2 || filters.outsideExperience) && (
            <button
              onClick={() => {
                setQ('')
                setFilters({ ...emptyFilters(filters.hours), time: filters.time, sort: filters.sort })
              }}
              className="text-xs text-sky-300 hover:text-sky-100"
            >
              Clear filters
            </button>
          )}
          {failure && <span role="alert" className="text-xs text-rose-300">Couldn’t dismiss jobs. Try again.</span>}
          {!updating && q === filters.q && dismissible.length > 0 &&
            (armed ? (
              <span className="flex items-center gap-2 text-xs">
                <span className="text-slate-400">Dismiss {armed.length}?</span>
                <button
                  disabled={clearing}
                  onClick={async () => {
                    setClearing(true)
                    try {
                      await onDismissAll(armed)
                    } catch {
                      setFailure(true)
                    } finally {
                      setClearing(false)
                      setArmed(null)
                    }
                  }}
                  className="rounded-md bg-rose-500/15 px-2 py-0.5 text-rose-300 hover:bg-rose-500/25 disabled:opacity-50"
                >
                  {clearing ? 'Dismissing…' : 'Yes, dismiss'}
                </button>
                <button
                  onClick={() => setArmed(null)}
                  className="text-slate-500 hover:text-slate-300"
                >
                  cancel
                </button>
              </span>
            ) : (
              <button
                onClick={() => { setFailure(false); setArmed(dismissible) }}
                title="Dismiss visible jobs except saved, sent and applied jobs."
                className="text-xs text-slate-400 hover:text-rose-300"
              >
                Dismiss shown
              </button>
            ))}
        </div>
      </div>
    </div>
  )
}
