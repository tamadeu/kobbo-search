<script lang="ts">
	import Logo from './Logo.svelte';
	import Account from './Account.svelte';
	import { loadRecent, RECENT_EVENT, sameQuery, type Recent } from '#lib/recent';
	import { searchHref } from '#lib/format';

	type User = { name: string; email: string } | null;
	let {
		q,
		ask,
		askEnabled,
		history = null,
		user = null,
		authEnabled = false,
		accountUrl = ''
	}: {
		q: string;
		ask: boolean;
		askEnabled: boolean;
		/** histórico da conta; null = sem conta (usa o do aparelho) */
		history?: Recent[] | null;
		user?: User;
		authEnabled?: boolean;
		accountUrl?: string;
	} = $props();
	let local = $state<Recent[]>([]);
	// sem conta: lê do aparelho e acompanha as buscas novas
	$effect(() => {
		const read = () => (local = loadRecent());
		read();
		window.addEventListener(RECENT_EVENT, read);
		return () => window.removeEventListener(RECENT_EVENT, read);
	});
	const recent = $derived((history ?? local).slice(0, 12));
	const buscar = $derived(q ? searchHref(q) : '/');
	const perguntar = $derived(q ? searchHref(q, { ia: 1 }) : '/?ia=1');
</script>

<aside class="side" aria-label="Navegação">
	<Logo extra="side-logo" />
	<a href={ask ? '/?ia=1' : '/'} class="side-new"
		><svg aria-hidden="true" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M12 5v14M5 12h14" /></svg>Nova busca</a
	>
	{#if askEnabled}
		<nav class="side-modes" aria-label="Modo">
			<a href={buscar} class={["side-item", { on: !ask }]} aria-current={!ask ? 'page' : undefined}>Buscar</a>
			<a href={perguntar} class={["side-item", { on: ask }]} aria-current={ask ? 'page' : undefined}>Perguntar</a>
		</nav>
	{/if}
	<div class="side-recent">
		<h2 class="label side-label">Recentes</h2>
		<div id="side-recent-list">
			{#each recent as r (r.q)}
				{const on = $derived(sameQuery(r.q, q))}
				<a href={searchHref(r.q)} class={{ on }} aria-current={on ? 'page' : undefined}><span>{r.q}</span></a>
			{/each}
		</div>
		<p class="hint side-empty" hidden={recent.length > 0}>
			{#if history}
				Suas buscas aparecem aqui e ficam na sua Conta Kobbo.
			{:else}
				Suas buscas aparecem aqui e ficam só neste aparelho.
			{/if}
		</p>
	</div>
	<div class="side-account">
		<Account {user} {authEnabled} {accountUrl} variant="row" />
	</div>
</aside>
