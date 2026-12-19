import { useState } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"
import { Ban, Globe, Loader2 } from "lucide-react"
import { api, type ActionResult } from "@/lib/api"
import { PageHeader } from "@/components/layout"
import { Button } from "@/components/ui/button"
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { Input } from "@/components/ui/input"

export default function HostsPage() {
  const qc = useQueryClient()
  const [host, setHost] = useState("")
  const list = useQuery({ queryKey: ["hosts"], queryFn: () => api.get<{ blocked: string[] }>("/hosts") })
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
