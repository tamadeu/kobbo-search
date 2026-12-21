import type { RequestHandler } from './$types';
import { finishLogin, LoginError } from '#lib/server/auth';

const go = (location: string) => new Response(null, { status: 303, headers: { location, 'cache-control': 'no-store' } });

export const GET: RequestHandler = async ({ url, cookies }) => {
	try {
		const next = await finishLogin(cookies, url.origin, url.searchParams);
		return go(next);
	} catch (e) {
		if (e instanceof LoginError) {
			const m = url.searchParams.get('error') ? 'cancelado' : 'expirou';
			return go(`/auth/erro?m=${m}`);
		}
		console.error('login: falha no callback:', e);
		return go('/auth/erro?m=falhou');
	}
};
