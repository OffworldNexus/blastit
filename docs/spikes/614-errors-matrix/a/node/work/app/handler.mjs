// One handler; every case is a path. Secrets are fake markers for leak checks.
import net from "node:net";
import { execFileSync } from "node:child_process";

export function handler(req, res) {
  const path = new URL(req.url, "http://x").pathname;
  switch (path) {
    case "/ok":
      res.setHeader("content-type", "text/plain");
      res.end("ok\n");
      return;
    case "/sync-throw":
      throw new Error("sync boom SECRET-XYZ-123 in /sync-throw");
    case "/reject":
      res.setHeader("content-type", "text/plain");
      Promise.reject(new Error("rejected promise SECRET-XYZ-123"));
      return;
    case "/async-throw":
      (async () => {
        throw new Error("async boom SECRET-XYZ-123");
      })().then(() => {}, () => {});
      res.end("returned\n");
      return;
    case "/logged":
      console.error(new Error("handled, logged by the app SECRET-XYZ-123"));
      res.statusCode = 500;
      res.setHeader("content-type", "text/plain");
      res.end("handled by app\n");
      return;
    case "/timer-throw":
      setTimeout(() => {
        throw new Error("timer boom SECRET-XYZ-123 (off request path)");
      }, 100);
      res.end("scheduled\n");
      return;
    case "/timer-reject":
      setTimeout(() => {
        Promise.reject(new Error("background rejection SECRET-XYZ-123"));
      }, 100);
      res.end("scheduled\n");
      return;
    case "/after-headers":
      res.setHeader("content-type", "text/plain");
      res.write("part1\n");
      setTimeout(() => {
        throw new Error("after headers boom SECRET-XYZ-123");
      }, 300);
      return;
    case "/segv":
      process.kill(process.pid, "SIGSEGV");
      return;
    case "/abort":
      process.abort();
      return;
    case "/exit1":
      process.exit(1);
      return;
    case "/exit0":
      process.exit(0);
      return;
    case "/spawn":
      // fork+exec: the sandbox may forbid it (SIGSYS) or the uid may allow it
      res.end(`spawned: ${execFileSync("/bin/true").length}\n`);
      return;
    case "/slow":
      // in flight while a save happens
      setTimeout(() => res.end("slow done\n"), 4000);
      return;
    case "/hang":
      return new Promise(() => {});
    case "/net":
      net.connect(9, "192.0.2.1").on("error", (e) => {
        res.end(`refused: ${e.code}\n`);
      }).on("connect", () => res.end("connected\n"));
      return;
    default:
      res.statusCode = 404;
      res.end("no route\n");
  }
}
