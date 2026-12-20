import { useEffect, useState } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { ArrowRightLeft, Loader2, Plus, Save, Search, SearchX, Trash2 } from "lucide-react"
import { toast } from "sonner"
import { api } from "@/lib/api"
import { fmt } from "@/lib/utils"
import { PageHeader } from "@/components/layout"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"

type SynData = { groups: string[][]; zero_results: { query: string; count: number }[]; clickhouse: boolean }
type Brief = { total: number; hits: { title: string; url: string; host: string }[] }
type TestRes = { query: string; expanded: { typed: string; others: string[] }[]; with: Brief; without: Brief }

/** "celular, smartphone" -> ["celular", "smartphone"] */
const split = (s: string) =>
  s
    .split(",")
    .map((t) => t.trim())
    .filter(Boolean)

export default function SynonymsPage() {
  const qc = useQueryClient()
  const data = useQuery({ queryKey: ["synonyms"], queryFn: () => api.get<SynData>("/synonyms") })
  // grupos em edição (texto separado por vírgula)
  const [rows, setRows] = useState<string[]>([])
  const [dirty, setDirty] = useState(false)
  const [draft, setDraft] = useState("")
  const [testQ, setTestQ] = useState("")
  const [test, setTest] = useState<TestRes | null>(null)

  useEffect(() => {
    if (data.data && !dirty) setRows(data.data.groups.map((g) => g.join(", ")))
  }, [data.data, dirty])

  const save = useMutation({
    mutationFn: (groups: string[][]) => api.put<{ groups: string[][]; message: string }>("/synonyms", { groups }),
    onSuccess: (r) => {
      toast.success(r.message)
      setRows(r.groups.map((g) => g.join(", ")))
      setDirty(false)
      qc.invalidateQueries({ queryKey: ["synonyms"] })
      if (testQ.trim()) runTest.mutate(testQ.trim())
    },
    onError: (e) => toast.error(e.message),
  })
  const runTest = useMutation({
    mutationFn: (q: string) => api.get<TestRes>(`/synonyms/test?q=${encodeURIComponent(q)}`),
    onSuccess: setTest,
    onError: (e) => toast.error(e.message),
  })

  const edit = (i: number, v: string) => {
    setRows((r) => r.map((x, j) => (j === i ? v : x)))
    setDirty(true)
  }
  const remove = (i: number) => {
    setRows((r) => r.filter((_, j) => j !== i))
    setDirty(true)
  }
  const add = () => {
    if (split(draft).length < 2) {
      toast.error("Escreva pelo menos dois termos separados por vírgula.")
      return
    }
    setRows((r) => [draft, ...r])
    setDraft("")
    setDirty(true)
  }

  return (
    <>
      <PageHeader
        title="Sinônimos"
        description="Termos equivalentes na busca por palavras, nos dois sentidos. Quem busca um encontra páginas que usam o outro."
      >
        <Button onClick={() => save.mutate(rows.map(split))} disabled={!dirty || save.isPending}>
          {save.isPending ? <Loader2 className="animate-spin" /> : <Save />} Salvar
        </Button>
      </PageHeader>

      <div className="grid gap-4 xl:grid-cols-[minmax(0,1fr)_380px]">
        <Card>
          <CardHeader>
            <CardTitle>Grupos</CardTitle>
            <CardDescription>
              Um grupo por linha, termos separados por vírgula. Vale expressão com várias palavras
              ("cnh, carteira de motorista"). Acentos e maiúsculas não importam.
            </CardDescription>
          </CardHeader>
          <CardContent className="space-y-2">
            <form
              className="flex gap-2"
              onSubmit={(e) => {
                e.preventDefault()
                add()
              }}
            >
              <Input value={draft} onChange={(e) => setDraft(e.target.value)} placeholder="celular, smartphone, telemóvel" />
              <Button type="submit" variant="outline">
                <Plus /> Adicionar
              </Button>
            </form>
            {data.isPending ? (
              <Skeleton className="h-24 w-full" />
            ) : rows.length === 0 ? (
              <p className="text-muted-foreground py-4 text-sm">Nenhum grupo ainda.</p>
            ) : (
              rows.map((r, i) => (
                <div key={i} className="flex items-center gap-2">
                  <ArrowRightLeft className="text-muted-foreground size-4 shrink-0" />
                  <Input value={r} onChange={(e) => edit(i, e.target.value)} aria-label={`Grupo ${i + 1}`} />
                  <Button variant="ghost" size="icon" onClick={() => remove(i)} aria-label="Remover grupo">
                    <Trash2 />
                  </Button>
                </div>
              ))
            )}
            {dirty && <p className="text-muted-foreground text-xs">Alterações não salvas.</p>}
          </CardContent>
        </Card>

        <div className="space-y-4">
          <Card>
            <CardHeader>
              <CardTitle className="flex items-center gap-2">
                <Search className="size-4" /> Testar
              </CardTitle>
              <CardDescription>A mesma busca com e sem os sinônimos salvos.</CardDescription>
            </CardHeader>
            <CardContent className="space-y-3">
              <form
                className="flex gap-2"
                onSubmit={(e) => {
                  e.preventDefault()
                  if (testQ.trim()) runTest.mutate(testQ.trim())
                }}
              >
                <Input value={testQ} onChange={(e) => setTestQ(e.target.value)} placeholder="Uma busca" />
                <Button type="submit" variant="outline" disabled={runTest.isPending}>
                  {runTest.isPending ? <Loader2 className="animate-spin" /> : "Testar"}
                </Button>
              </form>
              {test && (
                <div className="space-y-3 text-sm">
                  {test.expanded.length ? (
                    <div className="flex flex-wrap gap-1">
                      {test.expanded.map((x) => (
                        <Badge key={x.typed} variant="secondary">
                          {x.typed} → {x.others.join(", ")}
                        </Badge>
                      ))}
                    </div>
                  ) : (
                    <p className="text-muted-foreground">Nenhum sinônimo se aplica a esta busca.</p>
                  )}
                  {(["with", "without"] as const).map((k) => (
                    <div key={k}>
                      <div className="mb-1 flex justify-between font-medium">
                        <span>{k === "with" ? "Com sinônimos" : "Sem sinônimos"}</span>
                        <span className="tabular-nums">{fmt(test[k].total)}</span>
                      </div>
                      <ol className="text-muted-foreground list-decimal space-y-0.5 pl-5">
                        {test[k].hits.map((h) => (
                          <li key={h.url} className="truncate">
                            {h.title || h.url} <span className="opacity-60">· {h.host}</span>
                          </li>
                        ))}
                      </ol>
                    </div>
                  ))}
                </div>
              )}
            </CardContent>
          </Card>

          <Card>
            <CardHeader>
              <CardTitle className="flex items-center gap-2">
                <SearchX className="size-4" /> Buscas sem resultado
              </CardTitle>
              <CardDescription>Últimos 30 dias. Muitas pedem um sinônimo; toque para testar.</CardDescription>
            </CardHeader>
            <CardContent>
              {!data.data?.clickhouse ? (
                <p className="text-muted-foreground text-sm">Precisa do ClickHouse (log de buscas).</p>
              ) : data.data.zero_results.length === 0 ? (
                <p className="text-muted-foreground text-sm">Nenhuma busca sem resultado. 🎉</p>
              ) : (
                <div className="flex flex-wrap gap-1.5">
                  {data.data.zero_results.map((z) => (
                    <button
                      key={z.query}
                      onClick={() => {
                        setTestQ(z.query)
                        setDraft((d) => d || `${z.query}, `)
                        runTest.mutate(z.query)
                      }}
                      className="hover:bg-accent rounded-full border px-3 py-1 text-xs"
                    >
                      {z.query} <span className="opacity-60">{fmt(z.count)}</span>
                    </button>
                  ))}
                </div>
              )}
            </CardContent>
          </Card>
        </div>
      </div>
    </>
  )
}
