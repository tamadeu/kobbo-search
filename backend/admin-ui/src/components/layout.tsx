import { Suspense, useState } from "react"
import { NavLink, Outlet, useLocation } from "react-router"
import { Activity, ChevronsUpDown, ExternalLink, Globe, LayoutDashboard, LogOut, PanelLeft, Search, SearchCode, ClipboardCheck, ArrowRightLeft, UserRound } from "lucide-react"
import { useQueryClient } from "@tanstack/react-query"
import { api, type Me } from "@/lib/api"
import { cn } from "@/lib/utils"
import { Button } from "@/components/ui/button"
import { Separator } from "@/components/ui/separator"
import { Sheet, SheetContent, SheetTitle } from "@/components/ui/sheet"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { ThemeToggle } from "@/components/theme"

type NavItem = { to: string; label: string; icon: React.ComponentType; end?: boolean; crawl?: boolean }

const NAV: { label: string; items: NavItem[] }[] = [
  {
    label: "Visão geral",
    items: [
      { to: "/", label: "Painel", icon: LayoutDashboard, end: true },
      { to: "/atividade", label: "Atividade", icon: Activity, crawl: true },
    ],
  },
  {
    label: "Busca",
    items: [
      { to: "/buscas", label: "Buscas", icon: Search },
      { to: "/depurar", label: "Depurar", icon: SearchCode },
      { to: "/avaliacao", label: "Avaliação", icon: ClipboardCheck },
      { to: "/sinonimos", label: "Sinônimos", icon: ArrowRightLeft },
    ],
  },
  {
    label: "Crawler",
    items: [{ to: "/hosts", label: "Hosts", icon: Globe, crawl: true }],
  },
]

const TITLES: Record<string, string> = {
  "/": "Painel",
  "/atividade": "Atividade",
  "/buscas": "Buscas",
  "/depurar": "Depurar",
  "/hosts": "Hosts",
}

function Logo() {
  return (
    <img src="/static/brand/favicon.svg" alt="" className="aspect-square size-8 rounded-lg" />
  )
}

function initials(name: string) {
  const parts = name.trim().split(/\s+/).filter(Boolean)
  if (parts.length === 0) return "AD"
  if (parts.length === 1) return parts[0].slice(0, 2).toUpperCase()
  return (parts[0][0] + parts[parts.length - 1][0]).toUpperCase()
}

function SidebarBody({ me, onNavigate }: { me: Me; onNavigate?: () => void }) {
  const qc = useQueryClient()
  const logout = async () => {
    await api.post("/logout").catch(() => {})
    qc.clear()
    window.location.href = "/admin/login"
  }
  return (
    <div className="bg-sidebar text-sidebar-foreground flex h-full flex-col">
      <div className="flex items-center gap-2 p-3">
        <Logo />
        <div className="grid flex-1 text-left text-sm leading-tight">
          <span className="truncate font-semibold">Kobbo Search</span>
          <span className="text-muted-foreground truncate text-xs">Admin · v{me.version}</span>
        </div>
      </div>
      <nav className="flex-1 overflow-y-auto px-2 py-2">
        {NAV.map((group) => (
          <div key={group.label} className="mb-4">
            <div className="text-muted-foreground px-2 pb-1.5 text-xs font-medium">{group.label}</div>
            <ul className="flex flex-col gap-0.5">
              {group.items
                .filter((i) => !i.crawl || me.mode === "crawl")
                .map((item) => (
                  <li key={item.to}>
                    <NavLink
                      to={item.to}
                      end={item.end}
                      onClick={onNavigate}
                      className={({ isActive }) =>
                        cn(
                          "hover:bg-sidebar-accent hover:text-sidebar-accent-foreground flex h-8 items-center gap-2 rounded-md px-2 text-sm transition-colors [&_svg]:size-4",
                          isActive && "bg-sidebar-accent text-sidebar-accent-foreground font-medium",
                        )
                      }
                    >
                      <item.icon />
                      {item.label}
                    </NavLink>
                  </li>
                ))}
            </ul>
          </div>
        ))}
        <div className="mb-4">
          <div className="text-muted-foreground px-2 pb-1.5 text-xs font-medium">Site</div>
          <a
            href="/"
            target="_blank"
            rel="noopener"
            className="hover:bg-sidebar-accent flex h-8 items-center gap-2 rounded-md px-2 text-sm [&_svg]:size-4"
          >
            <ExternalLink />
            Abrir a busca
          </a>
        </div>
      </nav>
      <div className="p-2">
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <button className="hover:bg-sidebar-accent flex w-full items-center gap-2 rounded-md p-2 text-left text-sm outline-none">
              <div className="bg-muted flex size-8 items-center justify-center rounded-lg text-xs font-semibold">
                {initials(me.user?.name || me.user?.email || "Admin")}
              </div>
              <div className="grid flex-1 leading-tight">
                <span className="truncate font-medium">{me.user?.name || "Administrador"}</span>
                <span className="text-muted-foreground truncate text-xs">
                  {me.user?.email || (me.mode === "crawl" ? "crawler + busca" : "só busca")}
                </span>
              </div>
              <ChevronsUpDown className="text-muted-foreground size-4" />
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuContent side="top" align="start" className="w-56">
            <DropdownMenuLabel className="text-muted-foreground text-xs font-normal">
              Entrou pela Conta Kobbo · sessão de 12 h (ou até o próximo deploy)
            </DropdownMenuLabel>
            <DropdownMenuSeparator />
            {me.account_url && (
              <DropdownMenuItem asChild>
                <a href={me.account_url} target="_blank" rel="noopener">
                  <UserRound /> Conta Kobbo
                </a>
              </DropdownMenuItem>
            )}
            <DropdownMenuItem onSelect={logout}>
              <LogOut /> Sair
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </div>
    </div>
  )
}

export function AppLayout({ me }: { me: Me }) {
  const [open, setOpen] = useState(false)
  const { pathname } = useLocation()
  return (
    <div className="flex min-h-svh">
      <aside className="border-sidebar-border bg-sidebar hidden w-64 shrink-0 border-r md:block">
        <div className="sticky top-0 h-svh">
          <SidebarBody me={me} />
        </div>
      </aside>
      <Sheet open={open} onOpenChange={setOpen}>
        <SheetContent side="left" className="w-72 p-0">
          <SheetTitle>Menu</SheetTitle>
          <SidebarBody me={me} onNavigate={() => setOpen(false)} />
        </SheetContent>
      </Sheet>
      <div className="flex min-w-0 flex-1 flex-col">
        <header className="bg-background/95 supports-[backdrop-filter]:bg-background/70 sticky top-0 z-30 flex h-14 items-center gap-2 border-b px-4 backdrop-blur">
          <Button variant="ghost" size="icon" className="-ml-1 md:hidden" onClick={() => setOpen(true)} aria-label="Menu">
            <PanelLeft />
          </Button>
          <Separator orientation="vertical" className="mr-1 !h-4 md:hidden" />
          <span className="text-muted-foreground hidden text-sm sm:inline">Kobbo Search</span>
          <span className="text-muted-foreground hidden text-sm sm:inline">/</span>
          <span className="text-sm font-medium">{TITLES[pathname] ?? "Admin"}</span>
          <div className="ml-auto flex items-center gap-1">
            <ThemeToggle />
          </div>
        </header>
        <main className="flex-1 p-4 md:p-6">
          <Suspense fallback={<div className="bg-accent h-8 w-48 animate-pulse rounded-md" />}>
            <Outlet />
          </Suspense>
        </main>
      </div>
    </div>
  )
}

export function PageHeader({
  title,
  description,
  children,
}: {
  title: string
  description?: string
  children?: React.ReactNode
}) {
  return (
    <div className="mb-6 flex flex-wrap items-end justify-between gap-4">
      <div>
        <h1 className="text-2xl font-bold tracking-tight">{title}</h1>
        {description && <p className="text-muted-foreground">{description}</p>}
      </div>
      {children && <div className="flex flex-wrap items-center gap-2">{children}</div>}
    </div>
  )
}
