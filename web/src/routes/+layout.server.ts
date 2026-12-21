import type { LayoutServerLoad } from './$types';
import { accountUrl, authEnabled } from '#lib/server/auth';

export const load: LayoutServerLoad = ({ locals }) => {
	const s = locals.session;
	return {
		authEnabled: authEnabled(),
		accountUrl: accountUrl(),
		user: s ? { name: s.name, email: s.email } : null
	};
};
