import { defineEnvVars } from '@sveltejs/kit/env';

export const variables = defineEnvVars({
	BACKEND_URL: {
		description: 'Endereço interno do backend (rede do Docker), ex: http://kobbo-search:8080',
		schema: (v) => (v && v.trim() ? v.trim().replace(/\/+$/, '') : 'http://127.0.0.1:8080')
	},
	BOT_CONTACT_EMAIL: {
		description: 'E-mail para donos de site falarem sobre o KobboBot (mostrado em /bot)',
		schema: (v) => (v && v.includes('@') ? v.trim() : '')
	},
	PROXY_BACKEND: {
		description:
			'"true" faz este servidor repassar /api e /admin ao backend (quando nada roteia por caminho)',
		schema: (v) => v === 'true'
	}
});
