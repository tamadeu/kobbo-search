import type { PageServerLoad } from './$types';
import { BackendError, backendGet, visitorIp } from '#lib/server/backend';
import type { HomeResponse, SearchResponse } from '#lib/types';

export const load: PageServerLoad = async ({ url, fetch, request, getClientAddress, setHeaders }) => {
	const q = (url.searchParams.get('q') ?? '').trim();
	const ask = url.searchParams.get('ia') === '1';
	const when = url.searchParams.get('when') ?? '';
	const ip = visitorIp(request, getClientAddress);
	setHeaders({ 'cache-control': 'no-store' });
	try {
		if (!q) {
			const home = await backendGet<HomeResponse>('/api/home', ip, fetch);
			return { q, ask, when, home, search: null, error: null };
		}
		const p = new URLSearchParams({ q });
		for (const k of ['page', 'ia', 'e', 'when']) {
			const v = url.searchParams.get(k);
			if (v) p.set(k, v);
		}
		const search = await backendGet<SearchResponse>(`/api/search?${p}`, ip, fetch);
		return { q, ask, when, home: null, search, error: null };
	} catch (e) {
		const limited = e instanceof BackendError && e.status === 429;
		if (!limited) console.error('busca indisponível:', e);
		return {
			q,
			ask,
			when,
			home: null,
			search: null,
			error: limited
				? 'Muitas buscas em pouco tempo. Espere alguns segundos e tente de novo.'
				: 'A busca está indisponível agora. Tente de novo em instantes.'
		};
	}
};
