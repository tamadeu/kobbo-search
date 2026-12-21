import { useState } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"
import { ExternalLink, Globe2, Loader2, Search } from "lucide-react"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { Input } from "@/components/ui/input"
import { Progress } from "@/components/ui/progress"
import { api, type Stats } from "@/lib/api"
import { cn, fmt } from "@/lib/utils"

type Row = { url: string; title: string; snippet: string }
type TestResult = { query: string; took_ms: number; kobbo: Row[]; mojeek: Row[] }

const MODES: { id: string; label: string; hint: string }[] = [
  { id: "off", label: "Desligado", hint: "Só o índice do Kobbo." },
  { id: "fallback", label: "Completar", hint: "Completa a 1ª página quando o Kobbo traz poucos resultados." },
  { id: "blend", label: "Intercalar", hint: "Kobbo e Mojeek alternados na 1ª página de toda busca." },
  { id: "only", label: "Só Mojeek", hint: "Para comparar: cada página de resultados gasta uma requisição." },
]

/** Mojeek como fonte externa: modo, consumo do orçamento e teste lado a lado. */
export function MojeekCard() {
  const qc = useQueryClient()
  const stats = useQuery({ queryKey: ["stats"], queryFn: () => api.get<Stats>("/stats"), refetchInterval: 15000 })
  const m = stats.data?.mojeek
  const [q, setQ] = useState("")
  const [res, setRes] = useState<TestResult | null>(null)
  const setMode = useMutation({
    mutationFn: (mode: string) => api.post<{ message: string }>("/action", { op: "mojeek_mode", text: mode }),
    onSuccess: (r) => {
      toast.success(r.message)
      qc.invalidateQueries({ queryKey: ["stats"] })
    },
    onError: (e) => toast.error(e.message),
  })
  const test = useMutation({
    mutationFn: (query: string) => api.get<TestResult>(`/mojeek/test?q=${encodeURIComponent(query)}`),
    onSuccess: (r) => {
      setRes(r)
      qc.invalidateQueries({ queryKey: ["stats"] })
    },
    onError: (e) => toast.error(e.message),
  })
  if (!m) return null
  if (!m.configured) {
    return (
      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-2">
            <Globe2 className="size-4" /> Mojeek
          </CardTitle>
          <CardDescription>
            Defina <code>MOJEEK_API_KEY</code> no serviço para usar o Mojeek como fonte de resultados.
          </CardDescription>
        </CardHeader>
      </Card>
    )
  }
  const pctMonth = m.monthly_limit ? Math.min(100, ((m.used_month ?? 0) * 100) / m.monthly_limit) : 0
  const exhausted = m.day_blocked || (m.used_day ?? 0) >= (m.daily_limit ?? 0) || (m.used_month ?? 0) >= (m.monthly_limit ?? 0)
  return (
    <Card>
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <Globe2 className="size-4" /> Mojeek
        </CardTitle>
        <CardDescription>Resultados do índice do Mojeek junto com os do Kobbo.</CardDescription>
        <CardAction>
          {exhausted ? (
            <Badge variant="destructive">sem orçamento hoje</Badge>
          ) : (
            <Badge variant={m.mode === "off" ? "secondary" : "default"}>
              {MODES.find((x) => x.id === m.mode)?.label ?? m.mode}
            </Badge>
          )}
        </CardAction>
      </CardHeader>
      <CardContent className="space-y-4 text-sm">
        <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
          {MODES.map((x) => (
            <Button
              key={x.id}
              size="sm"
              variant={m.mode === x.id ? "default" : "outline"}
              disabled={setMode.isPending}
              onClick={() => setMode.mutate(x.id)}
            >
              {x.label}
            </Button>
          ))}
        </div>
        <p className="text-muted-foreground text-xs">{MODES.find((x) => x.id === m.mode)?.hint}</p>
        <div className="space-y-1">
          <div className="flex justify-between text-xs">
            <span>
              Mês: <b className="tabular-nums">{fmt(m.used_month)}</b> de {fmt(m.monthly_limit)}
            </span>
            <span>
              Hoje: <b className="tabular-nums">{fmt(m.used_day)}</b> de {fmt(m.daily_limit)}
            </span>
          </div>
          <Progress value={pctMonth} />
          {m.last_error && (
            <p className="text-destructive text-xs break-words">
              Último erro: {m.last_error}
              {m.last_error_at && ` (${new Date(m.last_error_at).toLocaleString("pt-BR")})`}
            </p>
          )}
        </div>
        <form
          className="flex gap-2"
          onSubmit={(e) => {
            e.preventDefault()
            if (q.trim()) test.mutate(q.trim())
          }}
        >
          <Input placeholder="Comparar uma busca (gasta 1 requisição)" value={q} onChange={(e) => setQ(e.target.value)} />
          <Button variant="outline" disabled={!q.trim() || test.isPending}>
            {test.isPending ? <Loader2 className="animate-spin" /> : <Search />} Comparar
          </Button>
        </form>
        {res && (
          <div className="grid gap-3 md:grid-cols-2">
            {(
              [
                ["Kobbo", res.kobbo],
                [`Mojeek · ${res.took_ms} ms`, res.mojeek],
              ] as const
            ).map(([label, rows]) => (
              <div key={label} className="min-w-0 space-y-2">
                <div className="text-muted-foreground text-xs font-medium">
                  {label} · {rows.length} resultados
                </div>
                {rows.length === 0 && <p className="text-muted-foreground text-xs">Nenhum resultado.</p>}
                {rows.map((r, i) => (
                  <a
                    key={r.url + i}
                    href={r.url}
                    target="_blank"
                    rel="noreferrer"
                    className={cn("hover:bg-muted block rounded-md p-2")}
                  >
                    <div className="flex items-center gap-1 font-medium">
                      <span className="text-muted-foreground w-5 shrink-0 tabular-nums">{i + 1}.</span>
                      <span className="truncate">{r.title}</span>
                      <ExternalLink className="text-muted-foreground size-3 shrink-0" />
                    </div>
                    <div className="text-muted-foreground truncate text-xs">{r.url}</div>
                    <div
                      className="text-muted-foreground line-clamp-2 text-xs [&_b]:text-foreground"
                      dangerouslySetInnerHTML={{ __html: r.snippet }}
                    />
                  </a>
                ))}
              </div>
            ))}
          </div>
        )}
      </CardContent>
    </Card>
  )
}
