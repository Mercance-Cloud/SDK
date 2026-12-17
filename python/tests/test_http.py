import http.client
import threading
import unittest

import graft


class TestHttpMode(unittest.TestCase):
    def test_http_server_serves_registered_routes(self):
        app = graft.App()

        @app.get("/hello/:name")
        def hello(c):
            c.string(200, "hello " + c.param("name"))

        app.egress(["api.example.com"])
        server = app.http_server(("127.0.0.1", 0))
        port = server.server_address[1]
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
            conn.request("GET", "/hello/world")
            resp = conn.getresponse()
            body = resp.read().decode()
            self.assertEqual(resp.status, 200)
            self.assertEqual(body, "hello world")
            self.assertIsNone(resp.getheader("X-Graft-Handler-Us"))
            conn.close()
        finally:
            server.shutdown()
            server.server_close()
        # The manifest still tells the platform, in HTTP mode too.
        self.assertEqual(app.manifest()["egress"], ["api.example.com"])
        self.assertEqual(app.manifest()["routes"], [{"method": "GET", "path": "/hello/:name"}])


if __name__ == "__main__":
    unittest.main()
