"""Stand-in for the domain service's /v1/imap-auth, for CI and local tests.

    FAKE_AUTH_KEY=rl_ci_key FAKE_AUTH_EMAIL=ci@ci.reloop.sh python3 test/fake_auth.py

Accepts FAKE_AUTH_KEY (comma-separated for several keys) for FAKE_AUTH_EMAIL
only, like keys scoped to one mailbox; everything else gets 401. Point Dovecot's RELOOP_AUTH_URL at
http://<host>:<FAKE_AUTH_PORT>/api/domain.
"""
import json, os
from http.server import BaseHTTPRequestHandler, HTTPServer

KEYS = set(os.environ["FAKE_AUTH_KEY"].split(","))
EMAIL = os.environ["FAKE_AUTH_EMAIL"].lower()
HOST = os.environ.get("FAKE_AUTH_HOST", "127.0.0.1")
PORT = int(os.environ.get("FAKE_AUTH_PORT", "8011"))


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        length = int(self.headers.get("content-length") or 0)
        body = json.loads(self.rfile.read(length) or b"{}")
        ok = (self.path == "/api/domain/v1/imap-auth"
              and self.headers.get("x-api-key") in KEYS
              and body.get("email", "").lower() == EMAIL)
        self.send_response(200 if ok else 401)
        self.send_header("content-type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps({"ok": True, "mailboxId": "mbx_ci"} if ok else {"message": "Unauthorized"}).encode())

    def log_message(self, *args):
        pass


HTTPServer((HOST, PORT), Handler).serve_forever()
