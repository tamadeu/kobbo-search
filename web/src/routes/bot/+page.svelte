<script lang="ts">
	import Logo from '#lib/components/Logo.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
	const UA = 'KobboBot/0.1 (+https://search.kobbo.com.br/bot)';
</script>

<svelte:head>
	<title>KobboBot: o robô do Kobbo Search</title>
	<meta
		name="description"
		content="O que o KobboBot faz, como ele respeita o seu site e como limitar ou bloquear o acesso."
	/>
</svelte:head>

<div class="bot">
	<header class="bot-top"><Logo /></header>

	<main>
		<h1>KobboBot</h1>
		<p class="intro">
			O KobboBot é o robô do <a href="/">Kobbo Search</a>, a busca da Kobbo para a web brasileira. Ele visita
			páginas públicas para que elas possam aparecer nos resultados.
		</p>

		<section class="card">
			<h2>Como identificar</h2>
			<p>Toda requisição chega com este User-Agent:</p>
			<pre class="ua"><code>{UA}</code></pre>
			<p>No <code>robots.txt</code>, o nome do robô é <code>KobboBot</code>.</p>
		</section>

		<section class="card">
			<h2>O que ele faz</h2>
			<ul>
				<li>Lê o <code>robots.txt</code> antes de qualquer página e segue as regras para <code>KobboBot</code> (ou para <code>*</code>). Respeita <code>Disallow</code>, <code>Allow</code> e <code>Crawl-delay</code> (até 60 s).</li>
				<li>Faz no máximo uma requisição a cada 2 segundos por site, ou o intervalo do <code>Crawl-delay</code>, se for maior.</li>
				<li>Quando o site responde <code>429</code> ou <code>503</code>, espera o tempo do <code>Retry-After</code> (1 minuto, se não houver) antes de voltar.</li>
				<li>Respeita <code>&lt;meta name="robots" content="noindex"&gt;</code>, <code>nofollow</code>, <code>rel="nofollow"</code> e <code>rel="canonical"</code>.</li>
				<li>Baixa só HTML (até 5 MB por página). Imagens, PDFs, vídeos e outros arquivos não são baixados.</li>
				<li>Usa os sitemaps declarados no <code>robots.txt</code> para encontrar páginas.</li>
				<li>Volta às páginas de tempos em tempos para ver se mudaram: com mais frequência nas que mudam muito, com menos nas que ficam iguais (entre 1 e 60 dias).</li>
				<li>Nesta fase, visita principalmente sites <code>.br</code>.</li>
			</ul>
		</section>

		<section class="card">
			<h2>Como bloquear ou limitar</h2>
			<p>Para bloquear o KobboBot no site inteiro, coloque no <code>robots.txt</code>:</p>
			<pre><code>User-agent: KobboBot
Disallow: /</code></pre>
			<p>Para bloquear só uma parte:</p>
			<pre><code>User-agent: KobboBot
Disallow: /area-restrita/</code></pre>
			<p>Para pedir visitas mais espaçadas (em segundos):</p>
			<pre><code>User-agent: KobboBot
Crawl-delay: 10</code></pre>
			<p>
				O <code>robots.txt</code> é relido a cada 24 horas, então uma mudança vale em até um dia. Se o
				<code>robots.txt</code> responder com erro de servidor (5xx), o robô não visita o site e tenta de novo em 1 hora.
			</p>
		</section>

		<section class="card">
			<h2>Tirar páginas dos resultados</h2>
			<p>
				Coloque <code>&lt;meta name="robots" content="noindex"&gt;</code> na página. Na próxima visita ela sai do
				índice. Páginas bloqueadas no <code>robots.txt</code> deixam de ser visitadas, e as que respondem
				<code>404</code> ou <code>410</code> também saem.
			</p>
			{#if data.contact}
				<p>
					Para tirar algo com urgência, ou se o robô estiver causando problema no seu site, escreva para
					<a href="mailto:{data.contact}?subject=KobboBot">{data.contact}</a>. Mande o endereço do site e, se
					puder, um trecho do log com as requisições.
				</p>
			{/if}
		</section>

		<section class="card en" lang="en">
			<h2>In English</h2>
			<p>
				KobboBot is the crawler for Kobbo Search, a web search engine focused on Brazil. It identifies itself as
				<code>{UA}</code>, obeys <code>robots.txt</code> (user-agent token <code>KobboBot</code>, including
				<code>Crawl-delay</code> up to 60 s), waits at least 2 s between requests to the same host, honors
				<code>Retry-After</code> on 429/503 and <code>noindex</code>. To block it, add
				<code>User-agent: KobboBot</code> / <code>Disallow: /</code> to your <code>robots.txt</code>; changes are
				picked up within 24 hours.{#if data.contact}
					Contact: <a href="mailto:{data.contact}?subject=KobboBot">{data.contact}</a>.{/if}
			</p>
		</section>
	</main>
</div>

<style>
	.bot {
		max-width: 760px;
		margin: 0 auto;
		padding: 20px 16px 64px;
	}
	.bot-top {
		padding: 8px 0 24px;
	}
	h1 {
		font-family: 'Space Grotesk', Inter, sans-serif;
		font-size: clamp(32px, 6vw, 44px);
		letter-spacing: -0.02em;
		margin: 0 0 12px;
	}
	.intro {
		font-size: 18px;
		line-height: 1.55;
		color: var(--muted);
		margin: 0 0 24px;
	}
	.card {
		padding: 20px 22px;
		margin-bottom: 14px;
	}
	h2 {
		font-family: 'Space Grotesk', Inter, sans-serif;
		font-size: 20px;
		margin: 0 0 10px;
	}
	p,
	li {
		line-height: 1.6;
	}
	p {
		margin: 0 0 10px;
	}
	ul {
		margin: 0;
		padding-left: 20px;
		display: grid;
		gap: 8px;
	}
	pre {
		background: var(--chip);
		border: 1px solid var(--line);
		border-radius: 10px;
		padding: 12px 14px;
		overflow-x: auto;
		margin: 0 0 12px;
		font-size: 14px;
	}
	code {
		font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
		font-size: 0.92em;
	}
	a {
		color: var(--accent);
	}
	.ua {
		white-space: pre-wrap;
		word-break: break-all;
	}
	.en p {
		color: var(--muted);
		font-size: 15px;
	}
</style>
