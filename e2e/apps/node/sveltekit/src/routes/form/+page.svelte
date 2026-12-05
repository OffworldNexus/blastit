<script>
	let { form } = $props();
</script>

<form method="POST">
	<input name="name" value="ada" />
	<button>send</button>
</form>
{#if form}
	<p>received {form.received}</p>
{/if}
