import { useQuery } from "@tanstack/react-query"
import { LogIn, ShieldCheck } from "lucide-react"
import { api, type Me } from "@/lib/api"
import { Button } from "@/components/ui/button"
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { ThemeToggle } from "@/components/theme"

/** Login pela Conta Kobbo: o backend cuida do OpenID Connect em /admin/auth/login. */
export default function LoginPage() {
  const me = useQuery({ queryKey: ["me"], queryFn: () => api.get<Me>("/me"), staleTime: 60_000 })
  const loginUrl = me.data?.login_url ?? "/admin/auth/login"

  return (
    <div className="bg-muted/40 relative flex min-h-svh flex-col items-center justify-center gap-6 p-6">
      <div className="absolute top-4 right-4">
        <ThemeToggle />
      </div>
      <div className="flex items-center gap-2 text-lg font-semibold">
        <img src="/static/brand/favicon.svg" alt="" className="size-8 rounded-lg" />
        Kobbo Search
      </div>
      <Card className="w-full max-w-sm">
        <CardHeader className="text-center">
          <CardTitle className="text-xl">Área administrativa</CardTitle>
          <CardDescription>Entre com uma Conta Kobbo de administrador</CardDescription>
        </CardHeader>
        <CardContent className="grid gap-4">
          <Button asChild size="lg">
            <a href={loginUrl}>
              <LogIn />
              Entrar com a Conta Kobbo
            </a>
          </Button>
          <p className="text-muted-foreground flex items-start gap-2 text-xs leading-relaxed">
            <ShieldCheck className="mt-0.5 size-4 shrink-0" />
            Precisa ser administrador na Conta Kobbo e ter a verificação em duas etapas ativa.
          </p>
        </CardContent>
      </Card>
    </div>
  )
}
