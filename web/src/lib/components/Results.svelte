<script lang="ts">
	import type { SearchResponse } from '#lib/types';
	import { fmtInt, hostBadge, pubDate, searchHref, urlPath } from '#lib/format';
	import { saveRecent } from '#lib/recent';
	import Answer from './Answer.svelte';
	import EntityPanel from './EntityPanel.svelte';
	import Related from './Related.svelte';

	let {
		search,
		q,
		when = '',
		ask = false,
		signedIn = false
	}: { search: SearchResponse; q: string; when?: string; ask?: boolean; signedIn?: boolean } = $props();
	const PERIODS: [string, string][] = [
		['', 'Qualquer data'],
		['d', '24 horas'],
		['s', 'Semana'],
		['m', 'Mês'],
		['a', 'Ano']
	];
	const periodHref = (w: string) => searchHref(q, { when: w || undefined, ia: ask ? 1 : undefined });

	// sem conta, guarda a busca nas recentes deste aparelho quando houve resultado
	// (com a Conta Kobbo, quem guarda é o servidor)
	$effect(() => {
		if (!signedIn && search.hits.length) saveRecent(q);
	});

	function click(url: string, pos: number) {
		const d = JSON.stringify({ q, url, pos });
		try {
			navigator.sendBeacon('/api/click', new Blob([d], { type: 'application/json' }));
		} catch {
			/* sem registro do clique */
		}
	}
	const secs = $derived((search.took_ms / 1000).toFixed(2).replace('.', ','));
	const hasSide = $derived(!!search.entity || search.related.length > 0);
	const pageHref = (n: number) => searchHref(q, { page: n, when: when || undefined });
</script>

<div class="cols">
	<div class="col-main">
		{#if search.corrected_from}
			<p class="fix">
				Mostrando resultados para <a href={searchHref(search.query)}>{search.query}</a>. Nada encontrado para
				<i>{search.corrected_from}</i>.
			</p>
		{:else if search.did_you_mean}
			<p class="fix">Você quis dizer <a href={searchHref(search.did_you_mean)}>{search.did_you_mean}</a>?</p>
		{/if}

		{#if search.answer.enabled && search.page === 1 && search.hits.length}
			<Answer q={search.query} auto={search.answer.auto} related={search.related} />
		{/if}

		<div class="sec-head web">
			<h2 class="label">Na web</h2>
			{#if search.total > 0}<span class="hint">Cerca de {fmtInt(search.total)} · {secs} s</span>{/if}
		</div>
		<nav class="periods" aria-label="Período">
			{#each PERIODS as [w, label] (w)}
				<a href={periodHref(w)} class={['period', { on: w === when }]} aria-current={w === when ? 'page' : undefined}>{label}</a>
			{/each}
		</nav>

		{#if !search.hits.length}
			<p class="card empty">
				Nenhum resultado para <b>{search.query}</b>{#if when}&nbsp;neste período{/if}. Tente outras palavras{#if when}, outro período{/if} ou menos termos.
			</p>
		{/if}

		{#each search.hits as hit, i (hit.url)}
			{const badge = $derived(hostBadge(hit.host))}
			{const path = $derived(urlPath(hit.url))}
			{const pos = $derived(search.offset + i + 1)}
			<article class="card hit">
				<a class="hit-link" href={hit.url} rel="noopener" onmousedown={() => click(hit.url, pos)}>
					<span class="src"
						><span class="fav" aria-hidden="true" style="background:{badge.bg};color:{badge.fg}">{badge.letter}</span
						><span class="src-txt"
							><span class="host">{hit.host.replace(/^www\./, '')}</span>{#if path}<span class="path">{` › ${path}`}</span
								>{/if}</span
						></span
					>
					<span class="title">{hit.title || hit.url}</span>
				</a>
				<p class="snippet">
					{#if hit.source === 'mojeek'}<a class="via" href="https://www.mojeek.com/" rel="noopener" title="Resultado do índice do Mojeek">via Mojeek</a>{/if}{#if hit.published}<span class="pub">{`${pubDate(hit.published)} — `}</span>{/if}{@html hit.snippet}
				</p>
			</article>
		{/each}

		{#if !(search.answer.enabled && search.page === 1 && search.hits.length) && search.related.length}
			<section class="card related only-m"><Related items={search.related} /></section>
		{/if}

		{#if search.pages > 1}
			<nav class="pager" aria-label="Páginas">
				{#if search.page > 1}<a class="chip" href={pageHref(search.page - 1)}>‹ Anterior</a>{/if}
				<span class="hint">Página {search.page} de {search.pages}</span>
				{#if search.page < search.pages}<a class="chip strong" href={pageHref(search.page + 1)}>Próxima ›</a>{/if}
			</nav>
		{/if}
	</div>
	{#if hasSide}
		<aside class="col-side">
			{#if search.entity}
				{#key search.entity.id}<EntityPanel p={search.entity} {q} />{/key}
			{/if}
			{#if search.related.length}
				<section class="card related only-d"><Related items={search.related} side /></section>
			{/if}
		</aside>
	{/if}
</div>
