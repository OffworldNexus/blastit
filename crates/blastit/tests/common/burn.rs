//! The view that keeps spending CPU after its answer, shared by the `blastit dev`
//! leg and the production root leg of #378.

/// A view that keeps spending CPU after its answer: `/burn` starts a thread that
/// spins for a second and a half of process CPU, so the view is idle (no request
/// open) while the kernel still bills it (ADR-0018 point 7, #378). The callable is
/// `application`, the entrypoint both legs name.
pub const BURNING_APP: &str = r#"
import threading
import time


def spin():
    end = time.process_time() + 1.5
    while time.process_time() < end:
        pass


def application(environ, start_response):
    if environ.get("PATH_INFO") == "/burn":
        threading.Thread(target=spin, daemon=True).start()
    body = b"ok"
    start_response("200 OK", [("Content-Type", "text/plain"),
                              ("Content-Length", str(len(body)))])
    return [body]
"#;
