// A form action: SvelteKit's CSRF check compares the request's `Origin` with the
// origin `adapter-node` derives from PROTOCOL_HEADER and the Host header.
export const actions = {
	default: async ({ request }) => {
		const form = await request.formData();
		return { received: String(form.get('name') ?? '') };
	}
};
