// SPIKE (ADR-0018 S0), not shipped: a TypeScript module. Vite transforms it with
// esbuild, which starts esbuild's service as a child process under the view's
// seccomp filter (the dev scenario requests it).
export const answer: number = 42;
