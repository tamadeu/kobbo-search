import { useState } from "react"
import { useSearchParams } from "react-router"
import { useQuery } from "@tanstack/react-query"
import { Brain, Loader2, Search } from "lucide-react"
import { api, type Hit, type SearchResults } from "@/lib/api"
import { fmt } from "@/lib/utils"
import { PageHeader } from "@/components/layout"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Card, CardContent } from "@/components/ui/card"
import { Input } from "@/components/ui/input"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip"

const n2 = (v: number | null, d = 2) => (v == null ? "—" : v.toFixed(d).replace(".", ","))

function Sources({ h }: { h: Hit }) {
  return (
    <div className="flex flex-wrap gap-1">
      {h.bm25 != null && <Badge variant="outline">palavras</Badge>}
      {h.semantic != null && (
        <Badge variant="outline">
          <Brain /> semântica
        </Badge>
      )}
    </div>
  )
}

export default function DebugPage() {
  const [params, setParams] = useSearchParams()
  const q = params.get("q") ?? ""
  const [text, setText] = useState(q)
  const r = useQuery({
    queryKey: ["debug", q],
    queryFn: () => api.get<SearchResults>(`/search?q=${encodeURIComponent(q)}`),
    enabled: q.trim().length > 0,
  })
  const d = r.data

  return (
    <>
      <PageHeader
        title="Depurar busca"
        description="Veja de onde vem o score de cada resultado: palavras (BM25), semântica, HostRank e cliques"
      />
      <form
        className="mb-4 flex gap-2"
        onSubmit={(e) => {
          e.preventDefault()
          setParams(text.trim() ? { q: text.trim() } : {})
        }}
      >
        <Input value={text} onChange={(e) => setText(e.target.value)} placeholder='ex.: vinho tinto site:cellarvinhos.com -suave' />
        <Button type="submit">{r.isFetching ? <Loader2 className="animate-spin" /> : <Search />} Buscar</Button>
      </form>

      {d && (
        <div className="text-muted-foreground mb-3 flex flex-wrap items-center gap-x-3 gap-y-1 text-sm">
          <span>
            {fmt(d.total)} resultados em {d.took_ms} ms
          </span>
          <Badge variant={d.semantic ? "success" : "secondary"}>
            <Brain /> semântica {d.semantic ? "ligada" : "desligada"}
          </Badge>
          {d.corrected_from && (
            <span>
              Sem resultado para <i>{d.corrected_from}</i>; mostrando <b className="text-foreground">{d.query}</b>
            </span>
          )}
          {d.did_you_mean && (
            <span>
              Você quis dizer{" "}
              <button className="text-foreground font-medium underline underline-offset-4" onClick={() => { setText(d.did_you_mean!); setParams({ q: d.did_you_mean! }) }}>
                {d.did_you_mean}
              </button>
              ?
            </span>
          )}
        </div>
      )}
      {r.isError && <p className="text-destructive text-sm">{r.error.message}</p>}

      {d && d.hits.length > 0 && (
        <Card className="py-2">
          <CardContent className="px-4">
            {/* celular */}
            <ol className="divide-y md:hidden">
              {d.hits.map((h, i) => (
                <li key={h.url} className="grid gap-1.5 py-3">
                  <div className="flex items-start gap-2">
                    <span className="text-muted-foreground w-5 shrink-0 text-sm tabular-nums">{i + 1}</span>
                    <div className="min-w-0">
                      <a href={h.url} target="_blank" rel="noopener" className="font-medium hover:underline">
                        {h.title || h.url}
                      </a>
                      <div className="text-muted-foreground truncate text-xs">{h.url}</div>
                    </div>
                  </div>
                  <div className="text-muted-foreground flex flex-wrap gap-x-3 gap-y-1 pl-7 text-xs tabular-nums">
                    <span className="text-foreground font-semibold">score {n2(h.score)}</span>
                    <span>bm25 {n2(h.bm25)}</span>
                    <span>sem {n2(h.semantic, 3)}</span>
                    <span>host {n2(h.host_rank)}</span>
                    <span>cliques ×{n2(h.click_boost)}</span>
                    <span>qualidade {n2(h.quality ?? null)}</span>
                    <span>idioma {h.lang || '—'}</span>
                    <span>reranker {n2(h.rerank ?? null)}</span>
                  </div>
                </li>
              ))}
            </ol>
            {/* desktop */}
            <div className="hidden md:block">
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead className="w-8">#</TableHead>
                    <TableHead>Página</TableHead>
                    <TableHead>Origem</TableHead>
                    <TableHead className="text-right">Score</TableHead>
                    <TableHead className="text-right">BM25</TableHead>
                    <TableHead className="text-right">Semântica</TableHead>
                    <TableHead className="text-right">HostRank</TableHead>
                    <TableHead className="text-right">Cliques</TableHead>
                    <TableHead className="text-right">Qualidade</TableHead>
                    <TableHead>Idioma</TableHead>
                    <TableHead className="text-right">Reranker</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {d.hits.map((h, i) => (
                    <TableRow key={h.url}>
                      <TableCell className="text-muted-foreground tabular-nums">{i + 1}</TableCell>
                      <TableCell className="max-w-md">
                        <Tooltip>
                          <TooltipTrigger asChild>
                            <a href={h.url} target="_blank" rel="noopener" className="block truncate font-medium hover:underline">
                              {h.title || h.url}
                            </a>
                          </TooltipTrigger>
                          <TooltipContent className="max-w-md text-left" side="bottom">
                            <span dangerouslySetInnerHTML={{ __html: h.snippet }} />
                          </TooltipContent>
                        </Tooltip>
                        <div className="text-muted-foreground truncate text-xs">{h.url}</div>
                      </TableCell>
                      <TableCell>
                        <Sources h={h} />
                      </TableCell>
                      <TableCell className="text-right font-semibold tabular-nums">{n2(h.score)}</TableCell>
                      <TableCell className="text-right tabular-nums">{n2(h.bm25)}</TableCell>
                      <TableCell className="text-right tabular-nums">{n2(h.semantic, 3)}</TableCell>
                      <TableCell className="text-right tabular-nums">{n2(h.host_rank)}</TableCell>
                      <TableCell className="text-right tabular-nums">×{n2(h.click_boost)}</TableCell>
                      <TableCell className="text-right tabular-nums">{n2(h.quality ?? null)}</TableCell>
                      <TableCell className="text-muted-foreground">{h.lang || '—'}</TableCell>
                      <TableCell className="text-right tabular-nums">{n2(h.rerank ?? null)}</TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </div>
          </CardContent>
        </Card>
      )}
      {d && d.hits.length === 0 && <p className="text-muted-foreground text-sm">Nenhum resultado.</p>}
      <p className="text-muted-foreground mt-4 text-xs">
        Score = fusão RRF (BM25 + semântica) × (1 + 0,3 × ln(1 + HostRank)) × reforço de cliques. Operadores:{" "}
        <code>"frase"</code>, <code>-excluir</code>, <code>OR</code>, <code>site:</code>, <code>lang:</code>.
      </p>
    </>
  )
}
