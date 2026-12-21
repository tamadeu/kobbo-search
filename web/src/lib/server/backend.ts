import { BACKEND_URL } from '$app/env/private';

/** Resposta do backend que não foi 2xx. */
export class BackendError extends Error {
	constructor(
		public status: number,
		path: string
	) {
		super(`backend respondeu HTTP ${status} em ${path}`);
	}
}

/**
 * GET no backend (rede interna), repassando o IP do visitante para o log de buscas
 * e para o limite de uso por IP.
 */
export async function backendGet<T>(path: string, clientIp: string, fetchFn: typeof fetch): Promise<T> {
	const r = await fetchFn(`${BACKEND_URL}${path}`, {
		headers: { 'x-forwarded-for': clientIp, accept: 'application/json' },
		signal: AbortSignal.timeout(15_000)
	});
	if (!r.ok) throw new BackendError(r.status, path);
	return (await r.json()) as T;
}

/**
 * IP do visitante: o último endereço do X-Forwarded-For (o que o Traefik viu; os
 * anteriores podem ser inventados pelo cliente). Assim funciona mesmo sem configurar
 * ADDRESS_HEADER no adapter-node.
 */
export function visitorIp(request: Request, fallback: () => string): string {
	const last = request.headers.get('x-forwarded-for')?.split(',').pop()?.trim();
	if (last) return last;
	try {
		return fallback();
	} catch {
		return 'local';
	}
}

/** Chamada à API de conta do backend (/api/me/*) com o access token da Conta Kobbo. */
export async function backendAccount<T>(
	path: string,
	token: string,
	fetchFn: typeof fetch,
	init: { method?: string; body?: unknown } = {}
): Promise<T> {
	const r = await fetchFn(`${BACKEND_URL}${path}`, {
		method: init.method ?? 'GET',
		headers: {
			authorization: `Bearer ${token}`,
			accept: 'application/json',
			...(init.body !== undefined ? { 'content-type': 'application/json' } : {})
		},
		body: init.body !== undefined ? JSON.stringify(init.body) : undefined,
		signal: AbortSignal.timeout(10_000)
	});
	if (!r.ok) throw new BackendError(r.status, path);
	return (await r.json()) as T;
}
