import { useState } from "react"
import { Link } from "react-router"
import { useQuery } from "@tanstack/react-query"
import { Area, AreaChart, Bar, BarChart, CartesianGrid, ResponsiveContainer, Tooltip, XAxis, YAxis } from "recharts"
import { Brain, Database, MousePointerClick, Search, SearchX } from "lucide-react"
import { api, type SearchesReport } from "@/lib/api"
import { fmt, pct } from "@/lib/utils"
import { PageHeader } from "@/components/layout"
import { StatCard } from "@/components/stat-card"
import { Badge } from "@/components/ui/badge"
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs"

const tip = { background: "var(--popover)", border: "1px solid var(--border)", borderRadius: 8, fontSize: 12 }
const dayLabel = (d: string) => d.slice(8, 10) + "/" + d.slice(5, 7)
const debugLink = (q: string) => (
  <Link to={`/depurar?q=${encodeURIComponent(q)}`} className="hover:underline">
    {q}
  </Link>
)

export default function SearchesPage() {
  const [days, setDays] = useState("7")
  const r = useQuery({
    queryKey: ["searches", days],
    queryFn: () => api.get<SearchesReport>(`/searches?days=${days}`),
    refetchInterval: 60_000,
  })

  const header = (
    <PageHeader title="Buscas" description="O que as pessoas procuram e onde clicam">
      <Tabs value={days} onValueChange={setDays}>
        <TabsList>
          {["1", "7", "30", "90"].map((d) => (
            <TabsTrigger key={d} value={d}>
              {d}d
            </TabsTrigger>
          ))}
        </TabsList>
      </Tabs>
    </PageHeader>
  )

  if (r.isError) {
    return (
      <>
        {header}
        <Card>
          <CardContent className="text-destructive text-sm">{r.error.message}</CardContent>
        </Card>
      </>
    )
  }
  const d = r.data
  if (d && !d.enabled) {
    return (
      <>
        {header}
        <Card>
          <CardHeader>
            <CardTitle className="flex items-center gap-2">
              <Database className="size-4" /> ClickHouse não configurado
            </CardTitle>
            <CardDescription>
              Os relatórios de buscas e cliques usam o ClickHouse. Defina <code>CLICKHOUSE_URL</code> e as tabelas são
              criadas sozinhas.
            </CardDescription>
          </CardHeader>
        </Card>
      </>
    )
  }
  const t = d?.enabled ? d.totals : undefined
  const loading = r.isPending

  return (
    <>
      {header}
      <div className="grid grid-cols-2 gap-3 sm:gap-4 xl:grid-cols-4">
        <StatCard title="Buscas" value={fmt(t?.searches)} hint={`${fmt(t?.unique)} distintas`} icon={Search} loading={loading} />
        <StatCard
          title="Sem resultado"
          value={t ? pct(t.zero, t.searches) : "—"}
          hint={`${fmt(t?.zero)} buscas`}
          icon={SearchX}
          tone={t && t.searches && t.zero / t.searches > 0.2 ? "destructive" : undefined}
          loading={loading}
        />
        <StatCard
          title="Cliques"
          value={fmt(t?.clicks)}
          hint={t ? `CTR geral ${pct(Math.min(t.clicks, t.searches), t.searches)}` : ""}
          icon={MousePointerClick}
          loading={loading}
        />
        <StatCard
          title="Com semântica"
          value={t ? pct(t.semantic, t.searches) : "—"}
          hint="buscas em que a semântica participou"
          icon={Brain}
          loading={loading}
        />
      </div>

      {d?.enabled && (
        <>
          <div className="mt-4 grid gap-4 lg:grid-cols-7">
            <Card className="lg:col-span-4">
              <CardHeader>
                <CardTitle>Buscas e cliques por dia</CardTitle>
                <CardDescription>Últimos {d.days} dias (horário de Brasília)</CardDescription>
              </CardHeader>
              <CardContent className="h-64 px-2 sm:px-6">
                <ResponsiveContainer width="100%" height="100%">
                  <AreaChart data={d.daily} margin={{ left: -20, right: 8, top: 8 }}>
                    <defs>
                      <linearGradient id="gs" x1="0" y1="0" x2="0" y2="1">
                        <stop offset="5%" stopColor="var(--chart-1)" stopOpacity={0.45} />
                        <stop offset="95%" stopColor="var(--chart-1)" stopOpacity={0.05} />
                      </linearGradient>
                      <linearGradient id="gc" x1="0" y1="0" x2="0" y2="1">
                        <stop offset="5%" stopColor="var(--chart-2)" stopOpacity={0.45} />
                        <stop offset="95%" stopColor="var(--chart-2)" stopOpacity={0.05} />
                      </linearGradient>
                    </defs>
                    <CartesianGrid vertical={false} stroke="var(--border)" />
                    <XAxis dataKey="day" tickFormatter={dayLabel} tickLine={false} axisLine={false} minTickGap={24} fontSize={12} stroke="var(--muted-foreground)" />
                    <YAxis tickLine={false} axisLine={false} fontSize={12} stroke="var(--muted-foreground)" allowDecimals={false} />
                    <Tooltip contentStyle={tip} labelFormatter={(l) => dayLabel(String(l))} />
                    <Area type="monotone" dataKey="searches" name="Buscas" stroke="var(--chart-1)" strokeWidth={2} fill="url(#gs)" />
                    <Area type="monotone" dataKey="clicks" name="Cliques" stroke="var(--chart-2)" strokeWidth={2} fill="url(#gc)" />
                  </AreaChart>
                </ResponsiveContainer>
              </CardContent>
            </Card>
            <Card className="lg:col-span-3">
              <CardHeader>
                <CardTitle>Cliques por posição</CardTitle>
                <CardDescription>Em qual resultado as pessoas clicam</CardDescription>
              </CardHeader>
              <CardContent className="h-64 px-2 sm:px-6">
                {d.positions.length === 0 ? (
                  <p className="text-muted-foreground flex h-full items-center justify-center text-sm">Nenhum clique no período.</p>
                ) : (
                  <ResponsiveContainer width="100%" height="100%">
                    <BarChart data={d.positions} margin={{ left: -20, right: 8, top: 8 }}>
                      <CartesianGrid vertical={false} stroke="var(--border)" />
                      <XAxis dataKey="position" tickFormatter={(p) => `${p}º`} tickLine={false} axisLine={false} fontSize={12} stroke="var(--muted-foreground)" />
                      <YAxis tickLine={false} axisLine={false} fontSize={12} stroke="var(--muted-foreground)" allowDecimals={false} />
                      <Tooltip contentStyle={tip} cursor={{ fill: "var(--muted)" }} labelFormatter={(p) => `${p}º resultado`} />
                      <Bar dataKey="clicks" name="Cliques" fill="var(--chart-3)" radius={[4, 4, 0, 0]} />
                    </BarChart>
                  </ResponsiveContainer>
                )}
              </CardContent>
            </Card>
          </div>

          <div className="mt-4 grid gap-4 lg:grid-cols-7">
            <Card className="lg:col-span-4">
              <CardHeader>
                <CardTitle>Mais buscadas</CardTitle>
                <CardDescription>Clique numa busca para ver o ranking dela</CardDescription>
              </CardHeader>
              <CardContent>
                {d.top.length === 0 ? (
                  <p className="text-muted-foreground text-sm">Nada no período.</p>
                ) : (
                  <Table>
                    <TableHeader>
                      <TableRow>
                        <TableHead>Busca</TableHead>
                        <TableHead className="text-right">Vezes</TableHead>
                        <TableHead className="hidden text-right sm:table-cell">Resultados</TableHead>
                        <TableHead className="text-right">CTR</TableHead>
                      </TableRow>
                    </TableHeader>
                    <TableBody>
                      {d.top.map((q) => (
                        <TableRow key={q.query}>
                          <TableCell className="max-w-52 truncate">{debugLink(q.query)}</TableCell>
                          <TableCell className="text-right tabular-nums">{fmt(q.count)}</TableCell>
                          <TableCell className="hidden text-right tabular-nums sm:table-cell">{fmt(q.results)}</TableCell>
                          <TableCell className="text-right tabular-nums">{pct(Math.min(q.clicks, q.count), q.count)}</TableCell>
                        </TableRow>
                      ))}
                    </TableBody>
                  </Table>
                )}
              </CardContent>
            </Card>
            <Card className="lg:col-span-3">
              <CardHeader>
                <CardTitle>Sem resultado</CardTitle>
                <CardDescription>Boas candidatas a novas sementes</CardDescription>
              </CardHeader>
              <CardContent>
                {d.zero.length === 0 ? (
                  <p className="text-muted-foreground text-sm">Toda busca encontrou algo. 🎉</p>
                ) : (
                  <ul className="divide-y">
                    {d.zero.map((q) => (
                      <li key={q.query} className="flex items-center justify-between gap-3 py-2 text-sm">
                        <span className="truncate">{debugLink(q.query)}</span>
                        <Badge variant="secondary">{fmt(q.count)}</Badge>
                      </li>
                    ))}
                  </ul>
                )}
              </CardContent>
            </Card>
          </div>

          <Card className="mt-4">
            <CardHeader>
              <CardTitle>Últimas buscas</CardTitle>
            </CardHeader>
            <CardContent>
              {d.recent.length === 0 ? (
                <p className="text-muted-foreground text-sm">Nenhuma busca ainda.</p>
              ) : (
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>Quando</TableHead>
                      <TableHead>Busca</TableHead>
                      <TableHead className="text-right">Resultados</TableHead>
                      <TableHead className="hidden text-right sm:table-cell">Tempo</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {d.recent.map((q, i) => (
                      <TableRow key={i}>
                        <TableCell className="text-muted-foreground whitespace-nowrap tabular-nums">
                          {q.ts.slice(8, 10)}/{q.ts.slice(5, 7)} {q.ts.slice(11, 16)}
                        </TableCell>
                        <TableCell className="max-w-64 truncate">
                          {debugLink(q.query)}
                          {q.semantic && <Brain className="text-muted-foreground ml-1.5 inline size-3" />}
                        </TableCell>
                        <TableCell className="text-right tabular-nums">
                          {q.results === 0 ? <Badge variant="destructive">0</Badge> : fmt(q.results)}
                        </TableCell>
                        <TableCell className="text-muted-foreground hidden text-right tabular-nums sm:table-cell">{q.took_ms} ms</TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              )}
            </CardContent>
          </Card>
        </>
      )}
    </>
  )
}
