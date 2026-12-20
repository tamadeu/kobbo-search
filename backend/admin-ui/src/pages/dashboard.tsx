import { useEffect, useRef, useState } from "react"
import { Link } from "react-router"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Area, AreaChart, CartesianGrid, ResponsiveContainer, Tooltip, XAxis, YAxis } from "recharts"
import { toast } from "sonner"
import {
  AlertTriangle,
  BellRing,
  BookA,
  Brain,
  Clock,
  Database,
  FileArchive,
  Gauge,
  HardDriveUpload,
  Library,
  Layers,
  Loader2,
  MoreHorizontal,
  Pause,
  Play,
  Plus,
  RefreshCw,
  Server,
  Sparkles,
  Trash2,
  Zap,
  Sprout,
} from "lucide-react"
import { api, type ActionResult, type Config, type Fetch, type Me, type Stats } from "@/lib/api"
import { fmt, fmtBytes, fmtDuration } from "@/lib/utils"
import { PageHeader } from "@/components/layout"
import { StatCard } from "@/components/stat-card"
import { ActivityList } from "@/components/activity-list"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { Input } from "@/components/ui/input"
import { Progress } from "@/components/ui/progress"
import { Textarea } from "@/components/ui/textarea"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"

type Point = { t: string; rate: number }

/** Ritmo instantâneo calculado a partir das amostras do painel (últimos ~5 min). */
function useRateHistory(stats?: Stats, updatedAt?: number) {
  const last = useRef<{ at: number; pages: number } | null>(null)
  const [points, setPoints] = useState<Point[]>([])
  useEffect(() => {
    if (stats?.pages == null) return
    const now = Date.now()
    const prev = last.current
    last.current = { at: now, pages: stats.pages }
    if (!prev || stats.pages < prev.pages) return
    const secs = (now - prev.at) / 1000
    if (secs < 1) return
    // uma amostra a cada atualização, mesmo com o crawl parado (ritmo 0)
    const rate = (stats.pages - prev.pages) / secs
    const t = new Date(now).toLocaleTimeString("pt-BR", { hour: "2-digit", minute: "2-digit", second: "2-digit" })
    setPoints((p) => [...p.slice(-59), { t, rate: Math.round(rate * 10) / 10 }])
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [updatedAt])
  return points
}

function useAction() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (v: { op: string; text?: string }) => api.post<ActionResult>("/action", v),
    onSuccess: (r) => {
      toast.success(r.message)
      qc.invalidateQueries({ queryKey: ["stats"] })
      qc.invalidateQueries({ queryKey: ["activity"] })
    },
    onError: (e) => toast.error(e.message),
  })
}

export default function DashboardPage({ me }: { me: Me }) {
  const stats = useQuery({ queryKey: ["stats"], queryFn: () => api.get<Stats>("/stats"), refetchInterval: 5000 })
  const s = stats.data
  if (me.mode === "serve") return <ServeDashboard s={s} />
  return <CrawlDashboard s={s} loading={stats.isPending} updatedAt={stats.dataUpdatedAt} />
}

function ServeDashboard({ s }: { s?: Stats }) {
  const action = useAction()
  return (
    <>
      <PageHeader title="Painel" description="Este processo roda só a busca (kobbo-search serve)" />
      <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
        <StatCard title="No índice" value={fmt(s?.index_docs)} hint="documentos" icon={Database} loading={!s} />
      </div>
      <AlertsBanner s={s} onTest={() => action.mutate({ op: "alert_test" })} busy={action.isPending} />
      <div className="mt-4 max-w-xl">
        <EntitiesCard s={s} onRun={() => action.mutate({ op: "entities_import" })} busy={action.isPending} />
      </div>
      <p className="text-muted-foreground mt-6 text-sm">
        Os controles do crawler aparecem quando a busca roda dentro do <code>crawl</code> (variável{" "}
        <code>HTTP_ADDR</code>).
      </p>
    </>
  )
}

function CrawlDashboard({ s, loading, updatedAt }: { s?: Stats; loading: boolean; updatedAt: number }) {
  const action = useAction()
  const config = useQuery({ queryKey: ["config"], queryFn: () => api.get<Config>("/config") })
  const activity = useQuery({
    queryKey: ["activity", "recent"],
    queryFn: () => api.get<Fetch[]>("/activity?limit=8"),
    refetchInterval: 5000,
  })
  const points = useRateHistory(s, updatedAt)
  const [seeds, setSeeds] = useState("")
  const [removeUrl, setRemoveUrl] = useState("")
  const run = (op: string, text?: string, after?: () => void) =>
    action.mutate({ op, text }, { onSuccess: () => after?.() })
  const busy = action.isPending
  const semanticReady = s?.semantic_status === "pronta"
  const embedTotal = (s?.vectors ?? 0) + (s?.embed_queue ?? 0)

  return (
    <>
      <PageHeader title="Painel" description="Crawler, índice e busca em tempo real">
        {s && (
          <Badge variant={s.paused ? "warning" : "success"} className="h-7 px-2.5">
            <span className={`size-1.5 rounded-full ${s.paused ? "bg-warning" : "bg-success animate-pulse"}`} />
            {s.paused ? "Pausado" : "Rodando"}
          </Badge>
        )}
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button variant="outline" disabled={busy}>
              <MoreHorizontal /> Ações
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="w-60">
            <DropdownMenuItem disabled={!s?.clickhouse_enabled} onSelect={() => run("rank")}>
              <RefreshCw /> Recalcular HostRank
            </DropdownMenuItem>
            <DropdownMenuItem onSelect={() => run("commit")}>
              <Database /> Commit do índice
            </DropdownMenuItem>
            <DropdownMenuItem disabled={!semanticReady} onSelect={() => run("reembed")}>
              <Sparkles /> Gerar embeddings de tudo
            </DropdownMenuItem>
            <DropdownMenuItem disabled={!s?.backup_enabled || s?.backup?.running} onSelect={() => run("backup")}>
              <HardDriveUpload /> Fazer backup agora
            </DropdownMenuItem>
            <DropdownMenuItem disabled={!s?.alerts?.webhook} onSelect={() => run("alert_test")}>
              <BellRing /> Enviar alerta de teste
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
        {s?.paused ? (
          <Button onClick={() => run("resume")} disabled={busy}>
            {busy ? <Loader2 className="animate-spin" /> : <Play />} Retomar crawl
          </Button>
        ) : (
          <Button onClick={() => run("pause")} disabled={busy || !s}>
            {busy ? <Loader2 className="animate-spin" /> : <Pause />} Pausar crawl
          </Button>
        )}
      </PageHeader>

      <AlertsBanner s={s} />

      <div className="grid grid-cols-2 gap-3 sm:gap-4 xl:grid-cols-4">
        <StatCard title="No índice" value={fmt(s?.index_docs)} hint="documentos" icon={Database} loading={loading} />
        <StatCard
          title="Páginas buscadas"
          value={fmt(s?.pages)}
          hint={
            s?.not_modified
              ? `${fmt(s?.indexed)} indexadas · ${fmt(s.not_modified)} sem mudança (${fmtBytes(s.bytes_saved)} poupados)`
              : `${fmt(s?.indexed)} indexadas nesta execução`
          }
          icon={Layers}
          loading={loading}
        />
        <StatCard
          title="Ritmo médio"
          value={`${(s?.pages_per_sec ?? 0).toFixed(1).replace(".", ",")}/s`}
          hint={`no ar há ${fmtDuration(s?.uptime_secs)}`}
          icon={Gauge}
          loading={loading}
        />
        <StatCard
          title="Erros"
          value={fmt(s?.errors)}
          hint="robots, rede, não-HTML"
          icon={AlertTriangle}
          tone={s?.errors ? "destructive" : undefined}
          loading={loading}
        />
        <StatCard
          title="Fronteira"
          value={s?.frontier_total == null ? "calculando…" : fmt(s.frontier_total)}
          hint={priorityHint(s?.frontier_buckets)}
          icon={Server}
          loading={loading}
        />
        <StatCard
          title="Prontas agora"
          value={s?.frontier_ready == null ? "calculando…" : fmt(s.frontier_ready)}
          hint="o resto está agendado"
          icon={Clock}
          loading={loading}
        />
        <StatCard
          title="Em andamento"
          value={`${fmt(s?.in_flight)} / ${fmt(s?.max_concurrency)}`}
          hint="requisições simultâneas"
          icon={Zap}
          loading={loading}
        />
        <StatCard
          title="WARC pendentes"
          value={`${fmt(s?.warc_pending_files)} arq.`}
          hint={s?.s3_enabled ? `${fmtBytes(s?.warc_pending_bytes)} aguardando upload` : "upload para S3 desligado"}
          icon={FileArchive}
          loading={loading}
        />
      </div>

      <div className="mt-4 grid gap-4 lg:grid-cols-7">
        <Card className="lg:col-span-4">
          <CardHeader>
            <CardTitle>Ritmo do crawl</CardTitle>
            <CardDescription>Páginas por segundo, atualizado a cada 5 s</CardDescription>
          </CardHeader>
          <CardContent className="h-56 px-2 sm:px-6">
            {points.length < 2 ? (
              <div className="text-muted-foreground flex h-full items-center justify-center text-sm">
                Coletando amostras…
              </div>
            ) : (
              <ResponsiveContainer width="100%" height="100%">
                <AreaChart data={points} margin={{ left: -20, right: 8, top: 8 }}>
                  <defs>
                    <linearGradient id="rate" x1="0" y1="0" x2="0" y2="1">
                      <stop offset="5%" stopColor="var(--chart-2)" stopOpacity={0.5} />
                      <stop offset="95%" stopColor="var(--chart-2)" stopOpacity={0.05} />
                    </linearGradient>
                  </defs>
                  <CartesianGrid vertical={false} stroke="var(--border)" />
                  <XAxis dataKey="t" tickLine={false} axisLine={false} minTickGap={40} fontSize={12} stroke="var(--muted-foreground)" />
                  <YAxis tickLine={false} axisLine={false} fontSize={12} stroke="var(--muted-foreground)" allowDecimals />
                  <Tooltip
                    contentStyle={{ background: "var(--popover)", border: "1px solid var(--border)", borderRadius: 8, fontSize: 12 }}
                    formatter={(v) => [`${v} páginas/s`, "Ritmo"]}
                  />
                  <Area type="monotone" dataKey="rate" stroke="var(--chart-2)" strokeWidth={2} fill="url(#rate)" isAnimationActive={false} />
                </AreaChart>
              </ResponsiveContainer>
            )}
          </CardContent>
        </Card>

        <div className="grid gap-4 lg:col-span-3">
        <Card>
          <CardHeader>
            <CardTitle className="flex items-center gap-2">
              <Brain className="size-4" /> Busca semântica
            </CardTitle>
            <CardDescription>multilingual-e5-small rodando no próprio servidor</CardDescription>
            <CardAction>
              <Badge variant={semanticReady ? "success" : s?.semantic_status?.startsWith("erro") ? "destructive" : "secondary"}>
                {s?.semantic_status ?? "—"}
              </Badge>
            </CardAction>
          </CardHeader>
          <CardContent className="grid gap-5">
            <div className="grid gap-2">
              <div className="flex items-baseline justify-between text-sm">
                <span className="text-muted-foreground">Páginas com embedding</span>
                <span className="font-medium tabular-nums">
                  {fmt(s?.vectors)} <span className="text-muted-foreground">/ {fmt(embedTotal)}</span>
                </span>
              </div>
              <Progress value={embedTotal ? ((s?.vectors ?? 0) * 100) / embedTotal : 0} />
            </div>
            <div className="grid grid-cols-3 gap-3 text-sm">
              <div>
                <div className="text-muted-foreground text-xs">Na fila</div>
                <div className="text-lg font-semibold tabular-nums">{fmt(s?.embed_queue)}</div>
              </div>
              <div>
                <div className="text-muted-foreground text-xs">Gerados agora</div>
                <div className="text-lg font-semibold tabular-nums">{fmt(s?.embedded)}</div>
              </div>
              <div>
                <div className="text-muted-foreground flex items-center gap-1 text-xs">
                  <BookA className="size-3" /> Vocabulário
                </div>
                <div className="text-lg font-semibold tabular-nums">{fmt(s?.vocab_words)}</div>
              </div>
            </div>
          </CardContent>
        </Card>
        <BackupCard s={s} onRun={() => run("backup")} busy={busy} />
        <EntitiesCard s={s} onRun={() => run("entities_import")} busy={busy} />
        <CommonCrawlCard
          s={s}
          onRun={(text) => run("commoncrawl", text)}
          onCancel={() => run("commoncrawl_cancel")}
          busy={busy}
        />
        </div>
      </div>

      <div className="mt-4 grid gap-4 md:grid-cols-2">
        <Card>
          <CardHeader>
            <CardTitle>Adicionar sementes</CardTitle>
            <CardDescription>Uma URL por linha. URLs já vistas são ignoradas.</CardDescription>
          </CardHeader>
          <CardContent className="grid gap-3">
            <Textarea
              rows={4}
              placeholder={"https://site.com.br/\nhttps://outro.com.br/blog"}
              value={seeds}
              onChange={(e) => setSeeds(e.target.value)}
            />
            <Button className="w-fit" disabled={busy || !seeds.trim()} onClick={() => run("seeds", seeds, () => setSeeds(""))}>
              <Plus /> Adicionar
            </Button>
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle>Remover URL do índice</CardTitle>
            <CardDescription>
              Para tirar um site inteiro, bloqueie o domínio em{" "}
              <Link to="/hosts" className="text-foreground underline underline-offset-4">
                Hosts
              </Link>
              .
            </CardDescription>
          </CardHeader>
          <CardContent className="grid gap-3">
            <Input placeholder="https://site.com.br/pagina" value={removeUrl} onChange={(e) => setRemoveUrl(e.target.value)} />
            <Button
              variant="destructive"
              className="w-fit"
              disabled={busy || !removeUrl.trim()}
              onClick={() => run("remove_url", removeUrl, () => setRemoveUrl(""))}
            >
              <Trash2 /> Remover
            </Button>
          </CardContent>
        </Card>
      </div>

      <div className="mt-4 grid gap-4 lg:grid-cols-7">
        <Card className="lg:col-span-4">
          <CardHeader>
            <CardTitle>Atividade recente</CardTitle>
            <CardDescription>Últimas páginas buscadas</CardDescription>
            <CardAction>
              <Button variant="ghost" size="sm" asChild>
                <Link to="/atividade">Ver tudo</Link>
              </Button>
            </CardAction>
          </CardHeader>
          <CardContent>
            <ActivityList items={activity.data ?? []} />
          </CardContent>
        </Card>
        <Card className="lg:col-span-3">
          <CardHeader>
            <CardTitle>Configuração</CardTitle>
            <CardDescription>Definida pelas variáveis de ambiente</CardDescription>
          </CardHeader>
          <CardContent>
            {config.data && (
              <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-2.5 text-sm">
                {(
                  [
                    ["User-Agent", config.data.user_agent],
                    ["Concorrência", config.data.max_concurrency],
                    ["Intervalo por host", `${config.data.per_host_delay_ms} ms`],
                    ["Profundidade", config.data.max_depth],
                    ["Escopo", config.data.allowed_host_suffixes.join(", ") || "qualquer host"],
                    [
                      "Recrawl",
                      `${config.data.recrawl_days} dias (${config.data.recrawl_min_days}–${config.data.recrawl_max_days})`,
                    ],
                    ["Sitemaps", config.data.follow_sitemaps ? "sim" : "não"],
                    ["WARC → S3", s?.s3_enabled ? config.data.s3_bucket : "desligado"],
                    [
                      "ClickHouse",
                      s?.clickhouse_enabled ? `HostRank a cada ${Math.round(config.data.rank_every_secs / 3600)} h` : "desligado",
                    ],
                    ["Dados", config.data.data_dir],
                  ] as [string, React.ReactNode][]
                ).map(([k, v]) => (
                  <div key={k} className="contents">
                    <dt className="text-muted-foreground">{k}</dt>
                    <dd className="min-w-0 break-words">{v}</dd>
                  </div>
                ))}
              </dl>
            )}
          </CardContent>
        </Card>
      </div>
    </>
  )
}

/** Alertas ativos (o monitor confere a cada minuto) e aviso quando não há webhook. */
function AlertsBanner({ s, onTest, busy }: { s?: Stats; onTest?: () => void; busy?: boolean }) {
  const a = s?.alerts
  if (!a) return null
  if (a.active.length === 0) {
    if (a.webhook && !onTest) return null
    return (
      <p className="text-muted-foreground mb-4 flex flex-wrap items-center gap-2 text-sm">
        <BellRing className="size-4" />
        {a.webhook ? (
          <>
            Nenhum alerta ativo.
            <Button variant="link" className="h-auto p-0" onClick={onTest} disabled={busy}>
              Enviar alerta de teste
            </Button>
          </>
        ) : (
          <>
            Alertas só no log. Defina <code>ALERT_WEBHOOK_URL</code> para receber avisos no Discord, Slack,
            Telegram ou ntfy.
          </>
        )}
      </p>
    )
  }
  return (
    <div role="alert" className="border-destructive/40 bg-destructive/5 mb-4 rounded-xl border p-4">
      <div className="text-destructive flex items-center gap-2 text-sm font-medium">
        <AlertTriangle className="size-4" />
        {a.active.length === 1 ? "1 alerta ativo" : `${a.active.length} alertas ativos`}
      </div>
      <ul className="mt-2 space-y-1.5 text-sm">
        {a.active.map((x) => (
          <li key={x.kind}>
            <span className="font-medium">{x.title}</span>
            <span className="text-muted-foreground">
              {" "}
              · desde{" "}
              {new Date(x.since).toLocaleString("pt-BR", {
                day: "2-digit",
                month: "2-digit",
                hour: "2-digit",
                minute: "2-digit",
              })}{" "}
              · {x.detail}
            </span>
          </li>
        ))}
      </ul>
    </div>
  )
}

function EntitiesCard({ s, onRun, busy }: { s?: Stats; onRun: () => void; busy: boolean }) {
  const e = s?.entities
  if (!e) return null
  const pct = e.total_bytes ? Math.min(100, (e.bytes * 100) / e.total_bytes) : 0
  const when = e.imported_at
    ? new Date(e.imported_at).toLocaleString("pt-BR", { day: "2-digit", month: "2-digit", year: "numeric" })
    : null
  const start = () => {
    if (
      window.confirm(
        "Importar por aqui? Leva algumas horas e um deploy no meio interrompe a importação (ela recomeça do zero). O recomendado é o serviço separado `entities worker` no Dokploy (veja o README). Importar assim mesmo?"
      )
    )
      onRun()
  }
  return (
    <Card className="gap-3 py-5">
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <Library className="size-4" /> Painel de entidades
        </CardTitle>
        <CardDescription>Fichas do Wikidata ao lado dos resultados</CardDescription>
        <CardAction>
          {e.running ? (
            <Badge variant="secondary">
              <Loader2 className="animate-spin" /> {e.external ? "importando no worker" : "importando"}
            </Badge>
          ) : e.available ? (
            <Badge variant="success">{fmt(e.count)} fichas</Badge>
          ) : (
            <Badge variant="secondary">não importado</Badge>
          )}
        </CardAction>
      </CardHeader>
      <CardContent className="grid gap-3 text-sm">
        {e.running && (
          <div className="grid gap-2">
            <div className="text-muted-foreground flex justify-between gap-2 text-xs">
              <span className="truncate">{e.phase}</span>
              <span className="tabular-nums">
                {fmtBytes(e.bytes)}
                {e.total_bytes ? ` de ${fmtBytes(e.total_bytes)}` : ""}
              </span>
            </div>
            <Progress value={pct} />
            <div className="text-muted-foreground text-xs tabular-nums">
              {fmt(e.lines)} linhas lidas · {fmt(e.kept)} fichas
            </div>
          </div>
        )}
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="text-muted-foreground min-w-0">
            {!e.running && e.error ? (
              <span className="text-destructive line-clamp-2 break-words">{e.error}</span>
            ) : when ? (
              <>
                Importado em <span className="text-foreground">{when}</span>
                {e.refresh_days > 0 && <> · o worker atualiza a cada {e.refresh_days} dias</>}
                {e.s3_copy && <> · cópia no S3</>}
              </>
            ) : (
              "Ainda sem base. A primeira importação leva algumas horas."
            )}
          </div>
          <Button variant="outline" size="sm" disabled={e.running || busy} onClick={start}>
            {e.available ? "Atualizar" : "Importar"}
          </Button>
        </div>
      </CardContent>
    </Card>
  )
}

function CommonCrawlCard({
  s,
  onRun,
  onCancel,
  busy,
}: {
  s?: Stats
  onRun: (text: string) => void
  onCancel: () => void
  busy: boolean
}) {
  const c = s?.commoncrawl
  const [limit, setLimit] = useState("200000")
  const pct = c?.limit ? Math.min(100, (c.matched * 100) / c.limit) : 0
  const when = c?.finished_at
    ? new Date(c.finished_at).toLocaleString("pt-BR", { day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" })
    : null
  return (
    <Card className="gap-3 py-5">
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <Sprout className="size-4" /> Semente pelo Common Crawl
        </CardTitle>
        <CardDescription>Domínios .br mais linkados da web, direto na fila</CardDescription>
        <CardAction>
          {c?.running ? (
            <Badge variant="secondary">
              <Loader2 className="animate-spin" /> importando
            </Badge>
          ) : c?.finished_at && !c.error ? (
            <Badge variant="success">{fmt(c.added)} novos</Badge>
          ) : null}
        </CardAction>
      </CardHeader>
      <CardContent className="grid gap-3 text-sm">
        {c?.running && (
          <div className="grid gap-2">
            <Progress value={pct} />
            <div className="text-muted-foreground text-xs tabular-nums">
              {fmt(c.scanned)} linhas lidas · {fmt(c.matched)} de {fmt(c.limit)} domínios · {fmt(c.added)} novos ·{" "}
              {fmt(c.known)} já conhecidos
            </div>
          </div>
        )}
        {!c?.running && c?.error && <span className="text-destructive line-clamp-2 break-words">{c.error}</span>}
        {!c?.running && when && !c?.error && (
          <span className="text-muted-foreground">
            {c?.release} · {fmt(c?.added)} novos, {fmt(c?.known)} já conhecidos · em {when}
          </span>
        )}
        <div className="flex items-center gap-2">
          {c?.running ? (
            <Button variant="outline" size="sm" disabled={busy} onClick={onCancel}>
              Cancelar
            </Button>
          ) : (
            <>
              <Input
                className="h-8 w-32"
                inputMode="numeric"
                value={limit}
                onChange={(e) => setLimit(e.target.value.replace(/\D/g, ""))}
                aria-label="Quantidade de domínios"
              />
              <span className="text-muted-foreground flex-1 text-xs">domínios</span>
              <Button variant="outline" size="sm" disabled={busy || !limit} onClick={() => onRun(limit)}>
                Importar
              </Button>
            </>
          )}
        </div>
      </CardContent>
    </Card>
  )
}

function BackupCard({ s, onRun, busy }: { s?: Stats; onRun: () => void; busy: boolean }) {
  const b = s?.backup
  const when = b?.last_at
    ? new Date(b.last_at).toLocaleString("pt-BR", { day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" })
    : null
  return (
    <Card className="gap-3 py-5">
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <HardDriveUpload className="size-4" /> Backup
        </CardTitle>
        <CardDescription>
          {s?.backup_enabled ? "Cópia diária do /data no RustFS, últimos 7 mantidos" : "Desligado: configure o S3 (RustFS)"}
        </CardDescription>
        <CardAction>
          {b?.running ? (
            <Badge variant="secondary">
              <Loader2 className="animate-spin" /> em andamento
            </Badge>
          ) : b?.last_ok === true ? (
            <Badge variant="success">ok</Badge>
          ) : b?.last_ok === false ? (
            <Badge variant="destructive">falhou</Badge>
          ) : (
            <Badge variant="secondary">nenhum ainda</Badge>
          )}
        </CardAction>
      </CardHeader>
      <CardContent className="flex flex-wrap items-center justify-between gap-3 text-sm">
        <div className="text-muted-foreground min-w-0">
          {b?.last_ok === false && b.last_error ? (
            <span className="text-destructive line-clamp-2 break-words">{b.last_error}</span>
          ) : when ? (
            <>
              Último: <span className="text-foreground">{when}</span>
              {b?.last_bytes != null && <> · {fmtBytes(b.last_bytes)}</>}
            </>
          ) : (
            "O primeiro roda 30 min depois de o serviço subir."
          )}
        </div>
        <Button variant="outline" size="sm" disabled={!s?.backup_enabled || b?.running || busy} onClick={onRun}>
          Fazer agora
        </Button>
      </CardContent>
    </Card>
  )
}

/** Fila por prioridade: alta (faixas 0–2), média (3–4), baixa (5–7). */
function priorityHint(b?: number[]) {
  if (!b || b.length < 8) return "URLs na fila"
  const sum = (from: number, to: number) => b.slice(from, to + 1).reduce((a, x) => a + x, 0)
  return `alta ${fmt(sum(0, 2))} · média ${fmt(sum(3, 4))} · baixa ${fmt(sum(5, 7))}`
}
