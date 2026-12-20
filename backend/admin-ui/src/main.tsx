import { lazy, StrictMode, useEffect } from "react"
import { createRoot } from "react-dom/client"
import { BrowserRouter, Navigate, Route, Routes } from "react-router"
import { QueryClient, QueryClientProvider, useQuery, useQueryClient } from "@tanstack/react-query"
import "./index.css"
import { api, ApiError, type Me } from "@/lib/api"
import { ThemeProvider } from "@/components/theme"
import { Toaster } from "@/components/ui/sonner"
import { TooltipProvider } from "@/components/ui/tooltip"
import { AppLayout } from "@/components/layout"
import { Skeleton } from "@/components/ui/skeleton"
import LoginPage from "@/pages/login"
// páginas carregadas sob demanda (o login não baixa a biblioteca de gráficos)
const DashboardPage = lazy(() => import("@/pages/dashboard"))
const ActivityPage = lazy(() => import("@/pages/activity"))
const HostsPage = lazy(() => import("@/pages/hosts"))
const SearchesPage = lazy(() => import("@/pages/searches"))
const DebugPage = lazy(() => import("@/pages/debug"))
const EvalPage = lazy(() => import("@/pages/eval"))
const SynonymsPage = lazy(() => import("@/pages/synonyms"))

const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      retry: (n, e) => !(e instanceof ApiError && [401, 404, 409].includes(e.status)) && n < 2,
      refetchOnWindowFocus: true,
    },
  },
})

function App() {
  const qc = useQueryClient()
  const me = useQuery({ queryKey: ["me"], queryFn: () => api.get<Me>("/me"), staleTime: 60_000 })

  // qualquer 401 das APIs volta para o login
  useEffect(() => {
    const on = () => qc.setQueryData<Me>(["me"], (m) => (m ? { ...m, authenticated: false } : m))
    window.addEventListener("kobbo:unauthorized", on)
    return () => window.removeEventListener("kobbo:unauthorized", on)
  }, [qc])

  if (me.isPending) {
    return (
      <div className="flex min-h-svh items-center justify-center">
        <Skeleton className="h-8 w-40" />
      </div>
    )
  }
  if (me.isError) {
    return (
      <div className="text-muted-foreground flex min-h-svh items-center justify-center p-6 text-center text-sm">
        {me.error.message}
      </div>
    )
  }
  const m = me.data
  return (
    <Routes>
      <Route path="/login" element={m.authenticated ? <Navigate to="/" replace /> : <LoginPage />} />
      <Route element={m.authenticated ? <AppLayout me={m} /> : <Navigate to="/login" replace />}>
        <Route index element={<DashboardPage me={m} />} />
        <Route path="atividade" element={<ActivityPage />} />
        <Route path="hosts" element={<HostsPage />} />
        <Route path="buscas" element={<SearchesPage />} />
        <Route path="depurar" element={<DebugPage />} />
        <Route path="avaliacao" element={<EvalPage />} />
        <Route path="sinonimos" element={<SynonymsPage />} />
        <Route path="*" element={<Navigate to="/" replace />} />
      </Route>
    </Routes>
  )
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <ThemeProvider>
      <QueryClientProvider client={queryClient}>
        <TooltipProvider>
          <BrowserRouter basename="/admin">
            <App />
          </BrowserRouter>
          <Toaster richColors position="top-right" />
        </TooltipProvider>
      </QueryClientProvider>
    </ThemeProvider>
  </StrictMode>,
)
