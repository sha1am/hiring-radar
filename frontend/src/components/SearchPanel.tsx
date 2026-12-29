import { useEffect, useState } from 'react'
import { getSearch, putSearch } from '../api'
import type { View } from '../hooks'
import type { ExperienceBand, Search, SearchOptions } from '../types'
import { Skeleton, inputClass, languageLabel, individualLanguages } from '../ui'

const names = new Intl.DisplayNames(['en'], { type: 'region' })

export function searchLabel(search: Search, band: ExperienceBand | null) {
  const countries = search.countries.map((code) => names.of(code)).join(', ') || 'All countries'
  const languages = search.languages.map(languageLabel).join(', ') || 'All languages'
  const experience = !band || search.experience === 'all' ? '' :
    ` · ${band.min}–${band.max} yrs${search.experience === 'stated' ? ' (stated)' : ''}`
  return `${countries} · ${languages}${experience}`
}

function Options({ title, options, selected, set, hint, searchable = false }: {
  title: string
  options: [string, string][]
  selected: string[]
  set: (values: string[]) => void
  hint: string
  searchable?: boolean
}) {
  const [query, setQuery] = useState('')
  const [expanded, setExpanded] = useState(false)
  const term = query.trim().toLowerCase()
  const matches = options.filter(([code, label]) => !term || label.toLowerCase().includes(term) || code.toLowerCase() === term)
  const visible = matches.filter(([code], index) =>
    !searchable || term || expanded || index < 8 || selected.includes(code))
  return (
    <fieldset className="min-w-0 rounded-xl border border-slate-800 bg-slate-900/40 p-4">
      <legend className="sr-only">{title}</legend>
      <div className="flex items-center justify-between gap-3">
        <h2 className="text-sm font-semibold text-slate-100">
          {title} <span className="ml-1 font-normal text-sky-300">{selected.length || 'All'}</span>
        </h2>
        {selected.length > 0 && (
          <button className="text-xs text-slate-400 hover:text-sky-300" onClick={() => set([])}>Clear selection</button>
        )}
      </div>
      <p className="mt-1 text-xs leading-5 text-slate-400">{hint}</p>
      {searchable && (
        <input aria-label="Find a country" placeholder="Find a country…" value={query} onChange={(e) => setQuery(e.target.value)}
          className={`${inputClass} mt-3 w-full sm:max-w-xs`} />
      )}
      <div className="mt-3 grid grid-cols-2 gap-2 sm:grid-cols-3 lg:grid-cols-4">
        {visible.map(([value, label]) => {
          const on = selected.includes(value)
          return (
            <label key={value} className={`flex min-h-10 cursor-pointer items-center gap-2.5 rounded-lg border px-3 text-xs transition-colors ${
              on ? 'border-sky-400/50 bg-sky-400/10 text-sky-100' : 'border-slate-800 text-slate-300 hover:border-slate-600'
            }`}>
              <input type="checkbox" className="h-3.5 w-3.5 shrink-0 accent-sky-400" checked={on}
                onChange={() => set(on ? selected.filter((v) => v !== value) : [...selected, value])} />
              {label}
            </label>
          )
        })}
        {!matches.length && <p className="col-span-2 text-xs text-slate-400">No country found.</p>}
      </div>
      {searchable && !term && (
        <button onClick={() => setExpanded(!expanded)} aria-expanded={expanded}
          className="mt-3 text-xs font-medium text-sky-300 hover:underline">
          {expanded ? 'Show fewer countries' : `Show all ${options.length} countries`}
        </button>
      )}
    </fieldset>
  )
}

export function SearchPanel({ onSaved, go }: { onSaved: () => Promise<void>; go: (v: View) => void }) {
  const [options, setOptions] = useState<SearchOptions | null>(null)
  const [draft, setDraft] = useState<Search | null>(null)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')
  useEffect(() => {
    getSearch().then((data) => {
      setOptions(data)
      setDraft(data.search)
    }).catch((e) => setError(e.message))
  }, [])
  if (!options || !draft) return error ? <p role="alert" className="text-rose-300">{error}</p> : <Skeleton rows={4} />

  const save = async () => {
    if (!draft) return
    setSaving(true)
    setError('')
    try {
      const stored = await putSearch(draft)
      setOptions(stored)
      setDraft(stored.search)
      await onSaved()
      go('radar')
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Could not update search')
    } finally {
      setSaving(false)
    }
  }

  // Keep the original order while editing so checkboxes never jump beneath the pointer.
  const selectedFirst = (values: string[]) => (a: [string, string], b: [string, string]) =>
    Number(values.includes(b[0])) - Number(values.includes(a[0]))
  const languages = options.languages.map((v): [string, string] => [v, languageLabel(v)])
    .sort((a, b) => a[1].localeCompare(b[1]))
  const countries = [...options.countries].sort((a, b) =>
    Number(b[0] === 'IN') - Number(a[0] === 'IN') || selectedFirst(options.search.countries)(a, b))
  const profile = options.profile
  const band = options.experience_band
  return (
    <section className="space-y-4">
      <div>
        <h1 className="text-lg font-semibold tracking-tight text-slate-100">Job search</h1>
        <p className="mt-1 text-sm text-slate-400">Choose where you want to work and the languages you want to use.</p>
      </div>
      <fieldset disabled={saving} className="min-w-0 space-y-4">
        <Options title="Active countries" options={countries} selected={draft.countries} searchable
          set={(countries) => setDraft({ ...draft, countries })}
          hint="Remote jobs must name a selected country or a recognized city there. Clear the selection for all locations." />
        <Options title="Active languages" options={languages.sort(selectedFirst(options.search.languages))}
          selected={draft.languages} set={(languages) => setDraft({ ...draft, languages })}
          hint="Show jobs mentioning at least one selected language. Clear the selection to include jobs with no language listed." />
        <div className="rounded-xl border border-slate-800 bg-slate-900/40 p-4">
          <label htmlFor="experience-mode" className="text-sm font-medium text-slate-100">
            Experience {profile.years !== null && <span className="text-sky-300">· {profile.years} years</span>}
          </label>
          <select id="experience-mode" value={draft.experience}
            onChange={(e) => setDraft({ ...draft, experience: e.target.value as Search['experience'] })}
            className={`${inputClass} mt-2 block w-full sm:max-w-sm`}>
            <option value="profile">Match my experience (±2 years)</option>
            <option value="stated">Stated requirements only (±2 years)</option>
            <option value="all">All experience levels</option>
          </select>
          <p className="mt-2 text-xs leading-5 text-slate-400">
            {draft.experience === 'all' ? 'Keep every experience level in the results.'
              : !band ? 'Set your years of experience or upload a résumé in Settings to enable this filter.'
              : <>Show jobs whose requirements overlap <strong className="text-sky-200">{band.min}–{band.max} years</strong>.
                {' '}Scores use your actual experience.
                {draft.experience === 'stated' ? ' Hide jobs without a stated requirement.'
                  : ' Include jobs without a stated requirement unless the title clearly falls outside your level.'}</>}
          </p>
        </div>
      </fieldset>
      <div className="space-y-2 text-sm leading-5 text-slate-400">
        <div className="flex items-center justify-between">
          <h2 className="text-sm font-medium text-slate-200">Résumé matching</h2>
          <button onClick={() => go('settings')} className="text-sky-300 hover:underline">Manage résumé →</button>
        </div>
        {options.has_resume ? (
          <>
            <p>{[profile.roles.join(', '), profile.years !== null && `${profile.years} years of experience`,
              `${profile.stack.length} technologies`].filter(Boolean).join(' · ')}</p>
            <div className="flex flex-wrap gap-2">
              {individualLanguages(draft.languages).map((v) => (
                <span key={v} className="rounded-md bg-slate-900 px-2 py-1">
                  <span className="text-slate-200">{languageLabel(v)}</span> · {profile.employment_stack.includes(v)
                    ? 'Work experience' : profile.project_stack.includes(v) ? 'Projects'
                    : profile.stack.includes(v) ? 'Skills list' : 'No résumé match'}
                </span>
              ))}
            </div>
          </>
        ) : <p>Add a résumé in Settings to see how each job matches your experience.</p>}
        <p>Saving updates the radar and future scans. Selecting a language leaves your résumé skills unchanged.</p>
      </div>
      {error && <p role="alert" className="text-sm text-rose-300">{error}</p>}
      <div className="sticky bottom-0 flex items-center justify-between gap-3 border-t border-slate-800 bg-slate-950 py-4">
        <p className="truncate text-xs text-slate-300">{searchLabel(draft, band)}</p>
        <button onClick={save} disabled={saving} className="shrink-0 rounded-lg bg-sky-400 px-4 py-2 text-sm font-semibold text-slate-950 hover:bg-sky-300 disabled:opacity-60">
          {saving ? 'Saving…' : 'Save search'}
        </button>
      </div>
    </section>
  )
}
