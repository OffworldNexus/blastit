// 2 MiB: twice the initial window, so the response only completes through WINDOW.
export function loader() {
  return new Response(new Uint8Array(2 * 1024 * 1024).fill(0x61), {
    headers: { "content-type": "application/octet-stream" },
  });
}
