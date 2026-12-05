// POST /echo: the action reads the request body whole.
export async function action({ request }: { request: Request }) {
  return new Response(`echo:${await request.text()}`, {
    headers: { "content-type": "text/plain" },
  });
}
