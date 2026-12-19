<script lang="ts">
	import { searchHref } from '#lib/format';
	let { items, side = false }: { items: string[]; side?: boolean } = $props();
</script>

{#if side}<h2 class="side-h">Aprofundar</h2>{:else}<div class="label sm">Aprofundar</div>{/if}
<div class="deepers">
	{#each items as q (q)}
		<a class="deeper" href={searchHref(q)}>{q}<span aria-hidden="true">→</span></a>
	{/each}
</div>
