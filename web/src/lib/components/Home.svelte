<script lang="ts">
	import type { Snippet } from 'svelte';
	import Logo from './Logo.svelte';
	import type { HomeResponse } from '#lib/types';
	import { fmtInt, searchHref } from '#lib/format';
	import { ago, clearRecent, loadRecent, type Recent } from '#lib/recent';

	let { home, error, dock }: { home: HomeResponse | null; error: string | null; dock: Snippet } = $props();

	let greet = $state('Olá');
	let recent = $state<Recent[]>([]);
	$effect(() => {
		const h = new Date().getHours();
		greet = h < 5 ? 'Boa noite' : h < 12 ? 'Bom dia' : h < 18 ? 'Boa tarde' : 'Boa noite';
		recent = loadRecent();
	});

	const TIPS: [string, string][] = [
		['"pão de fermentação natural"', '"frase exata"'],
		['imposto de renda site:gov.br', 'site:gov.br'],
		['receita bolo -chocolate', '-excluir palavra'],
		['vinho OR espumante', 'isto OR aquilo']
	];
	const top = $derived(home?.top ?? []);
</script>

<header class="topbar">
	<Logo />
	<a class="icon-btn" href="#recentes" aria-label="Buscas recentes"
		><svg aria-hidden="true" width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12a9 9 0 1 0 3-6.7L3 8" /><path d="M3 3v5h5" /><path d="M12 7v5l3 2" /></svg></a
	>
</header>
<section class="hello">
	<p class="greet">{greet}</p>
	<h1>O que você quer encontrar hoje?</h1>
</section>
{@render dock()}
{#if recent.length}
	<section class="sec" id="recentes">
		<div class="sec-head">
			<h2 class="label">Continuar<span class="only-d"> de onde parou</span></h2>
			<button
				type="button"
				class="link-btn"
				onclick={() => {
					clearRecent();
					recent = [];
				}}>Limpar</button
			>
		</div>
		<div class="recent">
			{#each recent as r (r.q)}
				<a class="rcard" href={searchHref(r.q)}
					><span class="rmeta"><span class="dot"></span>{ago(r.t)}</span><span class="rq-t">{r.q}</span></a
				>
			{/each}
		</div>
		<p class="hint">Suas buscas ficam só neste aparelho.</p>
	</section>
{/if}
<section class="sec explore">
	{#if top.length}
		<h2 class="label">Em alta</h2>
		<div class="chips">
			{#each top as t (t)}<a class="chip" href={searchHref(t)}>{t}</a>{/each}
		</div>
	{:else}
		<h2 class="label">Dicas de busca</h2>
		<div class="chips">
			{#each TIPS as [q, label] (q)}<a class="chip" href={searchHref(q)}>{label}</a>{/each}
		</div>
	{/if}
</section>
{#if error}
	<p class="hint foot">{error}</p>
{:else if home}
	<p class="hint foot">{fmtInt(home.docs)} páginas no índice · <a href="/bot">Sobre o robô</a></p>
{/if}
