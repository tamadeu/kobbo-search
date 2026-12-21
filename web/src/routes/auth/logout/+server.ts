import type { RequestHandler } from './$types';
import { logout } from '#lib/server/auth';

/** POST (formulário do menu da conta; o SvelteKit confere a origem). */
export const POST: RequestHandler = async ({ cookies }) => {
	await logout(cookies);
	return new Response(null, { status: 303, headers: { location: '/', 'cache-control': 'no-store' } });
};
