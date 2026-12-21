import type { Handle } from '@sveltejs/kit/hooks';
import { BACKEND_URL, PROXY_BACKEND } from '$app/env/private';
import { visitorIp } from '#lib/server/backend';
import { readSession } from '#lib/server/auth';

/** Cabeçalhos que não podem ser repassados como vieram (fetch já descomprime o corpo). */
const HOP = ['connection', 'keep-alive', 'transfer-encoding', 'content-encoding', 'content-length', 'host'];

/**
 * Em produção o Traefik manda /api e /admin direto para o backend. Sem esse roteamento
 * (PROXY_BACKEND=true), este servidor repassa essas rotas, inclusive o streaming do
 * resumo com IA.
 */
export const handle: Handle = async ({ event, resolve }) => {
	const path = event.url.pathname;
	event.locals.session = readSession(event.cookies);
	const forBackend = path === '/api' || path.startsWith('/api/') || path === '/admin' || path.startsWith('/admin/');
	if (!PROXY_BACKEND || !forBackend) return resolve(event);

	const headers = new Headers(event.request.headers);
	for (const h of HOP) headers.delete(h);
	headers.set('x-forwarded-for', visitorIp(event.request, event.getClientAddress));
	const method = event.request.method;
	const hasBody = !['GET', 'HEAD'].includes(method);
	const r = await fetch(`${BACKEND_URL}${path}${event.url.search}`, {
		method,
		headers,
		body: hasBody ? event.request.body : undefined,
		redirect: 'manual',
		// @ts-expect-error: necessário no Node para enviar corpo em streaming
		duplex: hasBody ? 'half' : undefined
	});
	const out = new Headers(r.headers);
	for (const h of HOP) out.delete(h);
	return new Response(r.body, { status: r.status, statusText: r.statusText, headers: out });
};
