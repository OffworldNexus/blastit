// A Node route with no `upgrade` export: a websocket to it is refused 403 (ADR-0018 point 8).
export default {
  fetch: () => new Response('plain', { headers: { 'content-type': 'text/plain' } }),
};
