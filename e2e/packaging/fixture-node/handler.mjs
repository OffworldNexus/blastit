// The hello-world Node view the package leg serves (`e2e/run_packaging.py --leg
// deb|rpm`, mode `node`). The view contract is one export named `handler`.
export function handler(req, res) {
  res.writeHead(200, { 'content-type': 'text/plain' });
  res.end('hello from the packaged node view\n');
}
