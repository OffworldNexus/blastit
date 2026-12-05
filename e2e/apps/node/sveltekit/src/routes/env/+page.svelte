<script>
	let { data } = $props();
</script>

<pre id="env">{data.env.join('\n')}</pre>
<pre id="proc">{data.proc.join('\n')}</pre>
