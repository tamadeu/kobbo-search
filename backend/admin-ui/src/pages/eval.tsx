import { useEffect, useState } from "react"
import { useSearchParams } from "react-router"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import {
  CartesianGrid,
  ComposedChart,
  Bar,
  Line,
  LineChart,
  ReferenceLine,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from "recharts"
import { ArrowDownUp, Brain, ClipboardCheck, ExternalLink, Gauge, Loader2, RefreshCw, Search, SearchX, SlidersHorizontal } from "lucide-react"
import { toast } from "sonner"
import { MojeekCard } from "@/pages/mojeek-card"
import { api, type EvalHit, type EvalOverview, type EvalQuery, type EvalRunDetail, type RerankInfo } from "@/lib/api"
import { cn, fmt } from "@/lib/utils"
import { PageHeader } from "@/components/layout"
import { StatCard } from "@/components/stat-card"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"

const tip = { background: "var(--popover)", border: "1px solid var(--border)", borderRadius: 8, fontSize: 12 }
const n2 = (v: number | null | undefined) => (v == null ? "—" : v.toFixed(2).replace(".", ","))
const pc = (v: number | null | undefined) => (v == null ? "—" : `${Math.round(v * 100)}%`)
const when = (ts: string) =>
  new Date(ts.replace(" ", "T") + "Z").toLocaleString("pt-BR", {
    day: "2-digit",
    month: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  })

const GRADES = [
  { v: 0, label: "Ruim", on: "bg-destructive text-white hover:bg-destructive/90" },
  { v: 1, label: "Parcial", on: "bg-amber-500 text-white hover:bg-amber-500/90" },
  { v: 2, label: "Boa", on: "bg-emerald-600 text-white hover:bg-emerald-600/90" },
] as const

export default function EvalPage() {
  const qc = useQueryClient()
  const [params, setParams] = useSearchParams()
  const q = params.get("q") ?? ""
  const [text, setText] = useState(q)
  useEffect(() => setText(q), [q])

  const ov = useQuery({ queryKey: ["eval"], queryFn: () => api.get<EvalOverview>("/eval") })
  const run = useMutation({
    mutationFn: () => api.post<EvalRunDetail>("/eval/run"),
    onSuccess: (r) => {
      toast.success(r.ndcg == null ? "Sem notas suficientes para calcular." : `NDCG@10: ${n2(r.ndcg)}`)
      qc.invalidateQueries({ queryKey: ["eval"] })
    },
    onError: (e) => toast.error(e.message),
  })
  const setMin = useMutation({
    mutationFn: (value: number) => api.post<{ message: string }>("/eval/min_sim", { value }),
    onSuccess: (r) => {
      toast.success(r.message)
      qc.invalidateQueries({ queryKey: ["eval"] })
      qc.invalidateQueries({ queryKey: ["evalq"] })
    },
    onError: (e) => toast.error(e.message),
  })

  const toggleRerank = useMutation({
    mutationFn: (enabled: boolean) => api.post<{ message: string }>("/eval/rerank", { enabled }),
    onSuccess: (r) => {
      toast.success(r.message)
      qc.invalidateQueries({ queryKey: ["eval"] })
    },
    onError: (e) => toast.error(e.message),
  })

  const d = ov.data
  if (d && !d.enabled) {
    return (
      <>
        <PageHeader title="Avaliação" />
        <p className="text-muted-foreground text-sm">A avaliação guarda as notas no ClickHouse. Configure CLICKHOUSE_URL.</p>
      </>
    )
  }
  const e = d && d.enabled ? d : undefined
  const last = e?.last ?? (e?.runs[0] ? { ...e.runs[0], per_query: [] } : null)
  const open = (query: string) => setParams({ q: query })

  return (
    <>
      <PageHeader
        title="Avaliação"
        description="Dê notas aos resultados de buscas reais. Com elas o admin mede a qualidade da ordem (NDCG@10) e calibra o corte da busca semântica."
      >
        <Button variant="outline" onClick={() => run.mutate()} disabled={run.isPending || !e?.judgments}>
          {run.isPending ? <Loader2 className="animate-spin" /> : <RefreshCw />} Recalcular nota
        </Button>
      </PageHeader>

      <div className="mb-4 grid grid-cols-2 gap-3 sm:gap-4 xl:grid-cols-4">
        <StatCard
          title="NDCG@10"
          value={n2(last?.ndcg)}
          hint={last ? `${fmt(last.queries)} buscas · cobertura ${pc(last.coverage)}` : "ainda sem cálculo"}
          icon={Gauge}
          loading={!d}
        />
        <StatCard
          title="Buscas avaliadas"
          value={fmt(e?.queries)}
          hint={`${fmt(e?.judgments)} notas`}
          icon={ClipboardCheck}
          loading={!d}
        />
        <StatCard
          title="Sem resultado"
          value={pc(e?.zero?.rate)}
          hint={e?.zero ? `de ${fmt(e.zero.searches)} buscas em 7 dias` : "7 dias"}
          icon={SearchX}
          loading={!d}
        />
        <StatCard
          title="Corte da semântica"
          value={n2(e?.min_sim)}
          hint={e?.calibration.recommended != null ? `recomendado: ${n2(e.calibration.recommended)}` : "sem recomendação ainda"}
          icon={Brain}
          loading={!d}
        />
      </div>

      <div className="grid gap-4 xl:grid-cols-[minmax(0,1fr)_400px]">
        <div className="min-w-0 space-y-4">
          <form
            className="flex gap-2"
            onSubmit={(ev) => {
              ev.preventDefault()
              if (text.trim()) open(text.trim())
            }}
          >
            <Input value={text} onChange={(ev) => setText(ev.target.value)} placeholder="Busca para avaliar" />
            <Button type="submit">
              <Search /> Abrir
            </Button>
          </form>
          {e && e.queue.length > 0 && (
            <div>
              <p className="text-muted-foreground mb-2 text-xs">Buscas reais mais feitas, com menos de 5 notas</p>
              <div className="flex flex-wrap gap-1.5">
                {e.queue.slice(0, 24).map((x) => (
                  <button
                    key={x.query}
                    onClick={() => open(x.query)}
                    className={cn(
                      "hover:bg-accent rounded-full border px-3 py-1 text-xs",
                      x.query === q && "bg-primary text-primary-foreground hover:bg-primary",
                    )}
                  >
                    {x.query} <span className="opacity-60">{fmt(x.count)}</span>
                  </button>
                ))}
              </div>
            </div>
          )}
          {q ? <Judge q={q} /> : <Help />}
        </div>

        <div className="min-w-0 space-y-4">
          <MojeekCard />
          {e && (
            <RerankCard
              r={e.rerank}
              last={e.last}
              onToggle={(v) => toggleRerank.mutate(v)}
              busy={toggleRerank.isPending}
            />
          )}
          {e && <CalibrationCard e={e} onApply={(v) => setMin.mutate(v)} busy={setMin.isPending} />}
          {e && e.runs.length > 0 && <HistoryCard runs={e.runs} />}
          {last && last.per_query.length > 0 && (
            <Card>
              <CardHeader>
                <CardTitle>Piores buscas</CardTitle>
                <CardDescription>NDCG@10 de cada busca no último cálculo</CardDescription>
              </CardHeader>
              <CardContent className="space-y-1">
                {last.per_query.slice(0, 8).map((p) => (
                  <button
                    key={p.query}
                    onClick={() => open(p.query)}
                    className="hover:bg-accent flex w-full items-center justify-between gap-3 rounded-md px-2 py-1.5 text-left text-sm"
                  >
                    <span className="truncate">{p.query}</span>
                    <span className="text-muted-foreground shrink-0 tabular-nums">
                      {n2(p.ndcg)} · {p.judged_top}/10
                    </span>
                  </button>
                ))}
              </CardContent>
            </Card>
          )}
        </div>
      </div>
    </>
  )
}

function RerankCard({
  r,
  last,
  onToggle,
  busy,
}: {
  r: RerankInfo
  last: EvalRunDetail | null
  onToggle: (v: boolean) => void
  busy: boolean
}) {
  const without = last?.ndcg_without_rerank
  const delta = without != null && last?.ndcg != null ? last.ndcg - without : null
  return (
    <Card>
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <ArrowDownUp className="size-4" /> Reranker
          <Badge variant={r.enabled ? "default" : "secondary"}>{r.enabled ? "ligado" : r.status}</Badge>
        </CardTitle>
        <CardDescription>
          Um modelo lê a busca e cada um dos {r.top ?? 10} primeiros resultados juntos e reordena o topo.
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-3 text-sm">
        <div className="grid grid-cols-3 gap-2 text-center">
          <div>
            <div className="text-lg font-semibold tabular-nums">{r.avg_ms == null ? "—" : `${r.avg_ms} ms`}</div>
            <div className="text-muted-foreground text-xs">por busca</div>
          </div>
          <div>
            <div className="text-lg font-semibold tabular-nums">{fmt(r.runs)}</div>
            <div className="text-muted-foreground text-xs">reordenações</div>
          </div>
          <div>
            <div className="text-lg font-semibold tabular-nums">{fmt(r.skipped_busy)}</div>
            <div className="text-muted-foreground text-xs">puladas (ocupado)</div>
          </div>
        </div>
        {without != null && (
          <p className="bg-muted rounded-md p-2">
            NDCG@10 com reranker <b>{n2(last?.ndcg)}</b>, sem <b>{n2(without)}</b>
            {delta != null && (
              <span className={cn("ml-1 font-medium", delta >= 0 ? "text-emerald-600" : "text-destructive")}>
                ({delta >= 0 ? "+" : ""}
                {n2(delta)})
              </span>
            )}
          </p>
        )}
        {without == null && r.enabled && (
          <p className="text-muted-foreground text-xs">Recalcule a nota para comparar com e sem o reranker.</p>
        )}
        {r.loaded && (
          <Button variant="outline" className="w-full" disabled={busy} onClick={() => onToggle(!r.enabled)}>
            {busy && <Loader2 className="animate-spin" />} {r.enabled ? "Desligar" : "Ligar"} reranker
          </Button>
        )}
      </CardContent>
    </Card>
  )
}

function Help() {
  return (
    <Card>
      <CardContent className="text-muted-foreground space-y-2 text-sm">
        <p>Escolha uma busca acima e marque cada resultado:</p>
        <ul className="list-disc space-y-1 pl-5">
          <li>
            <b className="text-foreground">Boa</b>: responde o que a pessoa procurava.
          </li>
          <li>
            <b className="text-foreground">Parcial</b>: tem relação, mas não é o melhor.
          </li>
          <li>
            <b className="text-foreground">Ruim</b>: não tem a ver com a busca.
          </li>
        </ul>
        <p>
          Depois dos 10 resultados de hoje aparecem alguns que vêm só da semântica e ficariam logo abaixo do corte.
          Marcá-los é o que permite calibrar o corte. Clicar de novo na nota escolhida apaga a nota.
        </p>
      </CardContent>
    </Card>
  )
}

function Judge({ q }: { q: string }) {
  const qc = useQueryClient()
  const r = useQuery({ queryKey: ["evalq", q], queryFn: () => api.get<EvalQuery>(`/eval/query?q=${encodeURIComponent(q)}`) })
  const [local, setLocal] = useState<Record<string, number | null>>({})
  useEffect(() => setLocal({}), [q])
  const judge = useMutation({
    mutationFn: (b: { h: EvalHit; grade: number }) =>
      api.post("/eval/judge", { q, url: b.h.url, grade: b.grade, sim: b.h.semantic, sem_only: b.h.sem_only }),
    onMutate: (b) => setLocal((m) => ({ ...m, [b.h.url]: b.grade < 0 ? null : b.grade })),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["eval"] }),
    onError: (err, b) => {
      setLocal((m) => ({ ...m, [b.h.url]: b.h.grade }))
      toast.error(err.message)
    },
  })

  if (r.isPending)
    return (
      <div className="space-y-2">
        {[0, 1, 2].map((i) => (
          <Skeleton key={i} className="h-24 w-full" />
        ))}
      </div>
    )
  if (r.isError) return <p className="text-destructive text-sm">{r.error.message}</p>
  const d = r.data
  const top = d.hits.filter((h) => !h.below)
  const below = d.hits.filter((h) => h.below)
  const done = d.hits.filter((h) => (h.url in local ? local[h.url] : h.grade) != null).length

  const row = (h: EvalHit, i: number) => {
    const g = h.url in local ? local[h.url] : h.grade
    return (
      <Card key={h.url} className="gap-2 py-3">
        <CardContent className="px-4">
          <div className="flex flex-col gap-3 sm:flex-row sm:items-start">
            <div className="min-w-0 flex-1">
              <div className="text-muted-foreground flex items-center gap-1.5 text-xs">
                {!h.below && <span className="tabular-nums">{i + 1}.</span>}
                <span className="truncate">{h.host}</span>
              </div>
              <a href={h.url} target="_blank" rel="noreferrer" className="group mt-0.5 flex items-start gap-1 font-medium hover:underline">
                <span className="line-clamp-2">{h.title || h.url}</span>
                <ExternalLink className="text-muted-foreground mt-1 size-3 shrink-0 opacity-0 group-hover:opacity-100" />
              </a>
              <p className="text-muted-foreground mt-1 line-clamp-2 text-sm" dangerouslySetInnerHTML={{ __html: h.snippet }} />
              <div className="mt-2 flex flex-wrap gap-1">
                {h.bm25 != null && <Badge variant="outline">palavras</Badge>}
                {h.semantic != null && (
                  <Badge variant="outline">
                    <Brain /> semântica {n2(h.semantic)}
                  </Badge>
                )}
                {h.below && <Badge variant="warning">abaixo do corte</Badge>}
              </div>
            </div>
            <div className="flex shrink-0 gap-1" role="group" aria-label="Nota">
              {GRADES.map((x) => (
                <Button
                  key={x.v}
                  size="sm"
                  variant={g === x.v ? "default" : "outline"}
                  className={cn("min-w-16", g === x.v && x.on)}
                  aria-pressed={g === x.v}
                  onClick={() => judge.mutate({ h, grade: g === x.v ? -1 : x.v })}
                >
                  {x.label}
                </Button>
              ))}
            </div>
          </div>
        </CardContent>
      </Card>
    )
  }

  return (
    <div className="space-y-2">
      <div className="text-muted-foreground flex flex-wrap items-center justify-between gap-2 text-sm">
        <span>
          <b className="text-foreground">{d.query}</b>
          {d.corrected_from && <> (corrigida de “{d.corrected_from}”)</>}
        </span>
        <span>
          {done} de {d.hits.length} com nota
        </span>
      </div>
      {top.length === 0 && <p className="text-muted-foreground text-sm">Nenhum resultado para esta busca.</p>}
      {top.map(row)}
      {below.length > 0 && (
        <>
          <p className="text-muted-foreground pt-3 text-xs">
            Só da semântica, entre {n2(d.floor)} e {n2(d.min_sim)}: hoje ficam de fora dos resultados
          </p>
          {below.map(row)}
        </>
      )}
    </div>
  )
}

function CalibrationCard({
  e,
  onApply,
  busy,
}: {
  e: Extract<EvalOverview, { enabled: true }>
  onApply: (v: number) => void
  busy: boolean
}) {
  const c = e.calibration
  const data = c.points.map((p) => ({ t: p.threshold, label: n2(p.threshold), kept: p.kept, precision: p.precision }))
  const rec = c.recommended
  const changed = rec != null && e.min_sim != null && Math.abs(rec - e.min_sim) >= 0.005
  return (
    <Card>
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <SlidersHorizontal className="size-4" /> Corte da semântica
        </CardTitle>
        <CardDescription>
          Resultados que vêm só da semântica: quantos passam de cada corte (barras) e a proporção de bons entre eles
          (linha). Meta: {Math.round(c.target * 100)}% bons.
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-3">
        {c.labeled === 0 ? (
          <p className="text-muted-foreground text-sm">
            Ainda sem notas em resultados só da semântica. Avalie algumas buscas, inclusive os itens “abaixo do corte”.
          </p>
        ) : (
          <div className="h-48">
            <ResponsiveContainer width="100%" height="100%">
              <ComposedChart data={data} margin={{ left: -24, right: 4, top: 8 }}>
                <CartesianGrid vertical={false} strokeDasharray="3 3" stroke="var(--border)" />
                <XAxis dataKey="label" tick={{ fontSize: 11 }} interval={4} />
                <YAxis yAxisId="n" tick={{ fontSize: 11 }} allowDecimals={false} />
                <YAxis yAxisId="p" orientation="right" domain={[0, 1]} hide />
                <Tooltip
                  contentStyle={tip}
                  formatter={(v, name) =>
                    name === "precision" ? [pc(v as number), "bons"] : [fmt(v as number), "passam do corte"]
                  }
                  labelFormatter={(l) => `corte ${l}`}
                />
                <Bar yAxisId="n" dataKey="kept" fill="var(--chart-2)" radius={[3, 3, 0, 0]} />
                <Line yAxisId="p" dataKey="precision" stroke="var(--chart-1)" strokeWidth={2} dot={false} connectNulls />
                <ReferenceLine yAxisId="p" y={c.target} stroke="var(--muted-foreground)" strokeDasharray="4 4" />
                {e.min_sim != null && (
                  <ReferenceLine yAxisId="n" x={n2(Math.round(e.min_sim * 100) / 100)} stroke="var(--foreground)" />
                )}
              </ComposedChart>
            </ResponsiveContainer>
          </div>
        )}
        <p className="text-sm">
          {c.labeled < c.min_labels ? (
            <span className="text-muted-foreground">
              {c.labeled} de {c.min_labels} notas necessárias em resultados só da semântica para recomendar um corte.
            </span>
          ) : rec == null ? (
            <span className="text-muted-foreground">Nenhum corte atinge a meta com as notas atuais.</span>
          ) : (
            <>
              Recomendado: <b>{n2(rec)}</b>, o menor corte com pelo menos {Math.round(c.target * 100)}% de resultados bons.
              {!changed && <span className="text-muted-foreground"> É o valor atual.</span>}
            </>
          )}
        </p>
        {changed && (
          <Button onClick={() => onApply(rec!)} disabled={busy || !e.can_set_min_sim} className="w-full">
            {busy && <Loader2 className="animate-spin" />} Aplicar {n2(rec)} (hoje {n2(e.min_sim)})
          </Button>
        )}
        {changed && !e.can_set_min_sim && (
          <p className="text-muted-foreground text-xs">Só dá para aplicar com o crawler e a semântica rodando neste processo.</p>
        )}
        {e.can_set_min_sim && <ManualMinSim current={e.min_sim} onApply={onApply} busy={busy} />}
      </CardContent>
    </Card>
  )
}

function ManualMinSim({ current, onApply, busy }: { current: number | null; onApply: (v: number) => void; busy: boolean }) {
  const [v, setV] = useState(current != null ? current.toFixed(2) : "")
  const num = Number(v.replace(",", "."))
  const valid = Number.isFinite(num) && num >= 0.5 && num <= 0.99
  return (
    <form
      className="flex items-center gap-2 border-t pt-3"
      onSubmit={(ev) => {
        ev.preventDefault()
        if (valid) onApply(num)
      }}
    >
      <label htmlFor="minsim" className="text-muted-foreground shrink-0 text-sm">
        Outro valor
      </label>
      <Input
        id="minsim"
        inputMode="decimal"
        value={v}
        onChange={(ev) => setV(ev.target.value)}
        className="h-8 w-20"
        aria-invalid={!valid}
      />
      <Button type="submit" size="sm" variant="outline" disabled={busy || !valid || (current != null && Math.abs(num - current) < 0.005)}>
        Aplicar
      </Button>
    </form>
  )
}

function HistoryCard({ runs }: { runs: Extract<EvalOverview, { enabled: true }>["runs"] }) {
  const data = [...runs].reverse().map((r) => ({ label: when(r.ts), ndcg: r.ndcg, version: r.version }))
  return (
    <Card>
      <CardHeader>
        <CardTitle>Histórico da nota</CardTitle>
        <CardDescription>Calculada a cada deploy e quando você pede</CardDescription>
      </CardHeader>
      <CardContent>
        <div className="h-36">
          <ResponsiveContainer width="100%" height="100%">
            <LineChart data={data} margin={{ left: -24, right: 4, top: 8 }}>
              <CartesianGrid vertical={false} strokeDasharray="3 3" stroke="var(--border)" />
              <XAxis dataKey="label" tick={{ fontSize: 11 }} minTickGap={24} />
              <YAxis domain={[0, 1]} tick={{ fontSize: 11 }} />
              <Tooltip
                contentStyle={tip}
                formatter={(v) => [n2(v as number), "NDCG@10"]}
                labelFormatter={(l, p) => `${l} · ${p?.[0]?.payload?.version ?? ""}`}
              />
              <Line dataKey="ndcg" stroke="var(--chart-1)" strokeWidth={2} dot={{ r: 2 }} />
            </LineChart>
          </ResponsiveContainer>
        </div>
      </CardContent>
    </Card>
  )
}
