import { clsx, type ClassValue } from "clsx"
import { twMerge } from "tailwind-merge"

export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs))
}

const nf = new Intl.NumberFormat("pt-BR")
export const fmt = (n?: number | null) => (n == null ? "—" : nf.format(n))

export function fmtBytes(b?: number) {
  if (!b) return "0 B"
  const u = ["B", "KB", "MB", "GB", "TB"]
  let i = 0
  let v = b
  while (v >= 1024 && i < u.length - 1) {
    v /= 1024
    i++
  }
  return i === 0 ? `${b} B` : `${v.toFixed(1).replace(".", ",")} ${u[i]}`
}

export function fmtDuration(secs?: number) {
  if (secs == null) return "—"
  const d = Math.floor(secs / 86400)
  const h = Math.floor((secs % 86400) / 3600)
  const m = Math.floor((secs % 3600) / 60)
  return [d && `${d}d`, h && `${h}h`, `${m}min`].filter(Boolean).join(" ")
}

export const pct = (a: number, b: number) => (b ? `${((a * 100) / b).toFixed(1).replace(".", ",")}%` : "—")
