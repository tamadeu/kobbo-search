import type { PageServerLoad } from './$types';
import { BackendError, backendAccount, backendGet, visitorIp } from '#lib/server/backend';
import { accessToken } from '#lib/server/auth';
import type { HomeResponse, SearchResponse } from '#lib/types';
import type { Recent } from '#lib/recent';

type History = { items: Recent[] };

export const load: PageServerLoad = async ({ url, fetch, request, getClientAddress, setHeaders, locals, cookies }) => {
	const q = (url.searchParams.get('q') ?? '').trim();
	const ask = url.searchParams.get('ia') === '1';
	const when = url.searchParams.get('when') ?? '';
	const ip = visitorIp(request, getClientAddress);
	setHeaders({ 'cache-control': 'no-store' });

	// com a Conta Kobbo, o histórico vem do backend (null = sem conta: a página usa o do aparelho)
	const token = locals.session ? await accessToken(cookies, locals.session) : null;
	const listHistory = (): Promise<Recent[] | null> =>
		token
			? backendAccount<History>('/api/me/history', token, fetch)
					.then((r) => r.items)
					.catch((e) => {
						console.error('histórico indisponível:', e);
						return [];
					})
			: Promise.resolve(null);

	try {
		if (!q) {
			const [home, history] = await Promise.all([
				backendGet<HomeResponse>('/api/home', ip, fetch),
				listHistory()
			]);
			return { q, ask, when, home, search: null, error: null, history };
		}
		const p = new URLSearchParams({ q });
		for (const k of ['page', 'ia', 'e', 'when']) {
			const v = url.searchParams.get(k);
			if (v) p.set(k, v);
		}
		const firstPage = !url.searchParams.get('page') || url.searchParams.get('page') === '1';
		const [search, listed] = await Promise.all([
			backendGet<SearchResponse>(`/api/search?${p}`, ip, fetch),
			listHistory()
		]);
		let history = listed;
		// guarda a busca na conta quando houve resultado (como o histórico do aparelho)
		if (token && firstPage && search.hits.length) {
			history = await backendAccount<History>('/api/me/history', token, fetch, { method: 'POST', body: { q } })
				.then((r) => r.items)
				.catch(() => listed);
		}
		return { q, ask, when, home: null, search, error: null, history };
	} catch (e) {
		const limited = e instanceof BackendError && e.status === 429;
		if (!limited) console.error('busca indisponível:', e);
		return {
			q,
			ask,
			when,
			home: null,
			search: null,
			history: null,
			error: limited
				? 'Muitas buscas em pouco tempo. Espere alguns segundos e tente de novo.'
				: 'A busca está indisponível agora. Tente de novo em instantes.'
		};
	}
};
