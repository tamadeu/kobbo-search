import type { LucideIcon } from "lucide-react"
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card"
import { Skeleton } from "@/components/ui/skeleton"
import { cn } from "@/lib/utils"

export function StatCard({
  title,
  value,
  hint,
  icon: Icon,
  tone,
  loading,
}: {
  title: string
  value: React.ReactNode
  hint?: React.ReactNode
  icon?: LucideIcon
  tone?: "success" | "destructive" | "warning"
  loading?: boolean
}) {
  return (
    <Card className="gap-1.5 py-4 sm:gap-2 sm:py-5">
      <CardHeader className="flex flex-row items-center justify-between gap-2 px-4 sm:px-5">
        <CardTitle className="truncate text-xs font-medium sm:text-sm">{title}</CardTitle>
        {Icon && <Icon className="text-muted-foreground size-4 shrink-0" />}
      </CardHeader>
      <CardContent className="px-4 sm:px-5">
        {loading ? (
          <Skeleton className="h-8 w-24" />
        ) : (
          <div
            className={cn(
              "truncate text-xl font-bold tabular-nums sm:text-2xl",
              tone === "success" && "text-success",
              tone === "destructive" && "text-destructive",
              tone === "warning" && "text-warning",
            )}
          >
            {value}
          </div>
        )}
        {hint && <p className="text-muted-foreground mt-1 truncate text-xs">{hint}</p>}
      </CardContent>
    </Card>
  )
}
