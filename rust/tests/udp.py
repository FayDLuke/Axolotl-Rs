"""Run after cargo build --release --workspace. Only binds loopback addresses."""
import contextlib
import json
from pathlib import Path
import socket
import struct
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[2]
BUILD = ROOT / "target/release"
SERVER = BUILD / "axolotl-rs"
MAGIC = bytes.fromhex("00ffff00fefefefefdfdfdfd12345678")
SESSION = b"abcd"
STAMP = b"12345678"
MOTD = "§aAxolotl; test=1\\"


@contextlib.contextmanager
def server(tmp, plugins=(), mode="survival", online=True, ipv6=False):
    path = tmp / "server.properties"
    path.write_text(
        f"motd={MOTD}\ngamemode={mode}\nxbox-auth={online}\n"
        "server-ip=127.0.0.1\nserver-port=0\n"
        f"enable-ipv6={ipv6}\nserver-ipv6=::1\nserver-portv6=0\n",
        encoding="utf8",
    )
    (tmp / "pocketmine.yml").write_text("transport:\n  name: raknet\n")
    args = [SERVER, "--config", path]
    for plugin in plugins:
        args.extend(["--plugin", plugin])
    with subprocess.Popen(args, cwd=tmp, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as child:
        try:
            ports = []
            for _ in range(2 if ipv6 else 1):
                line = child.stdout.readline()
                if not line.startswith("Listening on "):
                    raise RuntimeError("No ready message from server")
                ports.append(int(line.split()[2].rsplit(":", 1)[1]))
            with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
                udp.settimeout(2)
                udp.connect(("127.0.0.1", ports[0]))
                yield udp, ports
        finally:
            if child.poll() is None:
                try:
                    child.communicate("stop\n", timeout=3)
                except subprocess.TimeoutExpired:
                    child.kill()
                    raise
            if child.wait() != 0:
                raise RuntimeError("Server exited with error")


def exchange(udp, request):
    udp.send(request)
    return udp.recv(65535)


def pong(udp):
    reply = exchange(udp, b"\x01" + STAMP + MAGIC + bytes(8))
    assert reply[:9] == b"\x1c" + STAMP and reply[17:33] == MAGIC
    assert struct.unpack(">H", reply[33:35])[0] == len(reply) - 35
    return int.from_bytes(reply[9:17], "big"), reply[35:]


def statistics(udp):
    result = exchange(udp, b"\xfe\xfd\x09" + SESSION)
    assert result[:5] == b"\x09" + SESSION and result[-1] == 0
    token = struct.pack(">i", int(result[5:-1]))
    header = b"\xfe\xfd\x00" + SESSION
    udp.send(header + bytes([token[0] ^ 1]) + token[1:])
    udp.settimeout(0.1)
    try:
        udp.recv(65535)
        raise AssertionError("unexpected response to invalid token")
    except socket.timeout:
        pass
    udp.settimeout(2)
    for request in (header + token, header + token + bytes(4)):
        reply = exchange(udp, request)
        assert reply[:5] == b"\0" + SESSION
        yield reply[5:]


class Discovery(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)

    def test_raknet_open_connection(self):
        with server(self.tmp) as (udp, ports):
            guid, _ = pong(udp)
            encoded = struct.pack(">Q", guid)
            old = exchange(udp, b"\x05" + MAGIC + b"\x0a" + bytes(1154))
            self.assertEqual(old, b"\x19\x0b" + MAGIC + encoded)
            reply = exchange(udp, b"\x05" + MAGIC + b"\x0b" + bytes(1154))
            self.assertEqual(reply, b"\x06" + MAGIC + encoded + struct.pack(">BH", 0, 1200))
            ipv4 = b"\x04\x80\xff\xff\xfe"
            address = ipv4 + struct.pack(">H", ports[0])
            reply = exchange(udp, b"\x07" + MAGIC + address + struct.pack(">HQ", 1200, 42))
            peer = ipv4 + struct.pack(">H", udp.getsockname()[1])
            self.assertEqual(reply, b"\x08" + MAGIC + encoded + peer + struct.pack(">HB", 1200, 0))
            self.assertEqual(pong(udp)[0], guid)
            self.assertEqual(len(list(statistics(udp))), 2)

    def test_upstream_serializers(self):
        for mode in ("SURVIVAL", "CREATIVE", "ADVENTURE", "SPECTATOR"):
            online = mode != "ADVENTURE"
            with self.subTest(mode=mode), server(self.tmp, mode=mode, online=online) as (udp, ports):
                guid, data = pong(udp)
                params = dict(id=guid, port=ports[0], port6=0, motd=MOTD, mode=mode, online=online)
                expected = subprocess.check_output(
                    ["php", ROOT / "rust/tests/reference.php"], input=json.dumps(params).encode()
                )
                self.assertEqual([v.hex() for v in (data, *statistics(udp))], json.loads(expected))

    @unittest.skipUnless(socket.has_ipv6, "IPv6 unavailable")
    def test_ipv6(self):
        with server(self.tmp, ipv6=True) as (udp, ports):
            with socket.socket(socket.AF_INET6, socket.SOCK_DGRAM) as v6:
                v6.connect(("::1", ports[1]))
                v6.settimeout(2)
                self.assertEqual(pong(udp), pong(v6))

    def build_phar(self, broken=False):
        phar = self.tmp / "Slots.phar"
        example = ROOT / "rust/examples"
        if broken:
            source = (example / "QuerySlots.php").read_text().replace(
                "$info = $event->getQueryInfo();", "throw new \\RuntimeException('test listener failure');"
            )
            (self.tmp / "QuerySlots.php").write_text(source)
            (self.tmp / "build-phar.php").write_bytes((example / "build-phar.php").read_bytes())
            example = self.tmp
        subprocess.run(["php", "-d", "phar.readonly=0", example / "build-phar.php", phar], check=True)
        return phar

    def test_native_then_phar(self):
        native = {"win32": "slots.dll", "darwin": "libslots.dylib"}.get(sys.platform, "libslots.so")
        with server(self.tmp, [BUILD / native, self.build_phar()]) as (udp, _):
            self.assertIn(b";0;21;", pong(udp)[1])
            short, long = statistics(udp)
            self.assertIn(b"\x0021\0", short)
            self.assertIn(b"QuerySlots 1.0.0", long)
            time.sleep(1.1)
            self.assertIn(b";0;21;", pong(udp)[1])

    def test_failed_listener_is_disabled(self):
        with server(self.tmp, [self.build_phar(broken=True)]) as (udp, _):
            self.assertIn(b";0;20;", pong(udp)[1])
            self.assertNotIn(b"QuerySlots", list(statistics(udp))[1])


if __name__ == "__main__":
    unittest.main()
