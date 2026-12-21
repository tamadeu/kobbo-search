import type { PageServerLoad } from './$types';

const MESSAGES: Record<string, string> = {
	expirou: 'O login expirou ou foi aberto em outra aba. Tente de novo.',
	cancelado: 'O login não foi concluído na Conta Kobbo.',
	indisponivel: 'Não deu para falar com a Conta Kobbo agora. Tente de novo em instantes.',
	falhou: 'Não deu para concluir o login. Tente de novo.'
};

export const load: PageServerLoad = ({ url, setHeaders }) => {
	setHeaders({ 'cache-control': 'no-store' });
	return { message: MESSAGES[url.searchParams.get('m') ?? ''] ?? MESSAGES.falhou };
};
