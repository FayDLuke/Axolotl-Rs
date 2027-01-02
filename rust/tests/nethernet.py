"""Black-box tests for the release binary, TCP signaling and TLS on loopback."""
import contextlib
import http.client
import json
import os
from pathlib import Path
import socket
import ssl
import struct
import subprocess
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[2]
BUILD = ROOT / "target/release"
SERVER = BUILD / "axolotl-rs"


def dual_port():
    # A free UDP port selected by the kernel can already have a TCP listener.
    for _ in range(16):
        with socket.socket() as tcp, socket.socket(type=socket.SOCK_DGRAM) as udp:
            tcp.bind(("127.0.0.1", 0))
            try:
                udp.bind(tcp.getsockname())
            except OSError:
                continue
            return tcp.getsockname()[1]
    raise RuntimeError("No free loopback port for both transports")


@contextlib.contextmanager
def running(tmp, extra="", plugins=(), hardcore="yes", trace=False, stderr=None, console=None, world_type=""):
    (tmp / "server.properties").write_text(
        f"level-type={world_type}\nserver-ip=127.0.0.1\nserver-port={dual_port()}\nenable-ipv6=false\n"
        f"motd=§aPlay; test\ngamemode=adventure\nhardcore={hardcore}\nxbox-auth=off\n",
        encoding="utf8",
    )
    (tmp / "pocketmine.yml").write_text(
        "transport:\n  name: nethernet,raknet\n  nethernet:\n"
        "    builtin-signaling:\n      enabled: true\n" + extra,
        encoding="utf8",
    )
    args = [SERVER]
    for plugin in plugins:
        args += ["--plugin", plugin]
    env = os.environ.copy()
    env.pop("AXOLOTL_JOIN_TRACE", None)
    if trace:
        env["AXOLOTL_JOIN_TRACE"] = "1"
    with subprocess.Popen(args, cwd=tmp, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=stderr, env=env, text=True) as child:
        try:
            message = child.stdout.readline()
            if not message.startswith("Listening on "):
                raise RuntimeError("No ready message from server")
            if console is not None:
                console(child)
            yield int(message.split()[2].rsplit(":", 1)[1])
        finally:
            if child.poll() is None:
                try:
                    child.communicate("stop\n", timeout=5)
                except subprocess.TimeoutExpired:
                    child.kill()
                    raise
            if child.wait() != 0:
                raise RuntimeError("Server exited with error")


def query(port, path="/v1/join", method="GET", headers=None, body=None, context=None):
    if context:
        conn = http.client.HTTPSConnection("127.0.0.1", port, timeout=3, context=context)
    else:
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=3)
    with contextlib.closing(conn):
        conn.request(method, path, body=body, headers=headers or {})
        resp = conn.getresponse()
        return resp.status, resp.headers, resp.read()


class NetherNet(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)

    def test_herd_survives_world_restart(self):
        def summon(commands):
            def run(child):
                child.stdin.write(commands + "save-all\n")
                child.stdin.flush()
            return run

        with running(self.tmp, world_type="flat", console=summon("summon cow\nsummon sheep 2 4 3\nsummon pig\n")):
            pass
        files = list((self.tmp / "worlds").glob("*/axolotl-animals.json"))
        self.assertEqual(len(files), 1)
        saved = json.loads(files[0].read_text())["animals"]
        self.assertEqual([a["species"] for a in saved], ["Cow", "Sheep", "Pig"])
        with running(self.tmp, world_type="flat", console=summon("summon pig 8 4 2\n")):
            pass
        restored = json.loads(files[0].read_text())["animals"]
        self.assertEqual(restored[:-1], saved)
        self.assertEqual(restored[-1]["position"], [8, 4, 2])

    def test_diagnostics(self):
        with running(self.tmp):
            pass
        commands = ('timings on\ngc\nsave-all\ntimings report\ntimings reset\ntimings merged\n'
                    'timings off\ntimings report\ndumpmemory "custom dir"\n'
                    'dumpmemory "custom dir"\ndumpmemory\nstop\n')
        child = subprocess.run([SERVER], cwd=self.tmp, input=commands, capture_output=True,
                               text=True, check=True, timeout=10)
        self.assertIn("Compacted 0 sections", child.stdout)
        self.assertIn("Cannot create report without overwriting", child.stdout)
        reports = [json.loads(p.read_text())["samples"]
                   for p in (self.tmp / "timings").glob("*.json")]
        self.assertEqual(len(reports), 2)
        before = next(r for r in reports if "save" in r)
        self.assertEqual(before["save"]["calls"], 1)
        self.assertGreaterEqual(before["command"]["calls"], 2)
        self.assertGreaterEqual(before["command"]["total_ns"], before["command"]["max_ns"])
        self.assertEqual(len(list((self.tmp / "memory_dumps").glob("*/memory.json"))), 1)
        path = self.tmp / "custom dir" / "memory.json"
        data = json.loads(path.read_text())
        self.assertEqual(data["terrain"]["dirty_chunks"], 0)
        self.assertEqual(data["active_players"], 0)
        if os.name == "posix":
            self.assertEqual(path.stat().st_mode & 0o077, 0)

    def test_runtime_properties_and_admin_files(self):
        def commands(child):
            child.stdin.write('op "Player One"\nwhitelist on\ndefaultgamemode survival\nban Bob testing\n')
            child.stdin.flush()

        with running(self.tmp, console=commands) as port:
            deadline = time.monotonic() + 4
            while json.loads(query(port)[2])["gameType"] != 0:
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.1)
        props = (self.tmp / "server.properties").read_text()
        self.assertIn("white-list=on", props)
        self.assertIn("gamemode=survival", props)
        self.assertNotIn("gamemode=adventure", props)
        self.assertIn("motd=§aPlay; test", props)
        self.assertEqual((self.tmp / "ops.txt").read_text(), "player one\n")
        self.assertIn("|CONSOLE|Forever|testing", (self.tmp / "banned-players.txt").read_text())

    def test_probe_and_persistence(self):
        with running(self.tmp) as port:
            status, headers, data = query(port)
            self.assertEqual(status, 200)
            self.assertEqual(headers["Content-Type"], "application/json")
            info = json.loads(data)
            self.assertEqual(info["gameType"], 2)
            self.assertEqual(info["name"], "§aPlay; test")
            self.assertTrue(info["hardcore"] and info["selfSignedAuth"])
            self.assertFalse(info["onlineAuth"])
            self.assertRegex(info["nonce"], "^[a-f0-9]{16}$")
            self.assertEqual(json.loads(query(port, "/v1/join/?q=1")[2]), info)
            code, head, payload = query(port, method="HEAD")
            self.assertEqual((code, int(head["Content-Length"]), payload), (200, len(data), b""))
            key = (self.tmp / "nethernet.key").read_bytes()
        with running(self.tmp, plugins=[BUILD / "libslots.so"]) as port:
            self.assertEqual((self.tmp / "nethernet.key").read_bytes(), key)
            again = json.loads(query(port)[2])
            self.assertNotEqual(info["nonce"], again["nonce"])
            self.assertEqual(again["maxPlayers"], 19)

    def test_console_catalog_and_world_seed(self):
        path = self.tmp / "server.properties"
        options = "server-ip=127.0.0.1\nserver-port=0\nenable-ipv6=off\nlevel-seed="
        for seed in ("abc", "-12"):
            path.write_text(options + seed)
            result = subprocess.run([SERVER, "--plugin", BUILD / "libslots.so"], cwd=self.tmp,
                                    input="help pl\nplugins\nseed\nstop\n", timeout=8,
                                    text=True, check=True, capture_output=True)
            self.assertIn("List loaded plugins", result.stdout)
            self.assertIn("Plugins (1): libslots v1", result.stdout)
            self.assertIn("Seed: 96354", result.stdout)

    def test_world_storage_and_stop(self):
        with running(self.tmp, hardcore="no"):
            world = self.tmp / "worlds" / "world"
            level = (world / "level.dat").read_bytes()
            self.assertEqual(struct.unpack("<II", level[:8]), (10, len(level) - 8))
            self.assertEqual(level[8:11], b"\x0a\x00\x00")
            self.assertIn(b"generatorName\x06\x00normal", level)
            embedded = ROOT / "rust/assets/structures.nbt"
            self.assertFalse((self.tmp / "structures.nbt").exists())
            if embedded.is_file():
                self.assertTrue((world / ".axolotl-rs-normal-v3").is_file())
                self.assertEqual((world / "structures.nbt").read_bytes(), embedded.read_bytes())
            else:
                self.assertTrue((world / ".axolotl-rs-normal-v2").is_file())
                self.assertFalse((world / "structures.nbt").exists())
            self.assertTrue((world / "db" / "CURRENT").is_file())
        result = subprocess.run([SERVER], cwd=self.tmp, input="status\nsave-off\ntime stop\ntime set noon\ntime add 42\ntime query\ndifficulty e\nsetworldspawn -20.5 6 256\nsave-all\nsave-on\nstop\n",
                                timeout=8, text=True, capture_output=True, check=True)
        self.assertIn("Saved 0 changed chunks", result.stdout)
        self.assertIn("NetherNet upload", result.stdout)
        self.assertIn("Players 0/", result.stdout)
        self.assertIn("Time is 6042", result.stdout)
        saved = (world / "level.dat").read_bytes()
        time_field = b"\x04\x04\x00Time"
        difficulty_field = b"\x03\x0a\x00Difficulty"
        self.assertIn(time_field + struct.pack("<q", 6042), saved)
        self.assertIn(difficulty_field + struct.pack("<i", 1), saved)
        with running(self.tmp, hardcore="no"):
            time.sleep(0.2)
        restored = (world / "level.dat").read_bytes()
        self.assertGreater(struct.unpack_from("<q", restored, restored.index(time_field) + len(time_field))[0], 6042)
        self.assertIn(difficulty_field + struct.pack("<i", 1), restored)
        for key, coord in ((b"SpawnX", -21), (b"SpawnY", 6), (b"SpawnZ", 256)):
            self.assertIn(b"\x03\x06\x00" + key + struct.pack("<i", coord), restored)
        (world / "level.dat").write_bytes(b"modified outside server")
        refused = subprocess.run([SERVER], cwd=self.tmp, input="stop\n",
                                 timeout=8, text=True, capture_output=True)
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("external change to level.dat", refused.stderr)
        self.assertEqual((world / "level.dat").read_bytes(), b"modified outside server")

    def test_join_trace(self):
        for enabled in (False, True):
            with self.subTest(enabled=enabled), tempfile.TemporaryFile(mode="w+") as log:
                with running(self.tmp, trace=enabled, stderr=log) as port:
                    self.assertEqual(query(port, "/v1/join?private-query")[0], 200)
                    status, _, _ = query(port, "/v1/join/87654321", "POST",
                                         {"Content-Type": "application/sdp"}, b"private-body")
                    self.assertEqual(status, 500)
                log.seek(0)
                lines = [line.strip() for line in log if line.startswith("[join")]
                self.assertEqual(lines, [
                    "[join #1] HTTP status probe received",
                    "[join #1] HTTP response=200",
                    "[join #2] HTTP join POST received",
                    "[join #2] SDP rejected code=13",
                    "[join #2] HTTP response=500",
                ] if enabled else [])

    def test_route_validation(self):
        with running(self.tmp) as port:
            sdp = {"Content-Type": "application/sdp; charset=utf-8"}
            self.assertEqual(query(port, "/unknown")[0], 404)
            self.assertEqual(query(port, "/v1/join/7")[0], 405)
            self.assertEqual(query(port, "/v1/join/7", "POST")[0], 415)
            self.assertEqual(query(port, "/v1/join/18446744073709551616", "POST", sdp)[0], 400)
            status, _, data = query(port, "/v1/join/7", "POST", sdp, b"invalid offer")
            self.assertEqual((status, data), (500, b"13"))

    def test_tls_redirect(self):
        subprocess.run([
            "openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
            "-nodes", "-days", "1", "-subj", "/CN=localhost", "-addext", "subjectAltName=IP:127.0.0.1",
            "-keyout", "test.key", "-out", "test.pem",
        ], cwd=self.tmp, check=True, capture_output=True)
        ctx = ssl.create_default_context(cafile=str(self.tmp / "test.pem"))
        with running(self.tmp, "      tls:\n        certificate: test.pem\n        key: test.key\n") as port:
            code, headers, _ = query(port)
            self.assertEqual(code, 308)
            self.assertEqual(headers["Location"], f"https://127.0.0.1:{port}/v1/join")
            self.assertEqual(query(port, context=ctx)[0], 200)


if __name__ == "__main__":
    unittest.main()
