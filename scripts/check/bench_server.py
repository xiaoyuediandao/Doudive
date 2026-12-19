"""Serve only the local FormBench assets on an ephemeral loopback port."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import sys

root = (Path(__file__).resolve().parents[2] / "bench-web").resolve()
class Assets(SimpleHTTPRequestHandler):
    def send_head(self):
        page = Path(self.translate_path(self.path)).resolve()
        if not page.is_relative_to(root) or (page != root and page.suffix not in {".html", ".css", ".js"}):
            self.send_error(404)
            return None
        return super().send_head()

    def log_message(self, fmt, *args):
        pass

with ThreadingHTTPServer(("127.0.0.1", 0), partial(Assets, directory=str(root))) as server:
    Path(sys.argv[1]).write_text(f"http://127.0.0.1:{server.server_port}/")
    server.serve_forever()
