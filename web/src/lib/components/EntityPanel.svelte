<script lang="ts">
	import type { Panel, PanelRef } from '#lib/types';
	import { searchHref } from '#lib/format';

	let { p, q }: { p: Panel; q: string } = $props();

	interface Summary {
		extract?: string;
		url?: string;
		image?: { author: string; license: string; license_url?: string; page: string } | null;
	}
	let summary = $state<Summary | null>(null);
	let failed = $state(false);
	let loaded = $state(false);
	let imgBroken = $state(false);

	// parágrafo da Wikipedia e crédito da imagem: a imagem só aparece com o crédito
	$effect(() => {
		const id = p.id;
		summary = null;
		failed = false;
		loaded = false;
		imgBroken = false;
		let alive = true;
		fetch('/api/entity/summary?id=' + encodeURIComponent(id))
			.then((r) => (r.status === 200 ? r.json() : null))
			.then((s: Summary | null) => {
				if (!alive) return;
				if (s) summary = s;
				else failed = true;
			})
			.catch(() => alive && (failed = true));
		return () => {
			alive = false;
		};
	});
	const credit = $derived(summary?.image ?? null);
	const showFig = $derived(p.image && !imgBroken && !failed);
	const reveal = $derived(loaded && !!credit);
	const refHref = (r: PanelRef, sameQ: boolean) => searchHref(sameQ ? q : r.label, { e: r.id });
	const onLoad = (img: HTMLImageElement) => {
		if (img.complete && img.naturalWidth) loaded = true;
	};
</script>

<section class="card kp" aria-label="Sobre {p.label}">
	{#if showFig && (summary === null || credit)}
		<figure class={["kp-fig", { contain: p.image_fit === 'contain' }]} hidden={!reveal}>
			<img
				src="/api/entity/image/{p.id}"
				alt={p.label}
				decoding="async"
				{@attach onLoad}
				onload={() => (loaded = true)}
				onerror={() => (imgBroken = true)}
			/>
			<figcaption class="kp-credit">
				{#if credit}
					<a href={credit.page} rel="noopener">Foto: {credit.author}</a> ·
					{#if credit.license_url}<a href={credit.license_url} rel="noopener license">{credit.license}</a
						>{:else}{credit.license}{/if}
				{/if}
			</figcaption>
		</figure>
	{/if}
	<h2 class="kp-title">{p.label}</h2>
	{#if p.desc}<p class="kp-desc">{p.desc}</p>{/if}
	{#if summary?.extract}
		<div class="kp-abs">
			<p class="kp-text">{summary.extract}</p>
			<a class="kp-wiki" href={summary.url} rel="noopener">Wikipedia</a>
		</div>
	{/if}
	{#if p.rows.length}
		<dl class="kp-facts">
			{#each p.rows as row (row.label)}
				<div class="kp-row">
					<dt>{row.label}</dt>
					<dd>
						{#each row.parts as part, i (i)}{#if i > 0}{row.sep}{/if}{#if part.id}<a
									href={searchHref(part.text, { e: part.id })}>{part.text}</a
								>{:else}{part.text}{/if}{/each}
					</dd>
				</div>
			{/each}
		</dl>
	{/if}
	{#if p.website || p.map_url}
		<div class="kp-links">
			{#if p.website}
				<a class="chip" href={p.website.url} rel="noopener">Site oficial<span class="kp-host">{p.website.host}</span></a>
			{/if}
			{#if p.map_url}<a class="chip" href={p.map_url} rel="noopener">Ver no mapa</a>{/if}
		</div>
	{/if}
	{#if p.others.length}
		<div class="kp-others">
			<p class="hint">Também pode ser</p>
			{#each p.others as r (r.id)}
				<a class="kp-other" href={refHref(r, true)}><span>{r.label}</span>{#if r.desc}<small>{r.desc}</small>{/if}</a>
			{/each}
		</div>
	{/if}
	{#if p.related.length}
		<div class="kp-related">
			<h3 class="kp-sub">Veja também</h3>
			<div class="kp-rel-grid">
				{#each p.related as r (r.id)}
					<a class="kp-rel" href={refHref(r, false)}
						><span class="kp-rel-t">{r.label}</span>{#if r.desc}<small>{r.desc}</small>{/if}</a
					>
				{/each}
			</div>
		</div>
	{/if}
	<p class="kp-src">
		Dados: <a href={p.wikidata_url} rel="noopener">Wikidata</a> · texto: Wikipedia (CC BY-SA)
	</p>
</section>
