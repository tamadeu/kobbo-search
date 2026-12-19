/** Buscas recentes: guardadas só neste aparelho (localStorage). */
const KEY = 'kobbo.recent';

export interface Recent {
	q: string;
	t: number;
}

/** Avisa a interface (barra lateral, início) que a lista mudou. */
export const RECENT_EVENT = 'kobbo:recent';
const changed = () => window.dispatchEvent(new Event(RECENT_EVENT));

const norm = (s: string) => s.trim().toLowerCase().replace(/\s+/g, ' ');
export const sameQuery = (a: string, b: string) => norm(a) === norm(b);

export function loadRecent(): Recent[] {
	try {
		const v = localStorage.getItem(KEY);
		return v ? (JSON.parse(v) as Recent[]) : [];
	} catch {
		return [];
	}
}

export function saveRecent(q: string) {
	try {
		const list = loadRecent().filter((x) => !sameQuery(x.q, q));
		list.unshift({ q, t: Date.now() });
		localStorage.setItem(KEY, JSON.stringify(list.slice(0, 12)));
		changed();
	} catch {
		/* armazenamento indisponível */
	}
}

export function clearRecent() {
	try {
		localStorage.setItem(KEY, '[]');
		changed();
	} catch {
		/* armazenamento indisponível */
	}
}

export function ago(ms: number): string {
	const m = Math.round((Date.now() - ms) / 60000);
	if (m < 1) return 'agora';
	if (m < 60) return `há ${m} min`;
	const h = Math.round(m / 60);
	if (h < 24) return `há ${h} h`;
	const d = Math.round(h / 24);
	return d === 1 ? 'ontem' : `há ${d} dias`;
}
