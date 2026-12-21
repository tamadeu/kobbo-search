<script lang="ts">
	import { page } from '$app/state';

	type User = { name: string; email: string } | null;
	let {
		user,
		authEnabled,
		accountUrl,
		variant = 'button'
	}: { user: User; authEnabled: boolean; accountUrl: string; variant?: 'button' | 'row' } = $props();

	const next = $derived(page.url.pathname + page.url.search);
	const loginHref = $derived(`/auth/login?${new URLSearchParams({ next })}`);
	const label = $derived(user?.name || user?.email || '');
	const initials = $derived.by(() => {
		const parts = label.trim().split(/\s+/).filter(Boolean);
		if (!parts.length) return '?';
		if (parts.length === 1) return parts[0].slice(0, 1).toUpperCase();
		return (parts[0][0] + parts[parts.length - 1][0]).toUpperCase();
	});
	let menu = $state<HTMLDetailsElement | null>(null);
	// fecha o menu ao clicar fora ou com Esc
	$effect(() => {
		const close = (e: Event) => {
			if (!menu?.open) return;
			if (e instanceof KeyboardEvent ? e.key === 'Escape' : !menu.contains(e.target as Node)) menu.open = false;
		};
		document.addEventListener('click', close);
		document.addEventListener('keydown', close);
		return () => {
			document.removeEventListener('click', close);
			document.removeEventListener('keydown', close);
		};
	});
</script>

{#if user}
	<details class={['acct', variant]} bind:this={menu}>
		<summary aria-label="Sua conta">
			<span class="avatar" aria-hidden="true">{initials}</span>
			{#if variant === 'row'}
				<span class="acct-text"><span class="acct-name">{user.name || 'Sua conta'}</span><span class="acct-mail">{user.email}</span></span>
			{/if}
		</summary>
		<div class="acct-menu" role="menu">
			<div class="acct-head">
				<strong>{user.name || 'Conta Kobbo'}</strong>
				<span>{user.email}</span>
			</div>
			<p class="acct-note">Suas buscas ficam salvas na sua conta, em todos os aparelhos.</p>
			<a role="menuitem" href={accountUrl} target="_blank" rel="noopener">Gerenciar a Conta Kobbo</a>
			<form method="POST" action="/auth/logout">
				<button role="menuitem" type="submit">Sair</button>
			</form>
		</div>
	</details>
{:else if authEnabled}
	<a class={['acct-login', variant]} href={loginHref}>
		<svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="8" r="4" /><path d="M4 21a8 8 0 0 1 16 0" /></svg>
		Entrar
	</a>
{/if}
