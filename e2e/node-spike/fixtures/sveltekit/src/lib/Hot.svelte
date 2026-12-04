<!-- SPIKE (ADR-0018 S0), not shipped: the module the dev scenario changes. Svelte
	components self-accept through vite-plugin-svelte, so a change is an `update`
	message rather than a full reload. -->
<script>
	let { label = 'hot' } = $props();
</script>

<p data-hot={label}>{label}</p>
