import { useState } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"
import { Ban, Gauge, Globe, Loader2, Search } from "lucide-react"
import { api, type ActionResult } from "@/lib/api"
import { PageHeader } from "@/components/layout"
import { Button } from "@/components/ui/button"
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { Input } from "@/components/ui/input"
import { Progress } from "@/components/ui/progress"
import { fmt } from "@/lib/utils"

type HostsResp = {
  blocked: string[]
  rejected?: { traps: number; host_budget: number; query_variants: number; subdomains: number }
  limits?: { host_budget: number; query_variants: number; subdomains: number }
}
type HostInfo = { host: string; domain: string; queued: number; budget: number; rank: number; blocked: boolean }

export default function HostsPage() {
  const qc = useQueryClient()
  const [host, setHost] = useState("")
  const list = useQuery({ queryKey: ["hosts"], queryFn: () => api.get<HostsResp>("/hosts") })
  const [look, setLook] = useState("")
  const [looked, setLooked] = useState("")
  const info = useQuery({
    queryKey: ["host", looked],
    queryFn: () => api.get<HostInfo>(`/host?host=${encodeURIComponent(looked)}`),
    enabled: looked !== "",
  })
  const act = useMutation({
    mutationFn: (v: { op: "block" | "unblock"; text: string }) => api.post<ActionResult>("/action", v),
    onSuccess: (r, v) => {
      toast.success(r.message)
      if (v.op === "block") setHost("")
      qc.invalidateQueries({ queryKey: ["hosts"] })
    },
    onError: (e) => toast.error(e.message),
  })
  const blocked = list.data?.blocked ?? []
  return (
    <>
      <PageHeader title="Hosts" description="Domínios que o crawler não visita e que ficam fora dos resultados" />
      <div className="grid gap-4 lg:grid-cols-5">
        <Card className="lg:col-span-2">
          <CardHeader>
            <CardTitle>Bloquear domínio</CardTitle>
            <CardDescription>Vale também para os subdomínios. As páginas saem do índice na hora.</CardDescription>
          </CardHeader>
          <CardContent>
            <form
              className="flex gap-2"
              onSubmit={(e) => {
                e.preventDefault()
                act.mutate({ op: "block", text: host })
              }}
            >
              <Input placeholder="site.com.br" value={host} onChange={(e) => setHost(e.target.value)} />
              <Button variant="destructive" disabled={!host.trim() || act.isPending}>
                {act.isPending ? <Loader2 className="animate-spin" /> : <Ban />} Bloquear
              </Button>
            </form>
          </CardContent>
        </Card>
        <Card className="lg:col-span-3">
          <CardHeader>
            <CardTitle className="flex items-center gap-2">
              <Gauge className="size-4" /> Limites por site
            </CardTitle>
            <CardDescription>
              Cada site pode pôr até {fmt(list.data?.limits?.host_budget)} URLs na fila (mais se tiver HostRank),{" "}
              {fmt(list.data?.limits?.query_variants)} variações de parâmetros por caminho e{" "}
              {fmt(list.data?.limits?.subdomains)} subdomínios por domínio. Armadilhas (calendários sem fim, caminhos que se
              repetem) ficam de fora.
            </CardDescription>
          </CardHeader>
          <CardContent className="space-y-4">
            {list.data?.rejected && (
              <div className="grid grid-cols-2 gap-2 text-center sm:grid-cols-4">
                {[
                  ["armadilhas", list.data.rejected.traps],
                  ["orçamento do site", list.data.rejected.host_budget],
                  ["parâmetros", list.data.rejected.query_variants],
                  ["subdomínios", list.data.rejected.subdomains],
                ].map(([label, n]) => (
                  <div key={label as string} className="bg-muted rounded-md p-2">
                    <div className="text-lg font-semibold tabular-nums">{fmt(n as number)}</div>
                    <div className="text-muted-foreground text-xs">{label} (desde o start)</div>
                  </div>
                ))}
              </div>
            )}
            <form
              className="flex gap-2"
              onSubmit={(e) => {
                e.preventDefault()
                setLooked(look.trim())
              }}
            >
              <Input placeholder="Consultar um site: g1.globo.com" value={look} onChange={(e) => setLook(e.target.value)} />
              <Button variant="outline" disabled={!look.trim()}>
                {info.isFetching ? <Loader2 className="animate-spin" /> : <Search />} Ver
              </Button>
            </form>
            {info.data && (
              <div className="space-y-2 text-sm">
                <div className="flex justify-between">
                  <span className="font-medium">{info.data.host}</span>
                  <span className="text-muted-foreground">
                    HostRank {info.data.rank.toFixed(2).replace(".", ",")} · domínio {info.data.domain}
                  </span>
                </div>
                <Progress value={info.data.budget ? Math.min(100, (info.data.queued / info.data.budget) * 100) : 0} />
                <p className="text-muted-foreground">
                  {fmt(info.data.queued)} URLs na fila desde que os limites começaram
                  {info.data.budget ? ` · limite ${fmt(info.data.budget)}` : " · sem limite"}
                  {info.data.blocked ? " · bloqueado" : ""}
                </p>
              </div>
            )}
            {info.error && <p className="text-destructive text-sm">{info.error.message}</p>}
          </CardContent>
        </Card>
        <Card className="lg:col-span-5">
          <CardHeader>
            <CardTitle>Bloqueados ({blocked.length})</CardTitle>
          </CardHeader>
          <CardContent>
            {blocked.length === 0 ? (
              <p className="text-muted-foreground py-4 text-sm">Nenhum domínio bloqueado.</p>
            ) : (
              <ul className="divide-y">
                {blocked.map((h) => (
                  <li key={h} className="flex items-center gap-3 py-2.5">
                    <Globe className="text-muted-foreground size-4" />
                    <span className="flex-1 truncate text-sm">{h}</span>
                    <Button variant="outline" size="sm" disabled={act.isPending} onClick={() => act.mutate({ op: "unblock", text: h })}>
                      Liberar
                    </Button>
                  </li>
                ))}
              </ul>
            )}
          </CardContent>
        </Card>
      </div>
    </>
  )
}
