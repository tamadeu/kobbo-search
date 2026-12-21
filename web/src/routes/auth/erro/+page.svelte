<script lang="ts">
	import Logo from '#lib/components/Logo.svelte';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();
</script>

<svelte:head>
	<title>Entrar - Kobbo Search</title>
	<meta name="robots" content="noindex" />
</svelte:head>

<main class="auth-msg">
	<a href="/" aria-label="Kobbo Search"><Logo /></a>
	<div class="card">
		<h1>Não deu para entrar</h1>
		<p>{data.message}</p>
		<div class="auth-actions">
			<a class="chip strong" href="/auth/login">Tentar de novo</a>
			<a class="chip" href="/">Voltar à busca</a>
		</div>
	</div>
</main>
