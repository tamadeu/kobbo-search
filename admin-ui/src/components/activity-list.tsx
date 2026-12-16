import type { Fetch } from "@/lib/api"
import { Badge } from "@/components/ui/badge"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"

const time = (ts: string) =>
  new Date(ts).toLocaleTimeString("pt-BR", { hour: "2-digit", minute: "2-digit", second: "2-digit" })

function StatusBadge({ s }: { s: number }) {
  if (s === 0) return <Badge variant="destructive">—</Badge>
  if (s < 300) return <Badge variant="success">{s}</Badge>
  if (s < 400) return <Badge variant="secondary">{s}</Badge>
  return <Badge variant="warning">{s}</Badge>
}

function Result({ f }: { f: Fetch }) {
  if (f.indexed) return <Badge variant="success">indexada</Badge>
  if (f.error) return <Badge variant="destructive" className="max-w-56 truncate">{f.error}</Badge>
  return <span className="text-muted-foreground text-xs">não indexada</span>
}

const shortUrl = (u: string) => u.replace(/^https?:\/\//, "")

export function ActivityList({ items }: { items: Fetch[] }) {
  if (!items.length) return <p className="text-muted-foreground py-6 text-center text-sm">Nada ainda.</p>
  return (
    <>
      {/* celular: lista empilhada */}
      <ul className="divide-y md:hidden">
        {items.map((f, i) => (
          <li key={i} className="flex flex-col gap-1.5 py-3">
            <div className="flex items-center gap-2">
              <span className="text-muted-foreground text-xs tabular-nums">{time(f.ts)}</span>
              <StatusBadge s={f.status} />
              <Result f={f} />
              <span className="text-muted-foreground ml-auto text-xs tabular-nums">{f.ms} ms</span>
            </div>
            <a href={f.url} target="_blank" rel="noopener" className="text-sm break-all hover:underline">
              {shortUrl(f.url)}
            </a>
          </li>
        ))}
      </ul>
      {/* desktop: tabela */}
      <div className="hidden md:block">
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Hora</TableHead>
              <TableHead>Status</TableHead>
              <TableHead>URL</TableHead>
              <TableHead className="text-right">Tempo</TableHead>
              <TableHead>Resultado</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {items.map((f, i) => (
              <TableRow key={i}>
                <TableCell className="text-muted-foreground tabular-nums">{time(f.ts)}</TableCell>
                <TableCell>
                  <StatusBadge s={f.status} />
                </TableCell>
                <TableCell className="max-w-[28rem]">
                  <a href={f.url} target="_blank" rel="noopener" className="block truncate hover:underline" title={f.url}>
                    {shortUrl(f.url)}
                  </a>
                </TableCell>
                <TableCell className="text-muted-foreground text-right tabular-nums">{f.ms} ms</TableCell>
                <TableCell>
                  <Result f={f} />
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </div>
    </>
  )
}
