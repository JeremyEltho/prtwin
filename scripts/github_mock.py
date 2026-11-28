"""Tiny stand in for api.github.com: records statuses and PR comments PRTwin posts."""
import json, sys
from http.server import BaseHTTPRequestHandler, HTTPServer

LOG = sys.argv[1] if len(sys.argv) > 1 else "github-mock.jsonl"

class H(BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("content-length", 0)))
        with open(LOG, "a") as f:
            f.write(json.dumps({"path": self.path, "auth": self.headers.get("authorization", "")[:12],
                                "body": json.loads(body or b"{}")}) + "\n")
        self.send_response(201)
        self.send_header("content-type", "application/json")
        self.end_headers()
        self.wfile.write(b'{"id": 1}')

    def log_message(self, *a):
        pass

HTTPServer(("127.0.0.1", 9911), H).serve_forever()
