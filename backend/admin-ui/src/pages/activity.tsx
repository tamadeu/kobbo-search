import { useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { api, type Fetch } from "@/lib/api"
import { PageHeader } from "@/components/layout"
import { ActivityList } from "@/components/activity-list"
import { Card, CardContent } from "@/components/ui/card"
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs"

export default function ActivityPage() {
  const [tab, setTab] = useState("all")
  const q = useQuery({
    queryKey: ["activity", tab],
    queryFn: () => api.get<Fetch[]>(`/activity?limit=300${tab === "errors" ? "&errors=1" : ""}`),
    refetchInterval: 5000,
  })
  return (
    <>
      <PageHeader
        title="Atividade"
        description="Últimas 300 URLs buscadas por este processo (histórico completo na tabela crawl_log do ClickHouse)"
      >
        <Tabs value={tab} onValueChange={setTab}>
          <TabsList>
            <TabsTrigger value="all">Todas</TabsTrigger>
            <TabsTrigger value="errors">Só erros</TabsTrigger>
          </TabsList>
        </Tabs>
      </PageHeader>
      <Card className="py-2">
        <CardContent className="px-4">
          <ActivityList items={q.data ?? []} />
        </CardContent>
      </Card>
    </>
  )
}
