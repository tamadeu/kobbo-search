import type { RequestHandler } from './$types';
import { authEnabled, startLogin } from '#lib/server/auth';

const go = (location: string) => new Response(null, { status: 303, headers: { location, 'cache-control': 'no-store' } });

/** Manda para a Conta Kobbo; `?next=/caminho` volta para onde a pessoa estava. */
export const GET: RequestHandler = async ({ url, cookies }) => {
	if (!authEnabled()) return go('/');
	try {
		return go(await startLogin(cookies, url.origin, url.searchParams.get('next') ?? '/'));
	} catch (e) {
		console.error('login: Conta Kobbo indisponível:', e);
		return go('/auth/erro?m=indisponivel');
	}
};
