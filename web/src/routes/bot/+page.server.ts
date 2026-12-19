import { BOT_CONTACT_EMAIL } from '$app/env/private';
import type { PageServerLoad } from './$types';

export const load: PageServerLoad = ({ setHeaders }) => {
	setHeaders({ 'cache-control': 'public, max-age=3600' });
	return { contact: BOT_CONTACT_EMAIL };
};
