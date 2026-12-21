import type { Cookies } from '@sveltejs/kit';
import { KOBBO_CLIENT_ID, KOBBO_CLIENT_SECRET, KOBBO_ISSUER, SESSION_SECRET } from '$app/env/private';
import { randomToken, seal, sha256url, unseal } from './crypto';

/**
 * Login com a Conta Kobbo (OpenID Connect, código de autorização + PKCE, app confidencial).
 * A sessão fica num cookie cifrado (AES-GCM) com os tokens; nada é guardado no servidor.
 */

export const SESSION_COOKIE = 'kobbo_session';
const LOGIN_COOKIE = 'kobbo_login';
const SESSION_DAYS = 30;
/** Renova o access token quando faltar menos que isso. */
const REFRESH_EARLY_MS = 60_000;

export interface Session {
	sub: string;
	name: string;
	email: string;
	/** access token (JWT de 10 min) */
	at: string;
	/** refresh token (rotativo) */
	rt: string | null;
	/** validade do access token, em ms */
	exp: number;
}

interface PendingLogin {
	state: string;
	nonce: string;
	verifier: string;
	next: string;
	t: number;
}

interface Discovery {
	issuer: string;
	authorization_endpoint: string;
	token_endpoint: string;
	revocation_endpoint?: string;
}

interface TokenResponse {
	access_token: string;
	expires_in: number;
	refresh_token?: string;
	id_token?: string;
}

export const authEnabled = () => !!KOBBO_CLIENT_SECRET && SESSION_SECRET.length >= 32;

if (KOBBO_CLIENT_SECRET && SESSION_SECRET.length < 32) {
	console.warn('SESSION_SECRET precisa de 32+ caracteres: login com a Conta Kobbo desligado');
}

let discovery: Promise<Discovery> | null = null;
function getDiscovery(): Promise<Discovery> {
	discovery ??= fetch(`${KOBBO_ISSUER}/.well-known/openid-configuration`, {
		signal: AbortSignal.timeout(10_000)
	})
		.then(async (r) => {
			if (!r.ok) throw new Error(`discovery HTTP ${r.status}`);
			const d = (await r.json()) as Discovery;
			if (d.issuer !== KOBBO_ISSUER) throw new Error(`issuer ${d.issuer} difere de KOBBO_ISSUER`);
			return d;
		})
		.catch((e) => {
			discovery = null; // tenta de novo na próxima
			throw e;
		});
	return discovery;
}

/** Só caminhos deste site (evita open redirect). */
export function safeNext(next: string | null | undefined): string {
	if (!next || !next.startsWith('/') || next.startsWith('//') || next.startsWith('/\\')) return '/';
	return next;
}

const cookieOpts = (path: string, maxAge: number) => ({ path, httpOnly: true, sameSite: 'lax' as const, maxAge });

export async function startLogin(cookies: Cookies, origin: string, next: string): Promise<string> {
	const d = await getDiscovery();
	const pending: PendingLogin = {
		state: randomToken(),
		nonce: randomToken(),
		verifier: randomToken(),
		next: safeNext(next),
		t: Date.now()
	};
	cookies.set(LOGIN_COOKIE, seal(SESSION_SECRET, pending), cookieOpts('/auth', 600));
	const u = new URL(d.authorization_endpoint);
	u.search = new URLSearchParams({
		response_type: 'code',
		client_id: KOBBO_CLIENT_ID,
		redirect_uri: `${origin}/auth/callback`,
		scope: 'openid profile email offline_access',
		state: pending.state,
		nonce: pending.nonce,
		code_challenge: sha256url(pending.verifier),
		code_challenge_method: 'S256'
	}).toString();
	return u.toString();
}

/** Lê o payload de um JWT sem conferir a assinatura (ver finishLogin). */
function jwtPayload(token: string): Record<string, unknown> {
	const part = token.split('.')[1];
	if (!part) throw new Error('JWT inválido');
	return JSON.parse(Buffer.from(part, 'base64url').toString('utf8'));
}

async function tokenRequest(body: Record<string, string>): Promise<TokenResponse> {
	const d = await getDiscovery();
	const basic = Buffer.from(
		`${encodeURIComponent(KOBBO_CLIENT_ID)}:${encodeURIComponent(KOBBO_CLIENT_SECRET)}`
	).toString('base64');
	const r = await fetch(d.token_endpoint, {
		method: 'POST',
		headers: { authorization: `Basic ${basic}`, 'content-type': 'application/x-www-form-urlencoded' },
		body: new URLSearchParams(body),
		signal: AbortSignal.timeout(10_000)
	});
	const json = (await r.json().catch(() => ({}))) as TokenResponse & { error?: string };
	if (!r.ok) throw new TokenError(json.error ?? `HTTP ${r.status}`);
	return json;
}

export class TokenError extends Error {}

export class LoginError extends Error {}

/**
 * Callback: confere o state (contra o cookie deste navegador), troca o código e abre a sessão.
 * O ID token chega direto do token endpoint, por TLS e com o app autenticado; por isso a
 * assinatura pode ser dispensada (OIDC Core 3.1.3.7, item 6). Emissor, público, validade e
 * nonce são conferidos.
 */
export async function finishLogin(cookies: Cookies, origin: string, params: URLSearchParams): Promise<string> {
	const pending = unseal<PendingLogin>(SESSION_SECRET, cookies.get(LOGIN_COOKIE));
	cookies.delete(LOGIN_COOKIE, { path: '/auth' });
	if (!pending || Date.now() - pending.t > 600_000 || params.get('state') !== pending.state) {
		throw new LoginError('O login expirou. Tente de novo.');
	}
	if (params.get('error')) throw new LoginError('A Conta Kobbo não confirmou o login.');
	const d = await getDiscovery();
	const iss = params.get('iss');
	if (iss && iss !== d.issuer) throw new LoginError('Resposta de outro provedor.');
	const code = params.get('code');
	if (!code) throw new LoginError('Resposta sem código.');

	const t = await tokenRequest({
		grant_type: 'authorization_code',
		code,
		redirect_uri: `${origin}/auth/callback`,
		code_verifier: pending.verifier
	});
	if (!t.id_token) throw new LoginError('Resposta sem ID token.');
	const id = jwtPayload(t.id_token);
	const aud = Array.isArray(id.aud) ? id.aud : [id.aud];
	if (
		id.iss !== d.issuer ||
		!aud.includes(KOBBO_CLIENT_ID) ||
		typeof id.exp !== 'number' ||
		id.exp * 1000 < Date.now() - 30_000 ||
		id.nonce !== pending.nonce ||
		typeof id.sub !== 'string'
	) {
		throw new LoginError('ID token inválido.');
	}
	writeSession(cookies, {
		sub: id.sub,
		name: typeof id.name === 'string' ? id.name : '',
		email: typeof id.email === 'string' ? id.email : '',
		at: t.access_token,
		rt: t.refresh_token ?? null,
		exp: Date.now() + t.expires_in * 1000
	});
	return pending.next;
}

export function readSession(cookies: Cookies): Session | null {
	if (!authEnabled()) return null;
	return unseal<Session>(SESSION_SECRET, cookies.get(SESSION_COOKIE));
}

function writeSession(cookies: Cookies, s: Session) {
	cookies.set(SESSION_COOKIE, seal(SESSION_SECRET, s), cookieOpts('/', SESSION_DAYS * 86400));
}

export function clearSession(cookies: Cookies) {
	cookies.delete(SESSION_COOKIE, { path: '/' });
}

/**
 * Renovações em andamento (e recentes), por refresh token. O refresh token é rotativo e
 * a Conta Kobbo revoga a família se um já usado voltar; duas abas pedindo a página ao mesmo
 * tempo mandariam o mesmo token. Aqui a segunda espera a primeira e recebe o mesmo resultado.
 */
const inflight = new Map<string, { at: number; p: Promise<TokenResponse> }>();

function refreshOnce(rt: string): Promise<TokenResponse> {
	const now = Date.now();
	for (const [k, v] of inflight) if (now - v.at > 120_000) inflight.delete(k);
	const hit = inflight.get(rt);
	if (hit) return hit.p;
	const p = tokenRequest({ grant_type: 'refresh_token', refresh_token: rt });
	inflight.set(rt, { at: now, p });
	p.catch(() => {});
	return p;
}

/**
 * Access token válido para chamar o backend, renovando se preciso.
 * Sem sessão ou com a renovação recusada (conta saiu, sessão revogada), devolve null e
 * apaga o cookie.
 */
export async function accessToken(cookies: Cookies, s: Session): Promise<string | null> {
	if (s.exp - Date.now() > REFRESH_EARLY_MS) return s.at;
	if (!s.rt) {
		clearSession(cookies);
		return null;
	}
	try {
		const t = await refreshOnce(s.rt);
		const next: Session = {
			...s,
			at: t.access_token,
			rt: t.refresh_token ?? null,
			exp: Date.now() + t.expires_in * 1000
		};
		Object.assign(s, next);
		writeSession(cookies, next);
		return next.at;
	} catch (e) {
		if (e instanceof TokenError) {
			clearSession(cookies);
			return null;
		}
		// Conta Kobbo fora do ar: segue sem conta nesta requisição, mantém a sessão
		console.error('renovação do token falhou:', e);
		return null;
	}
}

/** Sair: revoga o refresh token na Conta Kobbo (a sessão lá continua) e apaga o cookie. */
export async function logout(cookies: Cookies) {
	const s = readSession(cookies);
	clearSession(cookies);
	if (!s?.rt) return;
	try {
		const d = await getDiscovery();
		if (!d.revocation_endpoint) return;
		const basic = Buffer.from(
			`${encodeURIComponent(KOBBO_CLIENT_ID)}:${encodeURIComponent(KOBBO_CLIENT_SECRET)}`
		).toString('base64');
		await fetch(d.revocation_endpoint, {
			method: 'POST',
			headers: { authorization: `Basic ${basic}`, 'content-type': 'application/x-www-form-urlencoded' },
			body: new URLSearchParams({ token: s.rt, token_type_hint: 'refresh_token' }),
			signal: AbortSignal.timeout(5_000)
		});
	} catch (e) {
		console.error('revogação do refresh token falhou:', e);
	}
}

export const accountUrl = () => KOBBO_ISSUER;
