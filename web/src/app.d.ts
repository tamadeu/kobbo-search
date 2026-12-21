import type { Session } from '#lib/server/auth';

declare global {
	namespace App {
		interface Locals {
			/** sessão da Conta Kobbo (cookie cifrado), ou null */
			session: Session | null;
		}
	}
}
export {};
