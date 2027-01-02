// Mirrors the shapes in src/api.rs. Kept hand-written rather than generated:
// the API is small, and a hand-written type is the one place a field rename
// shows up as a compile error instead of as an undefined at runtime.

export type Level = 'ok' | 'info' | 'warn' | 'error'

export type Verdict = 'apply' | 'stretch' | 'reach' | 'skip'

export interface LogEntry {
  at: number
  level: string
  target: string
  message: string
  fields: string
}

/** One dimension of the assessment, so the score can show its working. */
export interface Dimension {
  name: string
  /** 0–1 before weighting. */
  fit: number
  weight: number
  note: string
}

export interface Card {
  saved: boolean
  id: number
  title: string
  company: string
  location: string | null
  url: string
  source: string
  source_label: string
  score: number
  priority: number
  tier: string
  /** Names something on the instant list — shown and released on sight. */
  instant: boolean
  /** One sentence describing the job, in the model's words. Null until read. */
  summary: string | null
  /** What the posting requires, and what it merely likes. */
  must_have: string[]
  nice_to_have: string[]
  responsibilities: string[]
  domain: string | null
  red_flags: string[]
  /** Already formatted server-side — "INR 1800k-2500k/year". */
  salary: string | null
  visa_sponsorship: boolean | null
  /** The model's own 0-100 read, which may disagree with the score. */
  llm_fit: number | null
  llm_model: string | null
  status: string
  posted_at: number | null
  has_posting_time: boolean
  sde2: boolean
  detected_at: number
  age: string
  tags: string[]
  why: string | null
  apply_kind: string
  apply_target: string | null
  draft_subject: string | null
  draft_body: string | null
  excerpt: string

  // structured facts (see src/enrich.rs)
  role: string | null
  level: string | null
  /** "5+ yrs" / "3–5 yrs", formatted server-side. */
  years: string | null
  work_mode: string | null
  employment: string | null
  /** india | gulf | sea | apac | europe | americas | other; null = unresolved. */
  region: string | null

  // the ATS assessment (see src/ats.rs)
  /** apply | stretch | reach | skip — advice, not just a number. */
  verdict: Verdict | null
  /** One sentence naming the dimension that decided the score. */
  reason: string | null
  /** What the posting wanted that you don't have. */
  missing: string[]
  dimensions: Dimension[]
  /** False while the model still has this row queued. */
  enriched: boolean
}

export interface Facet {
  value: string
  label: string
  /** null means "present, not counted" — render the chip without a badge. */
  count: number | null
}

export interface RadarPage {
  breakdown: {
    retained: number
    in_country: number
    in_language: number
    in_window: number
    before_experience: number
    sde2: number
    nearby: number
    posted: number
    discovered: number
  }
  language_counts: Record<string, number>
  all_languages: number
  weekly_matching: number
  excluded_experience: number
  matching: number
  items: Card[]
  window_hours: number
  total_in_window: number
  sources: Facet[]
  statuses: Facet[]
  tags: Facet[]
  roles: Facet[]
  levels: Facet[]
  work_modes: Facet[]
  regions: Facet[]
  verdicts: Facet[]
  /** What this board keeps asking for that you don't have. */
  gaps: Facet[]
  pending_enrichment: number
  /** What the server actually sorted by — render the control from this. */
  sort: SortKey
}

export type SortKey = 'newest' | 'oldest' | 'score'

export interface Note {
  text: string
  ok: boolean
}

export interface Source {
  name: string
  label: string
  enabled: boolean
  running: boolean
  last_run: number | null
  last_success: number | null
  rate_limited: boolean
  next_run: number | null
  last_error: string | null
  notes: Note[]
  fetched: number
  new_posts: number
  stored: number
  below_floor: number
  wrong_location: number
  wrong_stack: number
  off_discipline: number
  not_hiring: number
  total_fetched: number
  total_stored: number
  best_score: number
}

export interface Status {
  level: Level
  message: string
  sources: Source[]
  rows_in_window: number
  window_hours: number
  outbox_count: number
  llm: {
    model: string
    pending: number
    read: number
    prompt_tokens: number
    completion_tokens: number
  } | null
}

export interface OutboxPage {
  items: Card[]
  total: number
  min_score: number
}

export interface Search {
  experience: 'profile' | 'stated' | 'all'
  countries: string[]
  languages: string[]
}

export type ExperienceBand = { min: number; max: number }

export interface SearchOptions {
  experience_band: ExperienceBand | null
  search: Search
  countries: [string, string][]
  languages: string[]
  has_resume: boolean
  profile: Settings['profile']
}

export interface Account {
  role: 'owner' | 'member'
  email: string | null
  shared: { email: string | null; revoked: boolean } | null
}

export interface Bootstrap {
  experience_band: ExperienceBand | null
  role: Account['role']
  saved: Card[]
  profile_years: number | null
  search: Search
  status: Status
  queue: Card[]
  radar: RadarPage
  outbox: OutboxPage
}

export interface CompanyList {
  kind: string
  path: string
  entries: string[]
  read_only: boolean
  note: string
}

/** The settings row, plus the read-only extras the server sends alongside. */
export interface Settings {
  fresh_topic: string
  titles: string[]
  keywords: string[]
  locations: string[]
  remote_ok: boolean
  location_policy: 'off' | 'prefer' | 'require'
  allow_unknown_location: boolean
  seniority: string[]
  stack: string[]
  stack_policy: 'off' | 'prefer' | 'require'
  instant_stack: string[]
  dealbreakers: string[]
  min_salary: number | null

  resume: string
  resume_filename: string | null
  resume_updated_at: number | null
  resume_weight: number

  per_hour_cap: number
  per_poster_cap: number
  score_floor: number
  strong_min: number
  exceptional_min: number
  settle_strong_secs: number
  candidate_ttl_secs: number
  adaptive_threshold: boolean
  adaptive_start: number
  adaptive_end: number

  mode: string
  greenhouse_enabled: boolean
  greenhouse_boards: string[]
  lever_enabled: boolean
  lever_boards: string[]
  amazon_enabled: boolean
  oracle_enabled: boolean
  smartrecruiters_enabled: boolean
  smartrecruiters_boards: string[]
  ashby_enabled: boolean
  ashby_boards: string[]
  workday_enabled: boolean
  workday_sites: string[]
  workday_lookback_days: number
  linkedin_guest_enabled: boolean
  linkedin_queries: { keywords: string; location: string }[]
  voyager_enabled: boolean
  voyager_queries: string[]
  voyager_query_id: string
  lookback_hours: number
  voyager_max_pages: number
  voyager_poll_pages: number

  radar_hours: number
  outbox_min: number

  // server-added, not writable
  company_lists: CompanyList[]
  has_resume: boolean
  resume_chars: number
  years_experience: number | null
  /** What the resume was actually read as — the thing the ATS scores against. */
  profile: {
    years: number | null
    level: string | null
    roles: string[]
    stack: string[]
    work_stack: string[]
    employment_stack: string[]
    project_stack: string[]
    role_months: Record<string, number>
  }
}

/** What the radar list is filtered by. Mirrored into the URL hash. */
export interface Filters {
  language: string
  limit: number
  time: 'posted' | 'found'
  hours: number
  q: string
  source: string
  status: string
  tier: string
  min: string
  tags: string[]
  roles: string[]
  levels: string[]
  modes: string[]
  regions: string[]
  verdicts: string[]
  outsideExperience: boolean
  sde2: boolean
  /** Temporary range centered on the entered experience. */
  yrsHave: string
  sort: SortKey
}

export const emptyFilters = (hours: number): Filters => ({
  hours,
  language: '',
  limit: 200,
  time: 'posted',
  q: '',
  source: '',
  status: '',
  tier: '',
  min: '',
  tags: [],
  roles: [],
  levels: [],
  modes: [],
  regions: [],
  verdicts: [],
  outsideExperience: false,
  sde2: false,
  yrsHave: '',
  // A feed by default: "what just landed" is the question you open this with.
  sort: 'newest',
})

export interface BoardCheck {
  source: string
  board: string
  attempts: number
  every: number
  success: number | null
  failed: number | null
  issue: number
  retry: number
  pending: number
}
export interface CoverageHealth {
  at: number
  waiting: number
  last_delivery: number | null
  delivery_status: number
  oldest: number | null
  samples: number
  boards: BoardCheck[]
}
export interface CoverageItem {
  source: string
  company: string
  title: string
  url: string
  external: string
  reason: string
  score: number | null
  floor: number | null
  years_min: number | null
  years_max: number | null
  tags: string | null
  first_at: number
  posted: number | null
  received: number | null
  cloud_at: number | null
  render_at: number | null
  sample_at: number | null
  duplicate: boolean
  alerted: boolean
  location: string | null
  phase: string | null
}
export interface Coverage {
  health: CoverageHealth | null
  counts: Record<'listed'|'received'|'duplicates'|'stored'|'eligible'|'matched'|'shown'|'alerted'|'sampled'|'sample_only',number>
  reasons: Record<string,number>
  origins: Record<string,number>
  companies: Record<string,number>
  examples: CoverageItem[]
  total: number
  at: number
  window: number
  found: boolean
}
