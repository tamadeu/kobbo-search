<script lang="ts">
	import Sidebar from '#lib/components/Sidebar.svelte';
	import Dock from '#lib/components/Dock.svelte';
	import Home from '#lib/components/Home.svelte';
	import Results from '#lib/components/Results.svelte';
	import Logo from '#lib/components/Logo.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
	const askEnabled = $derived(data.search ? data.search.answer.enabled : (data.home?.answer_enabled ?? false));
	let canShare = $state(false);
	$effect(() => {
		canShare = typeof navigator !== 'undefined' && !!navigator.share;
	});
	const share = () =>
		navigator.share({ title: `${data.q} - Kobbo Search`, url: location.href }).catch(() => {});
</script>

<svelte:head>
	<title>{data.q ? `${data.q} - Kobbo Search` : 'Kobbo Search'}</title>
</svelte:head>

<div class="app {data.q ? 'serp' : 'home'}">
	<Sidebar
		q={data.q}
		ask={data.ask}
		{askEnabled}
		history={data.history}
		user={data.user}
		authEnabled={data.authEnabled}
		accountUrl={data.accountUrl}
	/>
	<main class="wrap">
		{#if data.q}
			<header class="rhead">
				<a href="/" class="icon-btn plain" aria-label="Início">
					<svg aria-hidden="true" width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M15 18l-6-6 6-6" /></svg>
				</a>
				<h1><Logo extra="sm" /><span class="rq">{data.q}</span></h1>
				{#if canShare}
					<button type="button" class="icon-btn" aria-label="Compartilhar busca" onclick={share}>
						<svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 15V3M7 8l5-5 5 5" /><path d="M5 13v6a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-6" /></svg>
					</button>
				{/if}
			</header>
			<Dock q={data.q} ask={data.ask} {askEnabled} />
			{#if data.search}
				<Results search={data.search} q={data.q} when={data.when} ask={data.ask} signedIn={!!data.user} />
			{:else}
				<p class="card empty">{data.error}</p>
			{/if}
		{:else}
			<Home
				home={data.home}
				error={data.error}
				history={data.history}
				user={data.user}
				authEnabled={data.authEnabled}
				accountUrl={data.accountUrl}
			>
				{#snippet dock()}
					<Dock q="" ask={data.ask} {askEnabled} />
				{/snippet}
			</Home>
		{/if}
	</main>
</div>
