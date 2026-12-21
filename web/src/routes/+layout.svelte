<script lang="ts">
	import '../app.css';
	import { invalidateAll } from '$app/navigation';
	import { moveLocalToAccount } from '#lib/recent';
	import type { LayoutProps } from './$types';

	let { children, data }: LayoutProps = $props();
	// ao entrar, as buscas que estavam só neste aparelho vão para a conta
	$effect(() => {
		if (!data.user) return;
		moveLocalToAccount().then((moved) => {
			if (moved) invalidateAll();
		});
	});
</script>

{@render children()}
