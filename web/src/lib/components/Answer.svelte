<script lang="ts">
	import Related from './Related.svelte';

	let { q, auto, related }: { q: string; auto: boolean; related: string[] } = $props();

	interface Source {
		n: number;
		url: string;
		title?: string;
	}
	let started = $state(false);
	let loading = $state(false);
	let text = $state('');
	let failure = $state('');
	let sources = $state<Source[]>([]);
	let es: EventSource | null = null;

	const esc = (s: string) =>
		s.replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]!);
	const host = (u: string) => {
		try {
			return new URL(u).hostname.replace(/^www\./, '');
		} catch {
			return u;
		}
	};
	// [n] vira link para a fonte n
	const html = $derived(
		esc(text)
			.replace(/\[(\d+)\]/g, (m, n) => {
				const s = sources[Number(n) - 1];
				return s ? `<a class="cite" rel="noopener" href="${esc(s.url)}">${n}</a>` : m;
			})
			.replace(/\n/g, '<br>')
	);

	function start() {
		es?.close();
		started = true;
		loading = true;
		text = '';
		failure = '';
		sources = [];
		const src = new EventSource('/api/answer?q=' + encodeURIComponent(q));
		es = src;
		src.addEventListener('sources', (e) => (sources = JSON.parse((e as MessageEvent).data)));
		src.addEventListener('delta', (e) => (text += (e as MessageEvent).data));
		src.addEventListener('done', () => {
			src.close();
			loading = false;
		});
		src.addEventListener('error', (e) => {
			src.close();
			loading = false;
			const d = (e as MessageEvent).data;
			if (d) failure = d;
			else if (!text) failure = 'Não foi possível gerar o resumo agora.';
		});
	}

	// nova busca: recomeça (ou espera o botão)
	$effect(() => {
		void q;
		started = false;
		loading = false;
		text = '';
		failure = '';
		sources = [];
		if (auto) start();
		return () => es?.close();
	});
</script>

<section id="answer" class={["card answer", { loading }]} aria-live="polite">
	<div class="ans-head">
		<svg aria-hidden="true" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3l2.2 5.8L20 11l-5.8 2.2L12 19l-2.2-5.8L4 11l5.8-2.2z" /></svg>Resumo
	</div>
	<p class="ans-title only-d">{q}</p>
	<div class="ans-body">{#if failure}{failure}{:else if started && !text && loading}Lendo as páginas…{:else}{@html html}{/if}</div>
	{#if !started}
		<button class="ans-btn" type="button" onclick={start}>Resumir com IA</button>
	{/if}
	<div class="ans-src">
		{#each sources as s (s.n)}
			<a href={s.url} rel="noopener" title={s.title || s.url}>{s.n} · {host(s.url)}</a>
		{/each}
	</div>
	<p class="ans-note" hidden={!started}>Gerado por IA a partir das páginas abaixo. Confira nas fontes.</p>
	<form class="follow only-d" action="/" method="get">
		<label for="fq" class="sr">Fazer outra pergunta</label>
		<input id="fq" name="q" placeholder="Faça outra pergunta…" autocomplete="off" />
		<input type="hidden" name="ia" value="1" />
		<button class="go sq" aria-label="Perguntar"
			><svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 19V5M5 12l7-7 7 7" /></svg></button
		>
	</form>
	{#if related.length}
		<div class="only-m"><div class="divider"></div><Related items={related} /></div>
	{/if}
</section>
