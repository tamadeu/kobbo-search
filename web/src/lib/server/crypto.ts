import { createCipheriv, createDecipheriv, createHash, randomBytes } from 'node:crypto';

/** Cifra JSON com AES-256-GCM (chave derivada do segredo). Formato: base64url(iv|tag|dados). */
export function seal(secret: string, value: unknown): string {
	const key = createHash('sha256').update(secret).digest();
	const iv = randomBytes(12);
	const c = createCipheriv('aes-256-gcm', key, iv);
	const data = Buffer.concat([c.update(JSON.stringify(value), 'utf8'), c.final()]);
	return Buffer.concat([iv, c.getAuthTag(), data]).toString('base64url');
}

/** Abre o que `seal` cifrou; null se foi alterado, é de outra chave ou está corrompido. */
export function unseal<T>(secret: string, sealed: string | undefined): T | null {
	if (!sealed) return null;
	try {
		const raw = Buffer.from(sealed, 'base64url');
		if (raw.length < 29) return null;
		const key = createHash('sha256').update(secret).digest();
		const d = createDecipheriv('aes-256-gcm', key, raw.subarray(0, 12));
		d.setAuthTag(raw.subarray(12, 28));
		const out = Buffer.concat([d.update(raw.subarray(28)), d.final()]);
		return JSON.parse(out.toString('utf8')) as T;
	} catch {
		return null;
	}
}

export const randomToken = () => randomBytes(32).toString('base64url');
export const sha256url = (s: string) => createHash('sha256').update(s).digest('base64url');
