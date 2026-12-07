// The answers of a Vite view whose entry file does not exist yet (ADR-0018 point 6,
// #520). Vite runs with `appType: 'custom'`, which installs no HTML fallback of its own,
// so a request Vite passes on reaches here: a page is the project's `index.html`
// transformed by Vite, and anything else is a `404` that says what is missing.
//
// This module imports nothing. The view passes in what it reads and the Vite transform,
// so the composed bootstrap keeps one `node:` import line per module (`bootstrap.rs`).

// `method`, `target` (the origin-form request target), `accept` (the `Accept` header),
// `entry` (the entry's project-relative name, or `null` when the Blastfile names none),
// `read(rel)` (a project file's text, or
// `null`) and `transform(url, html, originalUrl)` (Vite's HTML transform). Resolves to
// `{ status, headers, body }`.
export const Pages = {
  answer,
};

async function answer({ method, target, accept, entry, read, transform }) {
  const path = safePath(target);
  if ((method === 'GET' || method === 'HEAD') && path !== null) {
    for (const rel of candidates(path, accept)) {
      const html = read(rel);
      if (html !== null) {
        const body = await transform(`/${rel}`, html, target);
        return reply(200, 'text/html; charset=utf-8', body);
      }
    }
  }
  const hasIndex = read('index.html') !== null;
  return reply(404, 'text/plain; charset=utf-8', missing(method, target, entry, hasIndex));
}

function reply(status, type, body) {
  return {
    status,
    headers: {
      'content-type': type,
      'cache-control': 'no-cache',
      'content-length': String(Buffer.byteLength(body)),
      'x-content-type-options': 'nosniff',
    },
    body,
  };
}

// The target's path, decoded, or `null` for a path no answer serves: one that does not
// decode, one with a NUL or a backslash, or one with a `..` or a dotfile segment.
function safePath(target) {
  let path;
  try {
    path = decodeURIComponent(target.split(/[?#]/, 1)[0]);
  } catch {
    return null;
  }
  if (!path.startsWith('/') || /[\0\\]/.test(path)) return null;
  const segments = path.slice(1).split('/');
  return segments.some((segment) => segment === '..' || segment.startsWith('.')) ? null : path;
}

// The project files that may answer `path`, in order, relative to the root. A directory
// (`/` or a path ending in `/`) is its `index.html`; a `.html` path is that file. A path
// with no extension that asks for a page falls back to its own directory's `index.html`
// (a page of a multi-page app), then to the root's (a client-side route). Any other path
// has no file here.
function candidates(path, accept) {
  const rel = path.slice(1);
  if (rel === '' || rel.endsWith('/')) return [`${rel}index.html`];
  const name = rel.slice(rel.lastIndexOf('/') + 1);
  if (name.endsWith('.html')) return [rel];
  if (name.includes('.') || !/text\/html|\*\/\*/.test(accept)) return [];
  return [`${rel}/index.html`, 'index.html'];
}

// The 404's sentence: what is missing for this request, and only the parts that hold.
function missing(method, target, entry, hasIndex) {
  const parts = ['no file in this project matches it'];
  if (!hasIndex) parts.push('there is no index.html to serve for a page request');
  if (entry !== null) parts.push(`the entrypoint node "${entry}" does not exist`);
  const shown = target.split(/[?#]/, 1)[0];
  return `blastit dev: nothing answers ${method} ${shown}: ${listed(parts)}.\n`;
}

// `a`, `a and b`, or `a, b, and c`.
function listed(parts) {
  if (parts.length < 3) return parts.join(' and ');
  return `${parts.slice(0, -1).join(', ')}, and ${parts.at(-1)}`;
}
