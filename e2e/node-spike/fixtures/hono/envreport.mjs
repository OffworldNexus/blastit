// SPIKE (ADR-0018 S0), not shipped: the environment and /proc evidence the S0
// test reads from a request.
import { readFileSync } from 'node:fs';

function environOf(path) {
  try {
    return readFileSync(path, 'utf8').split('\0').filter(Boolean);
  } catch (err) {
    return { unreadable: err.code ?? 'error' };
  }
}

// The filter mode the kernel reports for this process: 2 is SECCOMP_MODE_FILTER.
function seccompMode() {
  try {
    const line = readFileSync('/proc/self/status', 'utf8').split('\n').find((l) => l.startsWith('Seccomp:'));
    return line === undefined ? 'absent' : line.split(/\s+/)[1];
  } catch (err) {
    return err.code ?? 'error';
  }
}

export function envReport() {
  return {
    node: process.version,
    ppid: process.ppid,
    seccomp: seccompMode(),
    protoIsUndefined: ({}).__proto__ === undefined,
    processEnv: Object.fromEntries(Object.entries(process.env)),
    selfEnviron: environOf('/proc/self/environ'),
    ppidEnviron: environOf(`/proc/${process.ppid}/environ`),
    pid1Environ: environOf('/proc/1/environ')
  };
}
