#!/usr/bin/env python3
"""HNSFans stand-in for the exchange in light mode on regtest
(docs/qa/procedures/exchange-light-setup.md).

Answers /txs/<hash>, /txs?address= and /txs?limit= from a regtest full node's
REST API as api.hnsfans.com answers: a transaction in no block is 404 (as
HNSFans answers for its mempool). While a file `explorer.hide` exists in the
directory it was started from, every transaction is unknown, as a lagging
explorer would say.

usage: hnsfans-standin.py [NODE_URL] [PORT] [API_KEY]
       (defaults: http://127.0.0.1:54037 8790 test)
"""
import json, os, sys, urllib.request, urllib.parse, base64
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

NODE = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:54037"
PORT = int(sys.argv[2]) if len(sys.argv) > 2 else 8790
KEY = sys.argv[3] if len(sys.argv) > 3 else "test"
HIDE = os.path.abspath("explorer.hide")
AUTH = "Basic " + base64.b64encode(("x:" + KEY).encode()).decode()

def node(path):
    req = urllib.request.Request(NODE + path, headers={"Authorization": AUTH})
    try:
        with urllib.request.urlopen(req, timeout=10) as r:
            return json.load(r)
    except urllib.error.HTTPError as e:
        if e.code == 404:
            return None
        raise

class H(BaseHTTPRequestHandler):
    def send(self, code, body):
        b = json.dumps(body).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(b)))
        self.end_headers()
        self.wfile.write(b)

    def do_GET(self):
        u = urllib.parse.urlparse(self.path)
        q = urllib.parse.parse_qs(u.query)
        try:
            if u.path.startswith("/txs/"):
                # QA switch: while explorer.hide exists in the directory this
                # was started from, every transaction is unknown.
                if os.path.exists(HIDE):
                    return self.send(404, {"error": "Not found"})
                t = node("/tx/" + u.path[5:])
                if not t or t.get("height", -1) < 0:
                    return self.send(404, {"error": "Not found"})
                return self.send(200, t)
            if u.path == "/txs" and "address" in q:
                limit = int(q.get("limit", ["50"])[0])
                txs = node("/tx/address/" + q["address"][0]) or []
                mined = [t for t in txs if t.get("height", -1) >= 0]
                mined.sort(key=lambda t: t["height"], reverse=True)
                return self.send(200, {"total": len(mined), "limit": limit, "offset": 0, "result": mined[:limit]})
            if u.path == "/txs":
                info = node("/")
                h = info["chain"]["height"]
                blk = node("/block/%d" % h)
                txs = [node("/tx/" + t["hash"]) for t in blk["txs"][:int(q.get("limit", ["1"])[0])]]
                return self.send(200, {"total": len(txs), "limit": len(txs), "offset": 0, "result": txs})
            return self.send(404, {"error": "Not found"})
        except Exception as e:
            return self.send(502, {"error": str(e)})

    def log_message(self, fmt, *a):
        sys.stderr.write("%s %s\n" % (self.log_date_time_string(), fmt % a))

ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
