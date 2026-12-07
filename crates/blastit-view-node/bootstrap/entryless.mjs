// The answers of a Vite view that its entry does not answer (ADR-0018 point 6, #520): a
// request Vite passes on while the entry file is missing, and the dev client's `500` for a
// request that failed. `view.mjs` composes this module beside itself (`bootstrap.rs`).
// Its `node:` imports are namespaces, so no name is imported twice in the composed module.
//
// `Entryless.create` takes what the view holds, as values: the project root, the entry's
// absolute path (`undefined` when the Blastfile names none) and project-relative name, Vite's
// HTML transform, the view's entry dispatch `serve(id, req, res, app)` and its stream failure
// `fail(id, err, origin)`, where `origin` is `'vite'` for a failure of Vite's own transform.

import * as fs from 'node:fs';
import * as path from 'node:path';
import { Pages } from './pages.mjs';

export const Entryless = {
  create,
};

function create({ root, entryFile, entryName, transform, serve, fail }) {
  // The errors that came from loading the entry (not from its handler), so a dev answer
  // can say which step failed without carrying the error's text.
  const entryErrors = new WeakSet();

  // A page, or the 404 that says what is missing, while the entry file is missing (`pages.mjs`).
  function answerWithoutEntry(id, req, res) {
    Promise.resolve()
      .then(() =>
        Pages.answer({
          method: req.method,
          target: req.url,
          accept: req.headers.accept ?? '',
          entry: entryName,
          read: (rel) => projectText(root, rel),
          transform,
        }),
      )
      .then((page) => {
        res.statusCode = page.status;
        for (const [name, value] of Object.entries(page.headers)) res.setHeader(name, value);
        if (req.method === 'HEAD') res.end();
        else res.end(page.body);
      })
      .catch((err) => fail(id, err, 'vite'));
  }

  // The dev client's 500 when the entry did not load, or its handler threw. The error's text
  // stays in the terminal: only its class name is in the sentence.
  function devFailure(err) {
    if (entryErrors.has(err)) return `blastit dev: the entry "${entryName}" did not load; the error is in this terminal.\n`;
    return `blastit dev: your handler threw (${err?.name ?? 'error'}); the error is in this terminal.\n`;
  }

  // The dev client's 500 when Vite could not transform the request.
  function transformFailure(err) {
    return `blastit dev: Vite could not transform this request (${err?.name ?? 'error'}); the error is in this terminal.\n`;
  }

  return {
    // A request Vite passes on. The entry answers it once its file exists, so a file made after
    // the boot is served without a restart; until then, the page or a 404.
    passOn(id, req, res) {
      if (entryFile !== undefined && fs.existsSync(entryFile)) return serve(id, req, res, null);
      answerWithoutEntry(id, req, res);
    },
    // Records an error from loading the entry, which `devFailure` names as the entry's.
    markEntryError(err) {
      if (err !== null && typeof err === 'object') entryErrors.add(err);
    },
    devFailure,
    transformFailure,
  };
}

// The text of a file inside the project root, or `null`: missing, not a regular file, or a
// link whose real path leaves the root, or runs through a dotfile or dot-directory inside it
// (`.env`, `.git`). The dotfile rule is the request path's (`pages.mjs`), applied to the real
// path, so a link into a dotfile is no page either.
function projectText(root, rel) {
  try {
    const base = fs.realpathSync(root);
    const real = fs.realpathSync(path.join(base, rel));
    const inside = path.relative(base, real).split(path.sep);
    if (inside[0] === '..' || inside.some((part) => part.startsWith('.'))) return null;
    if (!fs.statSync(real).isFile()) return null;
    return fs.readFileSync(real, 'utf8');
  } catch {
    return null;
  }
}
