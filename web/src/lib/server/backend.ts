import { BACKEND_URL } from '$app/env/private';

/**
 * GET no backend (rede interna), repassando o IP do visitante para o log de buscas
 * e para os limites de uso.
 */
export async function backendGet<T>(path: string, clientIp: string, fetchFn: typeof fetch): Promise<T> {
	const r = await fetchFn(`${BACKEND_URL}${path}`, {
		headers: { 'x-forwarded-for': clientIp, accept: 'application/json' },
		signal: AbortSignal.timeout(15_000)
	});
	if (!r.ok) throw new Error(`backend respondeu HTTP ${r.status} em ${path}`);
	return (await r.json()) as T;
}
