<script lang="ts">
	import { goto } from '$app/navigation';
	import { searchHref } from '#lib/format';

	let { q, ask, askEnabled }: { q: string; ask: boolean; askEnabled: boolean } = $props();

	let value = $state('');
	let mode = $state<'0' | '1'>('0');
	// acompanha a busca da URL quando a página muda
	$effect.pre(() => {
		value = q;
		mode = ask ? '1' : '0';
	});

	let input = $state<HTMLInputElement>();
	let items = $state<string[]>([]);
	let sel = $state(-1);
	let timer: ReturnType<typeof setTimeout> | undefined;
	let listening = $state(false);
	let hasVoice = $state(false);
	let mac = $state(false);

	type SpeechCtor = new () => {
		lang: string;
		interimResults: boolean;
		start(): void;
		stop(): void;
		onresult: ((e: { results: ArrayLike<ArrayLike<{ transcript: string }> & { isFinal: boolean }> }) => void) | null;
		onend: (() => void) | null;
	};
	let rec: InstanceType<SpeechCtor> | null = null;
	const speech = (): SpeechCtor | undefined => {
		const w = window as unknown as { SpeechRecognition?: SpeechCtor; webkitSpeechRecognition?: SpeechCtor };
		return w.SpeechRecognition ?? w.webkitSpeechRecognition;
	};

	$effect(() => {
		hasVoice = !!speech();
		mac = /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent);
		// atalho: Ctrl/⌘ K ou / foca a busca
		const onKey = (e: KeyboardEvent) => {
			const t = e.target as HTMLElement;
			const typing = /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName || '') || t.isContentEditable;
			if (((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') || (e.key === '/' && !typing)) {
				e.preventDefault();
				input?.focus();
				input?.select();
			}
		};
		document.addEventListener('keydown', onKey);
		return () => document.removeEventListener('keydown', onKey);
	});

	function submit(text = value) {
		const v = text.trim();
		items = [];
		if (!v) {
			input?.focus();
			return;
		}
		// modo Buscar não precisa ir na URL
		goto(searchHref(v, { ia: mode === '1' ? 1 : undefined }));
		input?.blur();
	}

	function onInput() {
		clearTimeout(timer);
		const v = value;
		if (v.trim().length < 2) {
			items = [];
			return;
		}
		timer = setTimeout(async () => {
			try {
				const r = await fetch('/api/suggest?q=' + encodeURIComponent(v));
				// 429 (limite de uso) ou erro: sem sugestões desta vez
				const list: unknown = r.ok ? await r.json() : [];
				if (value === v) {
					items = Array.isArray(list) ? list : [];
					sel = -1;
				}
			} catch {
				/* sem sugestões */
			}
		}, 120);
	}

	function onKeydown(e: KeyboardEvent) {
		if (!items.length) return;
		if (e.key === 'ArrowDown') {
			sel = (sel + 1) % items.length;
			e.preventDefault();
		} else if (e.key === 'ArrowUp') {
			sel = (sel - 1 + items.length) % items.length;
			e.preventDefault();
		} else if (e.key === 'Enter' && sel >= 0) {
			value = items[sel];
		} else if (e.key === 'Escape') {
			items = [];
		}
	}

	function onMode() {
		if (q && value.trim()) submit();
	}

	function toggleMic() {
		if (rec) {
			rec.stop();
			return;
		}
		const SR = speech();
		if (!SR) return;
		rec = new SR();
		rec.lang = 'pt-BR';
		rec.interimResults = true;
		listening = true;
		rec.onresult = (e) => {
			value = Array.from(e.results)
				.map((r) => r[0].transcript)
				.join('');
			if (e.results[e.results.length - 1].isFinal) submit();
		};
		rec.onend = () => {
			rec = null;
			listening = false;
		};
		try {
			rec.start();
		} catch {
			rec = null;
			listening = false;
		}
	}
</script>

<div class="dock">
	<form
		action="/"
		method="get"
		class="search"
		role="search"
		onsubmit={(e) => {
			e.preventDefault();
			submit();
		}}
	>
		<div class="field">
			<svg class="lead" aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="11" cy="11" r="7" /><path d="M20 20l-4-4" /></svg>
			<label for="q" class="sr">Pesquisar</label>
			<input
				id="q"
				name="q"
				bind:this={input}
				bind:value
				oninput={onInput}
				onkeydown={onKeydown}
				onblur={() => setTimeout(() => (items = []), 150)}
				placeholder={!askEnabled ? 'Pesquisar na web' : mode === '1' ? 'Faça uma pergunta…' : 'Pesquise ou pergunte…'}
				autocomplete="off"
				enterkeyhint="search"
				autocapitalize="off"
				spellcheck="false"
			/>
			<span class="tool-hint">Use "aspas", site:dominio.com.br ou -palavra</span>
			<kbd class="kbd">{mac ? '⌘K' : 'Ctrl K'}</kbd>
			<button
				type="button"
				class="ghost"
				aria-label="Limpar"
				hidden={!value}
				onclick={() => {
					value = '';
					items = [];
					input?.focus();
				}}
				><svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M6 6l12 12M18 6L6 18" /></svg></button
			>
			<button
				type="button"
				class={["ghost", { on: listening }]}
				id="mic"
				aria-label={listening ? 'Parar de ouvir' : 'Falar'}
				hidden={!hasVoice}
				onclick={toggleMic}
				><svg aria-hidden="true" width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="3" width="6" height="11" rx="3" /><path d="M5 11a7 7 0 0 0 14 0M12 18v3" /></svg></button
			>
			<button class="go" aria-label="Buscar"
				><svg aria-hidden="true" width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="6.5" /><path d="M20 20l-4.2-4.2" /></svg></button
			>
		</div>
		{#if askEnabled}
			<div class="modes" role="radiogroup" aria-label="Modo">
				<label><input type="radio" name="ia" value="0" bind:group={mode} onchange={onMode} /><span>Buscar</span></label>
				<label><input type="radio" name="ia" value="1" bind:group={mode} onchange={onMode} /><span>Perguntar</span></label>
			</div>
		{/if}
		{#if items.length}
			<ul class="sug" role="listbox" style="display:block">
				{#each items as s, i (s)}
					<!-- svelte-ignore a11y_click_events_have_key_events -->
					<li
						role="option"
						aria-selected={i === sel}
						class={{ on: i === sel }}
						onmousedown={(e) => {
							e.preventDefault();
							value = s;
							submit(s);
						}}
					>
						{s}
					</li>
				{/each}
			</ul>
		{/if}
	</form>
</div>
