<script lang="ts">
	import mark from '#lib/mark-inline.svg?raw';
	import word from '#lib/word-inline.svg?raw';
	let { extra = '' }: { extra?: string } = $props();
</script>

<!-- Símbolo e nome em curvas, herdando a cor do texto; o anel azul usa --accent -->
<a href="/" class="logo {extra}" aria-label="Kobbo Search, início"
	>{@html mark}{@html word}<span class="logo-sub" aria-hidden="true">search</span></a
>
