import { useEffect, useState } from 'react'
import type { Card as CardT } from '../types'
import { dismissCandidate, getDescription, markApplied, saveDraft, sendCandidate, setSaved } from '../api'
import { Breakdown, Button, Dotted, Score, TIER_ACCENT, VerdictBadge, languageLabel, individualLanguages, inputClass, rankOf } from '../ui'

/// What a posting *is*, as a phrase rather than a row of chips.
///
/// "senior backend · 5+ yrs · hybrid" reads; five little pills of five
/// different colours do not. Chips are for clicking — they belong in the filter
/// bar — and using the same treatment for things you can't click was most of
/// what made the board feel busy.
function facts(card: CardT): string | null {
  const role = [card.level, card.role].filter(Boolean).join(' ')
  // Pay goes in the phrase rather than a badge of its own: it is one more fact
  // about the job, and most postings never state it.
  const bits = [role, card.years, card.work_mode, card.employment, card.salary].filter(Boolean)
  return bits.length ? bits.join(' · ') : null
}

function Requirements({ card }: { card: CardT }) {
  if (!card.must_have.length && !card.nice_to_have.length && !card.red_flags.length) return null
  return (
    <dl className="mt-2 space-y-1 text-[11px]">
      {card.must_have.length > 0 && (
        <div className="flex gap-2">
          <dt className="w-16 shrink-0 uppercase tracking-[0.08em] text-slate-400">needs</dt>
          <dd className="text-slate-300">{card.must_have.join(' · ')}</dd>
        </div>
      )}
      {card.nice_to_have.length > 0 && (
        <div className="flex gap-2">
          <dt className="w-16 shrink-0 uppercase tracking-[0.08em] text-slate-400">likes</dt>
          <dd className="text-slate-500">{card.nice_to_have.join(' · ')}</dd>
        </div>
      )}
      {card.red_flags.length > 0 && (
        <div className="flex gap-2">
          <dt className="w-16 shrink-0 uppercase tracking-[0.08em] text-rose-400/70">watch</dt>
          <dd className="text-rose-300/90">{card.red_flags.join(' · ')}</dd>
        </div>
      )}
    </dl>
  )
}

function stack(card: CardT, max = 4): string | null {
  if (card.tags.length === 0) return null
  const shown = card.tags.slice(0, max).join(', ')
  return card.tags.length > max ? `${shown} +${card.tags.length - max}` : shown
}

/// Statuses worth printing: something was done to this posting. Everything
/// else is the resting state and says nothing.
///
/// "undeliverable" is the odd one out — nothing was done, three times over.
/// It is here because a post that cleared the bar and never reached you is the
/// one thing about this system you would want to know immediately.
const ACTIONED = ['sent', 'applied', 'dismissed', 'notified', 'undeliverable']

/// The mark on a row that was shown the instant it appeared.
///
/// A dot rather than a word: it is on a minority of rows, it repeats down the
/// list, and the reason is a sentence — which belongs in a tooltip, not in the
/// meta line of a hundred rows.
function InstantDot({ what }: { what: string }) {
  return (
    <span
      aria-label={`on your instant list (${what})`}
      title={`Names something on your instant list — put on the board and sent the moment it was found, whatever it scored (${what}).`}
      className="h-1.5 w-1.5 shrink-0 rounded-full bg-amber-400"
    />
  )
}

const localTime = new Intl.DateTimeFormat(undefined, {
  day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit',
})
// Preserve the employer's calendar date even in a negative UTC offset.
const sourceDate = new Intl.DateTimeFormat(undefined, { day: 'numeric', month: 'short', timeZone: 'UTC' })

function JobDates({ card, found = false }: { card: CardT; found?: boolean }) {
  const discovered = new Date(card.detected_at * 1000)
  const posted = card.posted_at === null ? null : new Date(card.posted_at * 1000)
  const timed = card.has_posting_time
  const sourceLabel = card.source === 'lever' ? 'Created' : 'Posted'
  const recent = (d: Date) => Date.now() >= d.getTime() && Date.now() - d.getTime() < 3600000
  return (
    <span className="inline-flex flex-wrap items-baseline gap-x-3 gap-y-0.5 tabular-nums">
      {posted ? (
        <time dateTime={timed ? posted.toISOString() : posted.toISOString().slice(0, 10)}
          title={timed ? posted.toLocaleString() : 'The employer supplied a date without a time'}
          className={timed && recent(posted) ? 'font-semibold text-emerald-300' : !found ? 'text-slate-200' : ''}>
          {sourceLabel} {timed ? localTime.format(posted) : sourceDate.format(posted)}
          {timed && recent(posted) && ` (${card.age.replace(/^(Posted|Created) /, '')})`}
        </time>
      ) : <span>Posting date unknown</span>}
      <time dateTime={discovered.toISOString()} title={discovered.toLocaleString()}
        className={recent(discovered) ? 'font-medium text-sky-300' : found ? 'text-slate-200' : ''}>
        Discovered {localTime.format(discovered)}
      </time>
    </span>
  )
}

function Description({ card }: { card: CardT }) {
  const [body, setBody] = useState<string | null>(null)
  const [expanded, setExpanded] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState(false)
  const preview = card.summary || card.excerpt
  const hasMore = card.excerpt && (card.summary || card.excerpt.endsWith('…'))
  async function toggle() {
    if (expanded || body !== null) {
      setExpanded(!expanded)
      return
    }
    setError(false)
    setBusy(true)
    try {
      const detail = await getDescription(card.id)
      setBody(detail.body)
      setExpanded(true)
    } catch {
      setError(true)
    } finally {
      setBusy(false)
    }
  }
  return (
    <div className="mt-3">
      {preview ? (
        <p className="whitespace-pre-line break-words text-slate-300">{expanded ? body : preview}</p>
      ) : (
        <p>Only the listing is available. Check the employer’s page for requirements.</p>
      )}
      {error && <p role="alert" className="text-rose-300">Couldn’t load the description. Try again.</p>}
      {hasMore && (
        <button type="button" aria-expanded={expanded} disabled={busy} onClick={toggle}
          className="mt-1 py-1 font-medium text-sky-300 hover:underline disabled:opacity-60">
          {busy ? 'Loading…' : expanded ? 'Show less' : 'Read full description'}
        </button>
      )}
    </div>
  )
}

function TrackJob({ card, onChanged }: { card: CardT; onChanged: () => void }) {
  const [action, setAction] = useState<'applied' | 'dismissed' | null>(null)
  const [error, setError] = useState('')
  if (['applied', 'sent', 'dismissed'].includes(card.status)) return null
  async function record(status: 'applied' | 'dismissed') {
    setAction(status)
    setError('')
    try {
      await (status === 'applied' ? markApplied : dismissCandidate)(card.id)
      onChanged()
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Couldn’t update the job.')
    } finally {
      setAction(null)
    }
  }
  return (
    <div className="mt-2 flex flex-wrap items-center gap-x-4 gap-y-1">
      <button disabled={action !== null} onClick={() => record('applied')}
        className="rounded-md bg-emerald-400/10 px-3 py-2 font-medium text-emerald-300 hover:bg-emerald-400/20">
        {action === 'applied' ? 'Saving…' : 'Mark as applied'}
      </button>
      <button disabled={action !== null} onClick={() => record('dismissed')}
        className="px-1 py-2 text-slate-400 hover:text-rose-300">
        {action === 'dismissed' ? 'Dismissing…' : 'Dismiss'}
      </button>
      {error && <span role="alert" className="text-rose-300">{error}</span>}
    </div>
  )
}

function SaveButton({ card, onChanged }: { card: CardT; onChanged: () => void }) {
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const toggle = async () => {
    setBusy(true)
    setError('')
    try {
      await setSaved(card.id, !card.saved)
      await onChanged()
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Couldn’t save that job.')
    } finally {
      setBusy(false)
    }
  }
  return (
    <>
      <button aria-label={`Save ${card.title} at ${card.company}`} aria-pressed={card.saved}
        title={card.saved ? 'Remove from Saved' : 'Save this job'} disabled={busy} onClick={toggle}
        className={`inline-flex min-h-9 items-center gap-1.5 rounded-lg px-2 text-xs font-medium hover:bg-slate-800 disabled:opacity-60 ${
          card.saved ? 'text-sky-300' : 'text-slate-300'
        }`}>
        <svg aria-hidden viewBox="0 0 20 20" fill={card.saved ? 'currentColor' : 'none'}
          stroke="currentColor" strokeWidth="1.6" strokeLinejoin="round" className="h-4 w-4">
          <path d="M4.5 3.5a1 1 0 0 1 1-1h9a1 1 0 0 1 1 1v14L10 14l-5.5 3.5z" />
        </svg>
        {busy ? 'Saving…' : card.saved ? 'Saved' : 'Save'}
      </button>
      {error && <span role="alert" className="basis-full text-xs text-rose-300">{error}</span>}
    </>
  )
}

export function RadarRow({ card, found, onChanged, languages }: {
  card: CardT
  found: boolean
  onChanged: () => void
  languages: string[]
}) {
  const [expanded, setExpanded] = useState(false)
  const handled = ['sent', 'applied', 'dismissed'].includes(card.status)
  const matching = individualLanguages(languages).filter((l) => card.tags.includes(l))
  const years = card.dimensions.find((d) => d.name === 'years')
  const target = card.apply_target || card.url
  const canApply = card.apply_kind === 'external' && /^https:\/\//i.test(target)
  return (
    <li className="rounded-xl border border-slate-800 bg-slate-900/50 p-3.5 transition-colors hover:border-slate-700 sm:px-5 sm:py-4">
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0 break-words">
          <h2 className="text-[15px] font-semibold leading-5 text-slate-100 sm:text-base">
            <a href={card.url} target="_blank" rel="noreferrer noopener" className="hover:text-sky-300 hover:underline">
              {card.title}
            </a>
          </h2>
          <p className="mt-1 text-[13px] leading-5 text-slate-400">
            <span className="font-medium text-slate-200">{card.company}</span>
            {card.location && ` · ${card.location}`}
          </p>
        </div>
        <div className="flex shrink-0 flex-col items-end gap-1.5 sm:flex-row-reverse sm:items-center sm:gap-3">
          <div className="flex items-center gap-1 text-xs tabular-nums text-slate-400">
            <span className="sr-only">Match score</span>
            <Score value={card.score} tier={rankOf(card)} title={card.reason ?? `${card.tier} match`} />/100
          </div>
          {card.verdict && <VerdictBadge verdict={card.verdict} title={card.reason ?? undefined} />}
        </div>
      </div>
      <div className="mt-2 flex flex-wrap items-center gap-1.5 text-xs text-slate-300">
        {card.sde2 && <span className="rounded bg-indigo-400/15 px-2 py-1 font-medium text-indigo-200">SDE-2</span>}
        {matching.map((l) => (
          <span key={l} className="rounded bg-sky-400/10 px-2 py-1 font-medium text-sky-200">{languageLabel(l)}</span>
        ))}
        <span title={years?.note} className={`rounded px-2 py-1 ${
          years?.fit === 1 ? 'bg-emerald-400/10 text-emerald-200' : 'bg-slate-800/80'
        }`}>
          {card.years ?? 'Years not stated'}{years?.fit === 1 && ' · In range'}
        </span>
        {card.role && <span className="capitalize">{card.role}</span>}
        {card.work_mode && <span className="capitalize">· {card.work_mode}</span>}
      </div>
      <div className="mt-2 flex flex-wrap items-center gap-x-1.5 text-xs leading-5 text-slate-400">
        {card.instant && <InstantDot what={stack(card, 2) ?? 'watched'} />}
        <JobDates card={card} found={found} />
        <span>· <span className="capitalize">{card.source_label}</span></span>
        {ACTIONED.includes(card.status) && (
          <span className="font-medium capitalize text-slate-200">· {card.status === 'undeliverable' ? 'Alert failed' : card.status}</span>
        )}
      </div>
      <div className="mt-2 flex flex-wrap items-center gap-2">
        <button onClick={() => setExpanded(!expanded)} aria-expanded={expanded} aria-controls={`details-${card.id}`}
          className="mr-auto flex min-h-9 items-center gap-1.5 text-xs font-medium text-sky-300 hover:underline">
          Job details
          <svg aria-hidden viewBox="0 0 16 16" className={`h-4 w-4 ${expanded ? 'rotate-180' : ''}`}
            stroke="currentColor" strokeWidth="1.5" fill="none"><path d="m4 6 4 4 4-4" /></svg>
        </button>
        {!handled && <SaveButton card={card} onChanged={onChanged} />}
        {canApply && !handled && (
          <a href={target} target="_blank" rel="noreferrer noopener"
            aria-label={`Apply for ${card.title} at ${card.company}`}
            className="inline-flex min-h-9 items-center rounded-lg bg-sky-400 px-4 text-xs font-semibold text-slate-950 hover:bg-sky-300">
            Apply ↗
          </a>
        )}
      </div>
      <div id={`details-${card.id}`} hidden={!expanded} className="mt-3 min-w-0 break-words border-t border-slate-800 pt-1 text-[13px] leading-5 text-slate-400">
        {expanded && <>
          <TrackJob card={card} onChanged={onChanged} />
          <Dotted className="mt-2 text-slate-300" parts={[facts(card), stack(card, 12)]} />
          {card.dimensions.length > 0 && (
            <div className="my-2 space-y-2 rounded-lg bg-slate-950/70 p-3 ring-1 ring-slate-800">
              <p className="font-medium text-slate-200">Résumé match · {Math.round(card.score)}/100</p>
              {card.reason && <p>{card.reason}</p>}
              {card.why && <p><span className="text-emerald-300">Matched</span> · {card.why}</p>}
              {card.missing.length > 0 && (
                <p><span className="text-amber-300">Gaps</span> · {card.missing.join(', ')}</p>
              )}
              <Breakdown dimensions={card.dimensions} />
              <p className="text-[11px]">Role and technology fit affect the total. Unverified experience requirements and title-only listings cap the score at 71.</p>
            </div>
          )}
          {card.dimensions.length === 0 && card.reason && <p>{card.reason}</p>}
          <Requirements card={card} />
          <Description key={card.excerpt} card={card} />
        </>}
      </div>
    </li>
  )
}

/// An actionable card: the posting, and the three things you can do about it.
///
/// The draft editor is folded away until you ask for it. It used to be a
/// permanently-open five-row textarea on every card, so ten cards were a wall
/// of identical grey boxes and you couldn't see the jobs for the drafts.
/// Nothing is ever sent without a click either way — a tool that mails
/// strangers on your behalf while you sleep is one bad score from being
/// mortifying.
export function Card({ card, onChanged, canSend }: { card: CardT; onChanged: () => void; canSend: boolean }) {
  const [subject, setSubject] = useState(card.draft_subject ?? '')
  const [body, setBody] = useState(card.draft_body ?? '')
  const [open, setOpen] = useState(false)
  const [why, setWhy] = useState(false)
  const [busy, setBusy] = useState(false)
  const [note, setNote] = useState<{ text: string; ok: boolean } | null>(null)

  // A refetch (SSE tick, filter change) hands us a new draft from the server.
  // Adopt it only when this card isn't mid-edit, or a background refresh eats
  // what you were typing.
  const [dirty, setDirty] = useState(false)
  useEffect(() => {
    if (dirty) return
    setSubject(card.draft_subject ?? '')
    setBody(card.draft_body ?? '')
  }, [card.draft_subject, card.draft_body, dirty])

  const run = async (fn: () => Promise<unknown>, ok: string) => {
    setBusy(true)
    setNote(null)
    try {
      await fn()
      setNote({ text: ok, ok: true })
      setDirty(false)
      onChanged()
    } catch (e) {
      setNote({ text: e instanceof Error ? e.message : 'failed', ok: false })
    } finally {
      setBusy(false)
    }
  }

  const byEmail = card.apply_kind === 'email'

  return (
    <article className="overflow-hidden rounded-lg bg-slate-900/40 ring-1 ring-slate-800/80">
      {/* The accent runs the full height of the card rather than sitting inside
          it: rank is a property of the whole posting, and an inner bar reads as
          a stray artifact floating next to the text. */}
      <div className="flex items-stretch">
        <span
          aria-hidden
          className={`w-0.5 shrink-0 ${TIER_ACCENT[rankOf(card)] ?? TIER_ACCENT.marginal}`}
        />
        <div className="min-w-0 flex-1 p-3">
          <a
            href={card.url}
            target="_blank"
            rel="noreferrer noopener"
            className="block truncate text-sm font-medium text-slate-100 hover:text-sky-300"
          >
            {card.title}
          </a>
          <Dotted
            className="mt-0.5 block"
            parts={[card.company, card.location, facts(card), card.source_label]}
          />
          <div className="mt-1 text-xs text-slate-400"><JobDates card={card} /></div>
          {stack(card, 8) && (
            <p className="mt-1 truncate font-mono text-[11px] text-slate-400">{stack(card, 8)}</p>
          )}
          {/* The assessment's own sentence. It replaces the old "matched on
              go, kafka, systems", which read as evidence but was true of every
              posting you would ever look at. */}
          {/* The model's one-line description of the job, when it read one.
              Above the assessment because "what is this job" comes before "how
              well does it suit you". */}
          {card.summary && (
            <p className="mt-1.5 text-xs leading-relaxed text-slate-300">{card.summary}</p>
          )}
          {card.reason ? (
            <p className="mt-1.5 text-xs leading-relaxed text-slate-400">{card.reason}</p>
          ) : (
            card.why && (
              <p className="mt-1.5 text-xs text-slate-500">
                Resume match on <span className="text-slate-400">{card.why}</span>
              </p>
            )
          )}
          <Requirements card={card} />
        </div>

        <div className="flex shrink-0 flex-col items-end gap-1.5 p-3 pl-2">
          <Score value={card.score} tier={rankOf(card)} title={card.reason ?? `${card.tier} match`} />
          <span className="flex items-center gap-1.5">
            {card.instant && <InstantDot what={stack(card, 2) ?? 'watched'} />}
            {card.verdict && <VerdictBadge verdict={card.verdict} />}
          </span>
        </div>
      </div>

      {/* Actions, on their own quiet strip. Separated from the content so the
          eye reads the job first and the buttons second, which is the order you
          actually make the decision in. */}
      <div className="flex flex-wrap items-center gap-1 border-t border-slate-800/80 bg-slate-950/40 px-3 py-2">
        <Button onClick={() => setOpen(!open)} tone={open ? 'normal' : 'quiet'}>
          {open ? 'Hide draft' : byEmail ? 'Write email' : 'Draft message'}
        </Button>

        {card.dimensions.length > 0 && (
          <Button onClick={() => setWhy(!why)} tone={why ? 'normal' : 'quiet'}>
            {why ? 'Hide scoring' : 'Why this score'}
          </Button>
        )}

        {!byEmail && card.apply_target && (
          <a
            href={card.apply_target}
            target="_blank"
            rel="noreferrer noopener"
            className="rounded-md px-2.5 py-1.5 text-xs text-sky-300 transition-colors hover:bg-sky-500/10 hover:text-sky-200"
          >
            {card.apply_kind === 'dm' ? 'Open profile ↗' : 'Open listing ↗'}
          </a>
        )}

        <span className="flex-1" />

        {note && (
          <span className={`px-1 text-xs ${note.ok ? 'text-emerald-400' : 'text-rose-400'}`}>
            {note.text}
          </span>
        )}
        <Button disabled={busy} onClick={() => run(() => markApplied(card.id), 'applied')}>
          Applied
        </Button>
        <Button
          disabled={busy}
          tone="danger"
          onClick={() => run(() => dismissCandidate(card.id), 'dismissed')}
        >
          Dismiss
        </Button>
      </div>

      {why && (
        <div className="space-y-3 border-t border-slate-800/80 bg-slate-950/30 p-3">
          <Breakdown dimensions={card.dimensions} />
          {card.missing.length > 0 && (
            <p className="text-xs leading-relaxed text-slate-500">
              <span className="text-slate-400">Missing:</span> {card.missing.join(', ')}
            </p>
          )}
        </div>
      )}

      {open && (
        <div className="space-y-2 border-t border-slate-800/80 p-3">
          {byEmail && (
            <input
              value={subject}
              onChange={(e) => {
                setSubject(e.target.value)
                setDirty(true)
              }}
              placeholder="Subject"
              className={`${inputClass} w-full`}
            />
          )}
          <textarea
            value={body}
            onChange={(e) => {
              setBody(e.target.value)
              setDirty(true)
            }}
            rows={7}
            className={`${inputClass} w-full font-mono leading-relaxed`}
          />
          <div className="flex items-center gap-2">
            {byEmail && canSend ? (
              <Button
                tone="primary"
                disabled={busy}
                onClick={() => run(() => sendCandidate(card.id, subject, body), 'sent')}
              >
                Send to {card.apply_target}
              </Button>
            ) : (
              <Button
                tone="normal"
                disabled={busy}
                onClick={() => run(() => saveDraft(card.id, subject, body), 'saved')}
              >
                Save draft
              </Button>
            )}
            {byEmail && !canSend && <span className="text-xs text-slate-400">Only the owner can send email.</span>}
            {dirty && <span className="text-xs text-slate-400">unsaved changes</span>}
          </div>
        </div>
      )}
    </article>
  )
}
