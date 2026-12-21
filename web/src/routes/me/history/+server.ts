import { json } from '@sveltejs/kit';
import type { RequestHandler } from './$types';
import { accessToken } from '#lib/server/auth';
import { BackendError, backendAccount } from '#lib/server/backend';
import type { Recent } from '#lib/recent';

/**
 * Histórico da conta para o navegador (o access token não sai do servidor).
 * GET lista · POST { items } traz as buscas deste aparelho · DELETE ?q= remove (sem q, tudo).
 */
async function call(event: Parameters<RequestHandler>[0], method: string, path: string, body?: unknown) {
	const s = event.locals.session;
	const token = s ? await accessToken(event.cookies, s) : null;
	if (!token) return json({ error: 'entre com a Conta Kobbo' }, { status: 401 });
	try {
		const r = await backendAccount<{ items: Recent[] }>(path, token, event.fetch, { method, body });
		return json(r, { headers: { 'cache-control': 'no-store' } });
	} catch (e) {
		const status = e instanceof BackendError ? e.status : 502;
		if (status >= 500) console.error('histórico:', e);
		return json({ error: 'histórico indisponível' }, { status });
	}
}

export const GET: RequestHandler = (event) => call(event, 'GET', '/api/me/history');

export const POST: RequestHandler = async (event) => {
	const body = (await event.request.json().catch(() => null)) as { items?: unknown } | null;
	if (!body || !Array.isArray(body.items)) return json({ error: 'informe items' }, { status: 400 });
	const items = body.items
		.filter((x): x is Recent => !!x && typeof x.q === 'string' && typeof x.t === 'number')
		.slice(0, 100);
	return call(event, 'POST', '/api/me/history', { items });
};

export const DELETE: RequestHandler = (event) => {
	const q = event.url.searchParams.get('q');
	return call(event, 'DELETE', `/api/me/history${q ? `?${new URLSearchParams({ q })}` : ''}`);
};
