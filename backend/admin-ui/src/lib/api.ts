// Cliente das APIs /admin/api/* servidas pelo binário Rust.

export class ApiError extends Error {
  constructor(public status: number, message: string) {
    super(message)
  }
}

async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  const res = await fetch(`/admin/api${path}`, {
    method,
    credentials: "same-origin",
    headers: body ? { "Content-Type": "application/json" } : undefined,
    body: body ? JSON.stringify(body) : undefined,
  })
  const data = await res.json().catch(() => ({}))
  if (!res.ok) {
    if (res.status === 401) window.dispatchEvent(new Event("kobbo:unauthorized"))
    throw new ApiError(res.status, data?.error ?? `HTTP ${res.status}`)
  }
  return data as T
}

export const api = {
  get: <T>(path: string) => request<T>("GET", path),
  post: <T>(path: string, body?: unknown) => request<T>("POST", path, body ?? {}),
  put: <T>(path: string, body?: unknown) => request<T>("PUT", path, body ?? {}),
}

export type Me = {
  authenticated: boolean
  /** quem entrou pela Conta Kobbo */
  user?: { name: string; email: string } | null
  login_url?: string
  account_url?: string
  mode: "crawl" | "serve"
  version: string
  semantic: boolean
  answer: boolean
  clickhouse: boolean
}

export type Stats = {
  mode: "crawl" | "serve"
  version: string
  started_at?: string
  uptime_secs?: number
  paused?: boolean
  pages?: number
  indexed?: number
  errors?: number
  not_modified?: number
  bytes_saved?: number
  embed_skipped?: number
  in_flight?: number
  max_concurrency?: number
  pages_per_sec?: number
  index_docs: number
  warc_pending_files?: number
  warc_pending_bytes?: number
  s3_enabled?: boolean
  clickhouse_enabled?: boolean
  blocked_hosts?: number
  rank_running?: boolean
  semantic_status?: string
  vectors?: number
  embedded?: number
  embed_queue?: number
  vocab_words?: number
  backup_enabled?: boolean
  backup?: {
    running: boolean
    last_at: string | null
    last_ok: boolean | null
    last_name: string | null
    last_bytes: number | null
    last_error: string | null
  }
  mojeek?: {
    configured: boolean
    mode?: string
    monthly_limit?: number
    daily_limit?: number
    used_month?: number
    used_day?: number
    day_blocked?: boolean
    last_error?: string | null
    last_error_at?: string | null
  }
  commoncrawl?: {
    running: boolean
    release: string
    limit: number
    scanned: number
    matched: number
    added: number
    known: number
    rejected: number
    started_at: string
    finished_at: string
    error: string | null
  }
  entities?: {
    available: boolean
    count: number
    generation: string | null
    imported_at: number | null
    source: string | null
    running: boolean
    phase: string
    bytes: number
    total_bytes: number
    lines: number
    kept: number
    started_at: number | null
    error: string | null
    refresh_days: number
    external?: boolean
    s3_copy?: string | null
  }
  alerts?: {
    webhook: boolean
    active: { kind: string; title: string; detail: string; since: string }[]
  }
  frontier_total?: number
  frontier_ready?: number
  frontier_age_secs?: number
  /** URLs por faixa de prioridade (0 = mais alta) */
  frontier_buckets?: number[]
}

export type Config = {
  user_agent: string
  max_concurrency: number
  per_host_delay_ms: number
  max_depth: number
  allowed_host_suffixes: string[]
  recrawl_days: number
  recrawl_min_days: number
  recrawl_max_days: number
  follow_sitemaps: boolean
  rank_every_secs: number
  s3_bucket: string
  data_dir: string
} | null

export type Fetch = {
  ts: string
  url: string
  host: string
  status: number
  depth: number
  ms: number
  bytes: number
  indexed: boolean
  error: string
}

export type Hit = {
  url: string
  host: string
  title: string
  snippet: string
  score: number
  bm25: number | null
  semantic: number | null
  host_rank: number
  click_boost: number
  quality?: number | null
  lang?: string | null
  rerank?: number | null
  published?: number | null
}

export type SearchResults = {
  query: string
  total: number
  took_ms: number
  hits: Hit[]
  semantic: boolean
  did_you_mean: string | null
  corrected_from: string | null
}

export type SearchesReport =
  | { enabled: false }
  | {
      enabled: true
      days: number
      totals: { searches: number; unique: number; zero: number; semantic: number; clicks: number }
      daily: { day: string; searches: number; zero: number; clicks: number }[]
      top: { query: string; count: number; results: number; clicks: number }[]
      zero: { query: string; count: number }[]
      positions: { position: number; clicks: number }[]
      recent: { ts: string; query: string; results: number; took_ms: number; semantic: boolean }[]
    }

export type ActionResult = { ok: true; message: string }

export type EvalCalPoint = { threshold: number; kept: number; good: number; precision: number | null }
export type EvalRun = {
  ts: string
  version: string
  trigger: string
  queries: number
  ndcg: number | null
  coverage: number | null
  min_sim: number | null
}
export type EvalRunDetail = EvalRun & {
  ndcg_without_rerank?: number | null
  per_query: { query: string; ndcg: number; judged_top: number }[]
}
export type RerankInfo = {
  status: string
  loaded: boolean
  enabled: boolean
  top: number | null
  runs: number
  avg_ms: number | null
  skipped_busy: number
}
export type EvalOverview =
  | { enabled: false }
  | {
      enabled: true
      min_sim: number | null
      can_set_min_sim: boolean
      rerank: RerankInfo
      judgments: number
      queries: number
      calibration: {
        labeled: number
        points: EvalCalPoint[]
        recommended: number | null
        target: number
        min_labels: number
      }
      runs: EvalRun[]
      last: EvalRunDetail | null
      queue: { query: string; count: number }[]
      zero: { searches: number; rate: number } | null
    }
export type EvalHit = {
  url: string
  host: string
  title: string
  snippet: string
  bm25: number | null
  semantic: number | null
  sem_only: boolean
  below: boolean
  grade: number | null
}
export type EvalQuery = {
  query: string
  corrected_from: string | null
  min_sim: number | null
  floor: number | null
  hits: EvalHit[]
}
