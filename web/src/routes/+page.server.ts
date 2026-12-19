import type { PageServerLoad } from './$types';
import { backendGet } from '#lib/server/backend';
import type { HomeResponse, SearchResponse } from '#lib/types';

export const load: PageServerLoad = async ({ url, fetch, getClientAddress, setHeaders }) => {
	const q = (url.searchParams.get('q') ?? '').trim();
	const ask = url.searchParams.get('ia') === '1';
	const ip = getClientAddress();
	setHeaders({ 'cache-control': 'no-store' });
	try {
		if (!q) {
			const home = await backendGet<HomeResponse>('/api/home', ip, fetch);
			return { q, ask, home, search: null, error: null };
		}
		const p = new URLSearchParams({ q });
		for (const k of ['page', 'ia', 'e']) {
			const v = url.searchParams.get(k);
			if (v) p.set(k, v);
		}
		const search = await backendGet<SearchResponse>(`/api/search?${p}`, ip, fetch);
		return { q, ask, home: null, search, error: null };
	} catch (e) {
		console.error('busca indisponível:', e);
		return {
			q,
			ask,
			home: null,
			search: null,
			error: 'A busca está indisponível agora. Tente de novo em instantes.'
		};
	}
};
