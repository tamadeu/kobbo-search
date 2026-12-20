/** Número no padrão brasileiro. */
export const fmtInt = (n: number) => n.toLocaleString('pt-BR');

/** Inicial e cor estáveis por site, no lugar do favicon (que exigiria buscar no site). */
const TINTS: [string, string][] = [
	['#E4E9FF', '#2A3FB0'],
	['#E1F1EA', '#1D6B4F'],
	['#FBE7DF', '#9A3B17'],
	['#EFE6FA', '#5F3696'],
	['#FFF1D6', '#7A5300'],
	['#E3EEF5', '#245570']
];

export function hostBadge(host: string): { letter: string; bg: string; fg: string } {
	const name = host.replace(/^www\./, '');
	const letter = ([...name].find((c) => /[\p{L}\p{N}]/u.test(c)) ?? '·').toUpperCase();
	let h = 0;
	for (const b of new TextEncoder().encode(name)) h = (Math.imul(h, 31) + b) >>> 0;
	const [bg, fg] = TINTS[h % TINTS.length];
	return { letter, bg, fg };
}

/** Caminho da URL sem esquema e host: "a › b". */
export function urlPath(url: string): string {
	try {
		const p = new URL(url).pathname
			.replace(/\/+$/, '')
			.replace(/^\/+/, '')
			.split('/')
			.map((s) => decodeURIComponent(s))
			.join(' › ');
		return p.length > 48 ? p.slice(0, 47) + '…' : p;
	} catch {
		return '';
	}
}

/** "há 5 h", "ontem", "12 de mar." ou "12 de mar. de 2024". */
export function pubDate(unix: number, now = Date.now()): string {
	const ms = unix * 1000;
	const h = (now - ms) / 3_600_000;
	if (h < 1) return 'agora há pouco';
	if (h < 24) return `há ${Math.floor(h)} h`;
	if (h < 48) return 'ontem';
	const d = new Date(ms);
	const sameYear = d.getFullYear() === new Date(now).getFullYear();
	return d.toLocaleDateString('pt-BR', { day: 'numeric', month: 'short', ...(sameYear ? {} : { year: 'numeric' }) });
}

/** Link para uma busca. */
export function searchHref(q: string, extra: Record<string, string | number | undefined> = {}) {
	const p = new URLSearchParams({ q });
	for (const [k, v] of Object.entries(extra)) if (v !== undefined && v !== '') p.set(k, String(v));
	return `/?${p}`;
}
