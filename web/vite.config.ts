import adapter from '@sveltejs/adapter-node';
import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vite';

// Em desenvolvimento, /api e /admin vão para o backend (em produção quem faz isso é o Traefik).
const backend = process.env.BACKEND_URL ?? 'http://127.0.0.1:8080';

export default defineConfig({
	plugins: [sveltekit({ adapter: adapter() })],
	server: {
		proxy: {
			'/api': { target: backend, changeOrigin: false },
			'/admin': { target: backend, changeOrigin: false }
		}
	}
});
