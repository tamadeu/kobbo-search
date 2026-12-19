// Checagem do contêiner: só diz que o servidor do frontend está de pé.
export const GET = () => new Response('ok', { headers: { 'cache-control': 'no-store' } });
