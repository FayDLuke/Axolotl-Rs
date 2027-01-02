"""Independent NetherNet client for the release binary. Requires aiortc 1.14."""
import asyncio
import base64
from contextlib import nullcontext
from io import BytesIO
import hashlib
import json
import os
from pathlib import Path
import socket
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch
import uuid
import zipfile
import zlib

from aiortc import RTCConfiguration, RTCPeerConnection, RTCSessionDescription
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec, utils

from nethernet import ROOT, SERVER, query

BUNDLED = ROOT / "rust/assets/structures.nbt"


def compact(value):
    return json.dumps(value, separators=(",", ":")).encode()


def url(value):
    return base64.urlsafe_b64encode(compact(value)).rstrip(b"=")


def uint(n):
    if n < 128:
        return bytes([n])
    return bytes([128 | (n & 127)]) + uint(n >> 7)


def blob(data):
    return uint(len(data)) + data


def signed_login(protocol):
    # Local test identity only. An incompressible skin makes the Login packet
    # span several 9999-byte NetherNet fragments and multiple SCTP DATA chunks.
    key = ec.generate_private_key(ec.SECP384R1())
    pub = key.public_key().public_bytes(serialization.Encoding.DER,
                                        serialization.PublicFormat.SubjectPublicKeyInfo)
    cpk = base64.b64encode(pub).decode()

    def token(claims):
        body = url({"alg": "ES384", "x5u": cpk}) + b"." + url(claims)
        r, s = utils.decode_dss_signature(key.sign(body, ec.ECDSA(hashes.SHA384())))
        raw = r.to_bytes(48, "big") + s.to_bytes(48, "big")
        return body + b"." + base64.urlsafe_b64encode(raw).rstrip(b"=")

    jwt = token({"aud": "api://auth-minecraft-services/multiplayer", "cpk": cpk,
                 "xname": "", "leguuid": str(uuid.uuid4())})
    info = compact({"AuthenticationType": 2, "Token": jwt.decode()})
    client = token({"ThirdPartyName": "Interop", "SkinId": "local",
                    "SkinData": base64.b64encode(os.urandom(16384)).decode()})
    payload = b"".join(struct.pack("<I", len(v)) + v for v in (info, client))
    return b"\x01" + struct.pack(">I", protocol) + blob(payload)


def send(channel, packet):
    data = b"\0" + zlib.compress(blob(packet), wbits=-15)
    chunks = [data[i:i+9999] for i in range(0, len(data), 9999)]
    for i, chunk in enumerate(chunks):
        channel.send(bytes([len(chunks) - i - 1]) + chunk)


async def batch(queue):
    first = await queue.get()
    data = bytearray(first[1:])
    for expected in reversed(range(first[0])):
        part = await queue.get()
        if part[0] != expected:
            raise ValueError("NetherNet countdown out of order")
        data.extend(part[1:])
    if data[0] == 0:
        return zlib.decompress(data[1:], wbits=-15)
    if data[0] == 255:
        return bytes(data[1:])
    raise ValueError("unknown compression")


def read_uint(stream, max_bytes=5):
    value = 0
    for i in range(max_bytes):
        b = stream.read(1)
        if not b:
            raise ValueError("truncated varint")
        value |= (b[0] & 127) << (7 * i)
        if b[0] < 128:
            return value
    raise ValueError("invalid varint")


def network_recipe(data, cutter=False):
    """Read the recipe ID from the server's CraftingDataPacket."""
    stream = BytesIO(data)

    def string():
        return stream.read(read_uint(stream))

    def signed():
        n = read_uint(stream)
        return (n >> 1) ^ -(n & 1)

    slab = None
    for shaped in (True, False):
        for _ in range(read_uint(stream)):
            string()
            cells = signed() * signed() if shaped else None
            count = read_uint(stream)
            if shaped and count != cells:
                raise ValueError("bad ingredient count")
            ingredients = []
            for _ in range(count):
                if stream.read(1) == b"\x01":
                    string()
                    ingredients.append(string())
                signed()
                signed()
            outputs = []
            for _ in range(read_uint(stream)):
                outputs.append((signed(), struct.unpack("<H", stream.read(2))[0]))
                read_uint(stream)
                signed()
                string()
            stream.read(16)
            station = string()
            signed()
            if shaped and stream.read(1) != b"\x01":
                raise ValueError("unexpected shape flag")
            if stream.read(3) != b"\x01\x02\x00":
                raise ValueError("unexpected unlock requirement")
            net_id = read_uint(stream)
            if cutter:
                if station == b"stonecutter" and ingredients == [b"minecraft:stone"] and outputs == [(-899, 2)]:
                    slab = net_id
            elif ingredients == [b"minecraft:oak_log"] and outputs == [(5, 4)]:
                return net_id
    if cutter and slab is not None:
        if stream.read(4) != bytes(4):
            raise ValueError("unexpected multi or chemistry recipes")
        for _ in range(read_uint(stream)):
            string()
            ingredients = []
            for _ in range(3):
                if stream.read(1) != bytes([1]) or string() != b"name":
                    raise ValueError("unexpected smithing ingredient")
                ingredients.append(string())
                signed()
                signed()
            output = signed()
            stream.read(2)
            read_uint(stream)
            signed()
            string()
            if string() != b"smithing_table":
                raise ValueError("wrong smithing block")
            upgrade = read_uint(stream)
            if ingredients[1] == b"minecraft:diamond_pickaxe" and output == 621:
                return slab, upgrade
    raise ValueError("missing recipe")


def packets(data):
    stream = BytesIO(data)
    result = []
    while stream.tell() < len(data):
        size = read_uint(stream)
        raw = stream.read(size)
        if len(raw) != size:
            raise ValueError("truncated packet")
        packet = BytesIO(raw)
        result.append((read_uint(packet), packet.read()))
    return result


class Relay(asyncio.DatagramProtocol):
    """Local NAT simulation with delay and controlled loss in both directions."""

    def __init__(self, server, client, delay):
        self.delay = delay
        self.server = ("127.0.0.1", server)
        self.client = ("127.0.0.1", client)
        self.server_udp_limit = None
        self.counts = {self.client: 0, self.server: 0}
        self.dropped = {self.client: 0, self.server: 0}
        self.server_loss = {2}
        self.setup_loss = 0
        self.max_app_out = 0
        self.loss_threshold = 700
        self.drop_settings = False
        self.combine_login = False
        self.first_record = None
        self.burst = False
        self.waves = []
        self.last_send = None

    def connection_made(self, transport):
        self.transport = transport

    def datagram_received(self, data, addr):
        if addr not in self.counts:
            return
        target = self.client if addr == self.server else self.server
        if addr == self.server and data[:1] == b"\x17":
            self.max_app_out = max(self.max_app_out, len(data))
            if self.setup_loss:
                self.setup_loss -= 1
                return
        if self.drop_settings and addr == self.server and data[:1] == b"\x17" and len(data) >= 69:
            # One DTLS application record carrying the NetworkSettings reply.
            self.drop_settings = False
            return
        if self.combine_login and addr == self.client and data[:1] == b"\x17" and len(data) > 750:
            # DTLS allows several intact records in one UDP datagram.
            if self.first_record is None:
                self.first_record = data
                return
            data = self.first_record + data
            self.combine_login = False
        if (self.server_udp_limit is not None and addr == self.server
                and len(data) > self.server_udp_limit):
            return
        delay = self.delay
        if self.server_udp_limit is not None and len(data) >= self.loss_threshold:
            if self.burst and addr == self.server:
                # Drop the initial DATA flight and three retry flights.
                # Preserve STUN, small control messages and the return path.
                now = asyncio.get_running_loop().time()
                if self.last_send is None or now - self.last_send > 0.15:
                    self.waves.append(now)
                self.last_send = now
                if len(self.waves) <= 4:
                    self.dropped[addr] += 1
                    return
                self.burst = False
            self.counts[addr] += 1
            losses = self.server_loss if addr == self.server else {2}
            if self.counts[addr] in losses:
                self.dropped[addr] += 1
                return
            if self.counts[addr] % 5 == 1:
                delay += 0.025
        loop = asyncio.get_running_loop()
        loop.call_later(delay, self.forward, data, target)

    def forward(self, data, target):
        if not self.transport.is_closing():
            self.transport.sendto(data, target)


class Interop(unittest.IsolatedAsyncioTestCase):
    @unittest.skipUnless(os.environ.get("AXOLOTL_PNX_TEST_WORLD"), "set AXOLOTL_PNX_TEST_WORLD to a stopped PNX world")
    async def test_pnx_snapshot(self):
        await self.run_server(with_pack=False, scenario="pnx", delays=(0.035, 0.035))

    @unittest.skipUnless(BUNDLED.is_file() or os.environ.get("AXOLOTL_STRUCTURES_NBT"), "no village registry")
    async def test_native_villages(self):
        await self.run_server(with_pack=False, scenario="native", delays=(0.035, 0.035))

    async def test_normal_world(self):
        await self.run_server(with_pack=False, scenario="normal", delays=(0.035, 0.035))

    async def test_join(self):
        await self.run_server(with_pack=False)

    async def test_constrained_pack_spawn_and_gameplay(self):
        await self.run_server(with_pack=True)

    async def test_creative_flight(self):
        await self.run_server(False, scenario="flight")

    async def test_death_message_and_respawn(self):
        await self.run_server(False, delays=(0.035, 0.035), scenario="death")

    async def test_breeding(self):
        await self.run_server(False, scenario="breeding")

    async def test_chest_raft(self):
        await self.run_server(False, scenario="chest_raft")

    async def test_vanilla_interactions(self):
        await self.run_server(False, scenario="vanilla")

    async def test_riding(self):
        await self.run_server(False, scenario="riding")

    async def test_fence_navigation(self):
        await self.run_server(False, scenario="fence")

    async def test_skeleton_draw(self):
        await self.run_server(False, scenario="skeleton")

    async def test_mob_fluids(self):
        await self.run_server(False, scenario="mob_fluids")

    async def test_passive_animals(self):
        await self.run_server(False, scenario="animals")

    async def test_block_protection(self):
        await self.run_server(False, scenario="protect")

    async def test_forms_plugin(self):
        await self.run_server(False, scenario="forms")

    async def test_live_skin(self):
        await self.run_server(False, scenario="skin")

    async def test_pick_and_place(self):
        await self.run_server(False, scenario="pick")

    async def test_survival_mining(self):
        await self.run_server(False, scenario="mining")

    async def test_machines_and_projectiles(self):
        await self.run_server(False, scenario="machines")

    async def test_workstations_and_double_chest(self):
        await self.run_server(False, scenario="stations")

    async def test_storage_windows(self):
        await self.run_server(False, scenario="storage")

    async def test_milk_bucket(self):
        await self.run_server(False, scenario="milk")

    async def test_drinkable_potion(self):
        await self.run_server(False, scenario="potion")

    async def test_rejoin(self):
        # Same account, world, UDP mux and server process for all six joins.
        await self.run_server(with_pack=False, delays=(0.035,) * 3 + (0.110,) * 3)

    async def test_repeated_spawn_loss(self):
        await self.run_server(False, scenario="burst")

    async def test_retry_while_first_offer_is_pending(self):
        await self.run_server(False, scenario="retry")

    async def test_overlapping_offer(self):
        await self.run_server(False, scenario="overlap")

    async def test_combined_login_records(self):
        await self.run_server(False, scenario="combine")

    async def test_short_data_bundles(self):
        await self.run_server(False, scenario="short")

    async def test_lost_sctp_init(self):
        await self.run_server(False, scenario="init")

    async def test_lost_network_settings(self):
        await self.run_server(False, scenario="loss")

    async def run_server(self, with_pack, delays=(0.035,), scenario=None):
        with tempfile.TemporaryDirectory() as tmp:
            with socket.socket() as listener:
                listener.bind(("127.0.0.1", 0))
                port = listener.getsockname()[1]
            mode = "survival" if scenario in ("mining", "milk", "machines", "stations", "storage", "potion", "death", "animals", "breeding", "riding", "skeleton") else "creative"
            world = "level-seed=1977" if scenario in ("normal", "native") else "level-type=flat"
            if scenario == "native":
                override = os.environ.get("AXOLOTL_STRUCTURES_NBT")
                templates = (Path(override) if override else BUNDLED).read_bytes()
                if override:
                    Path(tmp, "structures.nbt").write_bytes(templates)
            if scenario == "pnx":
                source = Path(os.environ["AXOLOTL_PNX_TEST_WORLD"]).resolve(strict=True)
                world = f"level-type=pnx\npnx-source={source}"
            Path(tmp, "server.properties").write_text(
                f"server-ip=127.0.0.1\nserver-port={port}\nenable-ipv6=false\n"
                f"{world}\ngamemode={mode}\nview-distance=6\nmax-players=5\nenable-query=false\nxbox-auth=off\n")
            Path(tmp, "pocketmine.yml").write_text(
                "transport:\n  name: nethernet\n  nethernet:\n    ice-udp-mux: true\n"
                f"    port-range: [{port}, {port}]\n    advertise-addresses: [127.0.0.1]\n")
            pack = None
            if with_pack:
                directory = Path(tmp, "resource_packs")
                directory.mkdir()
                directory.joinpath("resource_packs.yml").write_text(
                    "force_resources: true\nresource_stack: [test.mcpack]\n")
                pack_id = str(uuid.uuid4())
                archive = directory / "test.mcpack"
                with zipfile.ZipFile(archive, "w") as z:
                    z.writestr("manifest.json", compact({"header": {
                        "uuid": pack_id, "version": [1, 2, 3], "name": "Test"}}))
                    z.writestr("data.bin", os.urandom(260 * 1024))
                pack = pack_id.encode(), archive.read_bytes()
            args = [SERVER]
            if scenario in ("forms", "protect"):
                lib = {"win32": f"{scenario}.dll", "darwin": f"lib{scenario}.dylib"}.get(
                    sys.platform, f"lib{scenario}.so")
                args.extend(["--plugin", SERVER.with_name(lib)])
            proc = await asyncio.create_subprocess_exec(
                *args, cwd=tmp, stdin=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
                env={**os.environ, "AXOLOTL_JOIN_TRACE": "1"})
            try:
                async with asyncio.timeout(120 if scenario == "pnx" else 10):
                    while b"NetherNet LAN UDP" not in (line := await proc.stderr.readline()):
                        if not line:
                            self.fail("server did not start")
                        if scenario == "pnx":
                            print(line.decode().rstrip())
                if scenario == "native":
                    if not override:
                        self.assertFalse(Path(tmp, "structures.nbt").exists())
                    folder = Path(tmp, "worlds", "world")
                    self.assertTrue((folder / ".axolotl-rs-normal-v3").is_file())
                    self.assertEqual((folder / "structures.nbt").read_bytes(), templates)
                if scenario == "pnx":
                    folder = Path(tmp, "worlds", "world")
                    self.assertTrue((folder / ".axolotl-rs-pnx-v1").is_file())
                    self.assertTrue((folder / "pnx-overworld.zlib").is_file())
                protocol = json.loads(query(port)[2])["protocol"]
                login = signed_login(protocol)
                for attempt, delay in enumerate(delays, 1):
                    pc = RTCPeerConnection(RTCConfiguration(iceServers=[]))
                    try:
                        async with asyncio.timeout(50):
                            await self.join(pc, port, proc, pack, protocol, login, delay,
                                            attempt if len(delays) > 1 else None, scenario)
                    finally:
                        await pc.close()
                    if attempt < len(delays) or scenario == "combine":
                        # Allow the last DTLS packets to traverse the relay.
                        await asyncio.sleep(0.4)
            finally:
                _, log = await asyncio.wait_for(proc.communicate(b"stop\n"), 5)
                print(log.decode())
            self.assertEqual(proc.returncode, 0)
            self.assertEqual(log.count(b"initial state queued elapsed_ms="), len(delays))
            self.assertEqual(log.count(b"spawn confirmed by client"), len(delays))
            self.assertEqual(log.count(b"since_radius_ms="), len(delays))
            self.assertEqual(log.count(b"since_spawn_ms="), len(delays))
            if scenario == "combine":
                self.assertRegex(log, rb"UDP totals .*over_1500=[1-9]")
            offers = len(delays) + int(scenario in ("retry", "overlap"))
            self.assertEqual(log.count(b"ICE local hosts v4=1 v6=0 mux=true"), offers)
            if scenario in ("retry", "overlap"):
                self.assertEqual(log.count(b"HTTP join POST received"), 2)
                self.assertNotIn(b"SCTP stalled", log)

    async def join(self, pc, port, proc, pack, protocol, login, delay, attempt, scenario):
        reliable = pc.createDataChannel("ReliableDataChannel")
        other = pc.createDataChannel("UnreliableDataChannel", ordered=False, maxRetransmits=0)
        opened = [asyncio.Event(), asyncio.Event()]
        for channel, ready in zip((reliable, other), opened):
            channel.on("open", ready.set)
        rx = asyncio.Queue()
        reliable.on("message", rx.put_nowait)
        with patch("aioice.ice.get_host_addresses", return_value=["127.0.0.1"]):
            await pc.setLocalDescription(await pc.createOffer())
        # NetherNet uses a single SHA-256 fingerprint.
        offer = "".join(line + "\r\n" for line in pc.localDescription.sdp.splitlines()
                        if not line.startswith(("a=fingerprint:sha-384", "a=fingerprint:sha-512")))
        candidate = next(line for line in offer.splitlines() if line.startswith("a=candidate:"))
        client_port = int(candidate.split()[5])
        transport, relay = await asyncio.get_running_loop().create_datagram_endpoint(
            lambda: Relay(port, client_port, delay), local_addr=("127.0.0.1", 0))
        self.addCleanup(transport.close)
        relay_port = transport.get_extra_info("sockname")[1]
        offer = offer.replace(f"127.0.0.1 {client_port} typ", f"127.0.0.1 {relay_port} typ")
        if scenario == "short":
            # Two adjacent 540-byte writes fit upstream's SCTP MTU together,
            # but a bundled UDP datagram cannot traverse this relay.
            self.assertIn("a=max-message-size:65536", offer)
            offer = offer.replace("a=max-message-size:65536", "a=max-message-size:540")
            relay.loss_threshold = 500
        if scenario == "retry":
            # Ignore the first answer, then reconnect through the same NAT
            # socket while the first server peer still has outstanding checks.
            status, _, _ = query(port, "/v1/join/7", "POST",
                                 {"Content-Type": "application/sdp"}, offer.encode())
            self.assertEqual(status, 200)
            await asyncio.sleep(0.15)
        now = asyncio.get_running_loop().time
        started = now()
        status, _, answer = query(port, "/v1/join/7", "POST",
                                  {"Content-Type": "application/sdp"}, offer.encode())
        self.assertEqual(status, 200, answer[:10])
        # Normally both endpoints send INIT. Make aiortc passive so that
        # losing three server INITs cannot be masked by a simultaneous open.
        passive = nullcontext()
        if scenario == "init":
            relay.setup_loss = 3
            passive = patch.object(type(pc.sctp), "is_server", new=property(lambda _: True))
        with passive:
            await pc.setRemoteDescription(RTCSessionDescription(
                answer.decode().replace(f"127.0.0.1 {port} typ", f"127.0.0.1 {relay_port} typ"), "answer"))
            await asyncio.gather(*(event.wait() for event in opened))
        self.assertEqual(relay.setup_loss, 0)
        relay.drop_settings = scenario == "loss"
        reliable.send(b"\0\x06\xc1\x01" + struct.pack(">I", protocol))
        self.assertEqual((await rx.get())[:4], b"\0\x0d\x8f\x01")
        # At 944 bytes the old sender got through StartGame but stalled on
        # the first pair of registry datagrams (2/29, 1758 bytes pending).
        # Use a tighter path for the pack download and post-spawn traffic.
        relay.server_udp_limit = 896 if pack or scenario == "short" else 944
        self.assertFalse(relay.drop_settings)
        if scenario == "overlap":
            # No client accepts the second answer. Probes from this pending
            # connection must not redirect the existing data channels.
            status, _, _ = query(port, "/v1/join/7", "POST",
                                 {"Content-Type": "application/sdp"}, offer.encode())
            self.assertEqual(status, 200)
            await asyncio.sleep(0.4)
        relay.combine_login = scenario == "combine"
        send(reliable, login)
        self.assertEqual([pid for pid, _ in packets(await batch(rx))], [2, 6])
        if pack:
            pack_id, original = pack
            send(reliable, b"\x08\x01" + blob(b"downloading") + b"\x01" + blob(pack_id + b"_1.2.3"))
            [(pid, body)] = packets(await batch(rx))
            self.assertEqual(pid, 0x52)
            stream = BytesIO(body)
            self.assertEqual(stream.read(read_uint(stream)), pack_id)
            size, count, total = struct.unpack("<IIQ", stream.read(16))
            self.assertEqual((size, count, total), (160 * 1024, 2, len(original)))
            self.assertEqual(stream.read(read_uint(stream)), hashlib.sha256(original).digest())
            received = bytearray()
            for index in range(count):
                send(reliable, b"\x54" + blob(pack_id) + struct.pack("<I", index))
                [(pid, body)] = packets(await batch(rx))
                self.assertEqual(pid, 0x53)
                stream = BytesIO(body)
                self.assertEqual(stream.read(read_uint(stream)), pack_id)
                self.assertEqual(struct.unpack("<IQ", stream.read(12)), (index, len(received)))
                received.extend(stream.read(read_uint(stream)))
            self.assertEqual(received, original)
        send(reliable, b"\x08\x02" + blob(b"downloadingfinished"))
        self.assertEqual(packets(await batch(rx))[0][0], 7)
        # Lose three consecutive DATA datagrams. Later batches may already
        # be in flight, but the client must see all four in order.
        if not pack:
            relay.counts[relay.server] = 0
            relay.burst = scenario == "burst"
            relay.server_loss = set() if relay.burst else {2, 3, 4}
        ready = now()
        send(reliable, b"\x08\x03" + blob(b"resourcepackstackfinished"))
        for pid in (0x139, 0x0b, 0xa2, 0x1d):
            initial = packets(await batch(rx))
            self.assertEqual(initial[0][0], pid)
            if pid == 0x0b:
                if scenario == "animals":
                    for (code, data), kind in zip(initial[1:], (b"cow", b"pig", b"chicken"), strict=True):
                        self.assertEqual(code, 0xa5)
                        self.assertIn(b"minecraft:" + kind, data)
                        self.assertIn(b"minecraft:climate_variant", data)
                        self.assertIn(b"minecraft:sound_variant", data)
                start_game = BytesIO(initial[0][1])
                read_uint(start_game)  # signed unique ID
                actor = read_uint(start_game)
                self.assertEqual(actor, attempt or 1)
        initial_received = now()
        if scenario == "death":
            self.check_last_death(dict(initial)[0x27], actor, attempt == 2)
        recipe = network_recipe(dict(initial)[0x34], scenario == "stations")
        send(reliable, b"\x45\x0c\x10")
        # Time sync packets can arrive before the radius reply on slower paths.
        radius = False
        chunks = 0
        spawned = False
        initialized = False
        greeted = False
        while not initialized or chunks < 113:
            for pid, body in packets(await batch(rx)):
                if pid == 0x46:
                    self.assertEqual(body, b"\x0c")
                    radius = True
                elif pid == 0x3a:
                    self.assertTrue(radius)
                    chunks += 1
                elif pid == 2 and body == b"\0\0\0\x03":
                    self.assertFalse(spawned)
                    self.assertGreaterEqual(chunks, 50)
                    spawned = True
                    send(reliable, b"\x71" + uint(actor))
                elif pid == 9 and scenario == "forms":
                    self.assertEqual(body, bytes(3) + blob(b"Hi Interop, type !menu") + bytes(3))
                    greeted = True
                elif pid == 0x27 and spawned:
                    initialized = True
                    if attempt is not None:
                        print(f"join={attempt} rtt_ms={delay * 2000:.0f} "
                              f"initial_ms={(initial_received - ready) * 1000:.0f} "
                              f"post_to_spawn_ms={(now() - started) * 1000:.0f}")
        self.assertEqual(chunks, 113)
        self.assertLessEqual(relay.max_app_out, 896)
        self.assertEqual(relay.dropped[relay.client], 1)
        if scenario == "burst":
            self.assertEqual(len(relay.waves), 5)
            self.assertGreaterEqual(relay.dropped[relay.server], 4)
            # Allow scheduling slack above the 3 s data retry cap.
            self.assertLess(max(b - a for a, b in zip(relay.waves, relay.waves[1:])), 4.5)
        else:
            self.assertEqual(relay.dropped[relay.server], 1 if pack else 3)
        if scenario == "breeding":
            async with asyncio.timeout(18):
                await self.breed_cows(proc, reliable, rx, actor)
        if scenario == "chest_raft":
            async with asyncio.timeout(15):
                await self.chest_raft(proc, reliable, rx, actor)
        if scenario == "vanilla":
            async with asyncio.timeout(22):
                await self.vanilla_interactions(proc, reliable, rx, actor)
        if scenario == "riding":
            async with asyncio.timeout(8):
                await self.ride_pig(proc, reliable, rx, actor)
        if scenario == "fence":
            async with asyncio.timeout(12):
                await self.fence_navigation(proc, reliable, rx, actor)
        if scenario == "skeleton":
            async with asyncio.timeout(8):
                await self.skeleton_draw(proc, rx, actor)
        if scenario == "mob_fluids":
            async with asyncio.timeout(12):
                await self.mob_fluids(proc, reliable, rx, actor)
        if scenario == "animals":
            async with asyncio.timeout(10):
                await self.passive_animals(proc, reliable, rx, actor)
        if scenario == "death" and attempt == 1:
            async with asyncio.timeout(6):
                await self.death_and_respawn(proc, reliable, rx, actor)
        if scenario == "protect":
            async with asyncio.timeout(6):
                await self.protected_break(reliable, rx)
        if scenario == "forms":
            self.assertTrue(greeted)
            async with asyncio.timeout(6):
                await self.forms_plugin(reliable, rx)
        if scenario == "skin":
            async with asyncio.timeout(10):
                await self.live_skin(reliable, rx, dict(initial)[0x3f])
        if scenario == "pick":
            async with asyncio.timeout(6):
                await self.pick_and_place(reliable, rx)
                await self.sneaking_reach(reliable, rx)
        if scenario == "flight":
            async with asyncio.timeout(6):
                await self.creative_flight(reliable, rx, actor)
        if scenario == "machines":
            async with asyncio.timeout(20):
                await self.machines(proc, reliable, rx, actor)
        if scenario == "stations":
            async with asyncio.timeout(15):
                await self.workstations(proc, reliable, rx, actor, recipe)
        if scenario == "storage":
            async with asyncio.timeout(15):
                await self.storage_windows(proc, reliable, rx, actor)
        if scenario == "potion":
            async with asyncio.timeout(7):
                await self.drink_potion(proc, reliable, rx, actor)
        if scenario == "milk":
            async with asyncio.timeout(7):
                await self.drink_milk(proc, reliable, rx)
        if scenario == "mining":
            async with asyncio.timeout(6):
                await self.survival_mining(reliable, rx)
                await self.movement(reliable, rx, actor)
        if attempt is not None or scenario is not None:
            return
        async with asyncio.timeout(6):
            await self.inventory_and_break(reliable, rx)
        if pack:
            # Exercise a large, poorly compressible batch after the spawn ACK.
            proc.stdin.write(b"particle heart 0 5 0 4 1 4 512\n")
            await proc.stdin.drain()
            count = 0
            async with asyncio.timeout(10):
                while count < 512:
                    count += sum(pid == 0x19 for pid, _ in packets(await batch(rx)))
            self.assertEqual(count, 512)
        proc.stdin.write(b"give Interop diamond_sword\nenchant Interop sharpness 5\n")
        await proc.stdin.drain()
        async with asyncio.timeout(5):
            found = False
            while not found:
                for pid, body in packets(await batch(rx)):
                    if pid != 0x31 or not body.startswith(b"\x00\x24"):
                        continue
                    stream = BytesIO(body[2:])
                    if struct.unpack("<hH", stream.read(4)) != (318, 1):
                        continue
                    self.assertEqual(read_uint(stream), 0)
                    self.assertEqual(stream.read(1), b"\x01")
                    self.assertGreater(read_uint(stream), 0)
                    self.assertEqual(read_uint(stream), 0)
                    extra = stream.read(read_uint(stream))
                    if extra == bytes(10):
                        continue  # inventory sync between /give and /enchant
                    self.assertEqual(extra, b"\xff\xff\x01\x0a\0\0\x09\x04\0ench\x0a\x01\0\0\0"
                                     b"\x02\x02\0id\x09\0\x02\x03\0lvl\x05\0" + bytes(10))
                    found = True
        async with asyncio.timeout(6):
            await self.craft_oak(proc, reliable, rx, recipe)


    async def breed_cows(self, proc, reliable, rx, actor):
        proc.stdin.write(b"give Interop wheat 3\nsummon cow -0.5 4 2.5\nsummon cow 1.5 4 2.5\n")
        await proc.stdin.drain()
        cows, hearts = [], set()
        wheat = None
        fed = 0
        while True:
            for pid, body in packets(await batch(rx)):
                stream = BytesIO(body)
                if pid == 0x1f and read_uint(stream) == actor:
                    item, count = struct.unpack("<hH", stream.read(4))
                    if (item, count) == (337, 3 - fed):
                        wheat = body[len(uint(actor)):-3]
                elif pid == 0x0d:
                    unique, runtime = read_uint(stream), read_uint(stream)
                    if stream.read(read_uint(stream)) != b"minecraft:cow":
                        continue
                    self.assertNotIn(runtime, cows)
                    self.assertEqual(unique, 2 * runtime)
                    cows.append(runtime)
                    if len(cows) == 3:
                        self.assertEqual(hearts, set(cows[:2]))
                        stream.read(40)
                        self.assertEqual(read_uint(stream), 1)
                        self.assertEqual(stream.read(read_uint(stream)), b"minecraft:health")
                        stream.read(12)
                        self.assertEqual(stream.read(4), bytes([4, 0, 7, 7]))
                        flags = 0
                        for n in range(10):
                            byte = stream.read(1)[0]
                            flags |= (byte & 127) << (7 * n)
                            if byte < 128:
                                break
                        self.assertTrue((flags >> 1) & (1 << 11))
                        for tag, value in [(38, 0.5), (53, 0.45), (54, 0.65)]:
                            self.assertEqual(stream.read(3), bytes([tag, 3, 3]))
                            self.assertAlmostEqual(struct.unpack("<f", stream.read(4))[0], value)
                        self.check_farm_properties(stream, b"minecraft:cow")
                elif pid == 0x1b:
                    target = read_uint(stream)
                    event = stream.read(1)[0]
                    if event == 21:
                        hearts.add(target)
                    if event == 60:
                        self.assertEqual(fed, 3)
                        self.assertEqual(target, cows[2])
                        return
            if len(cows) >= max(2, fed + 1) and wheat:
                send(reliable, bytes([0x1e, 0, 0, 3, 0]) + uint(cows[fed]) + bytes(3) + wheat + bytes(24))
                fed += 1
                wheat = None

    def boat_controls(self, proc, reliable, rx, actor):
        async def receive(pid, prefix=b""):
            while True:
                for code, body in packets(await batch(rx)):
                    if code == pid and body.startswith(prefix):
                        return body

        async def equip(name, item):
            proc.stdin.write(f"clear Interop\ngive Interop {name} 1\n".encode())
            await proc.stdin.drain()
            hand = await receive(0x1f, uint(actor) + struct.pack("<hH", item, 1))
            return hand[len(uint(actor)):-3]

        def click(x, y, z, wrapper, block):
            header = bytes([0x1e, 0, 0, 2, 0, 0, 1, 2*x, 2*y, 2*z, 1, 0, 0])
            hit = struct.pack("<6f", 0.5, 5.62, 0.5, 0.5, 1, 0.5)
            send(reliable, header + wrapper + hit + uint(block) + bytes([1, 0]))

        return receive, equip, click

    async def chest_raft(self, proc, reliable, rx, actor):
        receive, equip, click = self.boat_controls(proc, reliable, rx, actor)

        held = await equip("water_bucket", 365)
        click(0, 3, 3, held, 17307)
        await receive(0x15, bytes([0, 8, 6]) + uint(14898))
        held = await equip("bamboo_chest_raft", 669)
        click(0, 4, 3, held, 14898)
        spawn = BytesIO(await receive(0x0d))
        read_uint(spawn)
        boat = read_uint(spawn)
        self.assertEqual(spawn.read(read_uint(spawn)), b"minecraft:chest_boat")
        start = struct.unpack("<3f", spawn.read(12))
        self.assert_buoyancy(spawn, chest=True)
        # Open from shore while sneaking, deposit into the last slot.
        pose = struct.pack("<8f", 0, 0, 0.5, 5.62, 0.5, 0, 0, 0)
        send(reliable, uint(0x90) + pose + bytes([2, 16, 54]) + bytes(57))
        send(reliable, bytes([0x21, 4]) + uint(boat) + bytes(1))
        await receive(0x27, uint(actor) + bytes([1, 100, 4, 4]) + blob(b"action.interact.opencontainer"))
        use = bytes([0x1e, 0, 0, 3, 0]) + uint(boat) + bytes(3)
        send(reliable, use + held + bytes(24))
        await receive(0x31, bytes([2, 27]))
        diamond = await equip("diamond", 306)
        stack_id = read_uint(BytesIO(diamond[6:])) >> 1
        action = bytes([1, 1, 1, 12, 0, 0]) + struct.pack("<i", stack_id)
        action += bytes([7, 0, 26]) + bytes(4)
        send(reliable, uint(0x93) + bytes([1, 1, 1]) + action + bytes(5))
        self.assertEqual((await receive(0x94))[:3], bytes([1, 0, 1]))
        send(reliable, bytes([0x2f, 2, 0, 0]))
        await receive(0x2f, bytes([2, 0, 0]))
        send(reliable, uint(0x90) + pose + bytes([1, 56]) + bytes(57))
        send(reliable, use + bytes(8 + 24))
        link = uint(boat * 2) + uint(actor * 2)
        await receive(0x29, link + bytes([1]))
        # Even an idle controller gets fresh authority at the waterline.
        for _ in range(2):
            move = await receive(0x12, uint(boat))
            actual = struct.unpack_from("<3f", move, len(uint(boat)) + 1)
            self.assertAlmostEqual(actual[1], start[1], places=4)
        send(reliable, bytes([0x21, 6]) + uint(actor) + bytes(1))
        items = await receive(0x31, bytes([3, 27]))
        self.assertIn(struct.pack("<hH", 306, 1), items)

    def assert_buoyancy(self, spawn, chest=False):
        data = spawn.read()
        key = bytes([119, 0, 0, 1, 121, 4, 4])
        self.assertIn(key, data)
        stream = BytesIO(data.split(key, 1)[1])
        payload = json.loads(stream.read(read_uint(stream)))
        self.assertEqual(payload["liquid_blocks"], ["minecraft:water", "minecraft:flowing_water"])
        self.assertGreaterEqual(payload["base_buoyancy"], 1)
        if chest:
            self.assertIn(bytes([44, 0, 0, 34, 45, 2, 2, 54]), stream.read())

    async def vanilla_interactions(self, proc, reliable, rx, actor):
        receive, equip, click = self.boat_controls(proc, reliable, rx, actor)

        for x, name, item, expected, sound in [
                (2, "wooden_door", 362, 8110, "wooden_door"),
                (3, "trapdoor", 96, 1606, "wooden_trapdoor")]:
            held = await equip(name, item)
            click(x, 3, 0, held, 17307)
            update = await receive(0x15, bytes([2*x, 8, 0]))
            self.assertEqual(read_uint(BytesIO(update[3:])), expected)
            for action in ("open", "close"):
                click(x, 4, 0, held, expected)
                await receive(0x56, blob(f"{action}.{sound}".encode()))

        held = await equip("water_bucket", 365)
        click(0, 3, 3, held, 17307)
        await receive(0x15, bytes([0, 8, 6]) + uint(14898))
        await receive(0x15, bytes([0, 8, 8]) + uint(14899))
        held = await equip("oak_boat", 378)
        click(0, 4, 3, held, 14898)
        spawn = BytesIO(await receive(0x0d))
        read_uint(spawn)
        boat = read_uint(spawn)
        self.assertEqual(spawn.read(read_uint(spawn)), b"minecraft:boat")
        start = struct.unpack("<3f", spawn.read(12))
        self.assert_buoyancy(spawn)
        send(reliable, bytes([0x21, 4]) + uint(boat) + bytes(1))
        prompt = uint(actor) + bytes([1, 100, 4, 4]) + blob(b"action.interact.ride.boat")
        await receive(0x27, prompt)
        send(reliable, bytes([0x1e, 0, 0, 3, 0]) + uint(boat) + bytes(3) + held + bytes(24))
        link = uint(boat * 2) + uint(actor * 2)
        await receive(0x29, link + bytes([1]))
        # Both mobile paddles. A forged position must not teleport the boat.
        pose = struct.pack("<8f", 0, 0, 30, 5.62, 20, 0, 0, 0)
        send(reliable, uint(0x90) + pose + bytes([2, 92, 94]) + bytes(57))
        move = await receive(0x12, uint(boat))
        x, y, z = struct.unpack_from("<3f", move, len(uint(boat)) + 1)
        self.assertAlmostEqual(x, start[0])
        self.assertAlmostEqual(y, start[1], places=4)
        self.assertTrue(start[2] < z < start[2] + 1)
        send(reliable, bytes([0x21, 3]) + uint(boat) + bytes(1))
        await receive(0x29, link + bytes([0]))

        held = await equip("tnt", 46)
        click(7, 3, 0, held, 17307)
        block = read_uint(BytesIO((await receive(0x15, bytes([14, 8, 0])))[3:]))
        click(7, 4, 0, await equip("flint_and_steel", 301), block)
        spawn = BytesIO(await receive(0x0d))
        read_uint(spawn)
        read_uint(spawn)
        self.assertEqual(spawn.read(read_uint(spawn)), b"minecraft:tnt")
        # The first viewer snapshot may follow the first simulation tick.
        metadata = spawn.read()
        fuse = read_uint(BytesIO(metadata.split(bytes([55, 2, 2]), 1)[1])) >> 1
        self.assertTrue(75 <= fuse <= 80)
        await receive(0x7b, blob(b"explode"))

    async def ride_pig(self, proc, reliable, rx, actor):
        proc.stdin.write(b"give Interop saddle 1\nsummon pig 0.5 4 2.5\n")
        await proc.stdin.drain()
        pig = saddle = None
        while not (pig and saddle):
            for pid, body in packets(await batch(rx)):
                if pid == 0x1f and body.startswith(uint(actor) + struct.pack("<hH", 374, 1)):
                    saddle = body[len(uint(actor)):-3]
                if pid == 0x0d and b"minecraft:pig" in body:
                    s = BytesIO(body)
                    read_uint(s)
                    pig = read_uint(s)
        use = bytes([0x1e, 0, 0, 3, 0]) + uint(pig) + bytes(3)
        # Mobile Interact::MOUSEOVER should produce a local player's prompt.
        send(reliable, bytes([0x21, 4]) + uint(pig) + bytes(1))
        tag = uint(actor) + bytes([1, 100, 4, 4])
        while (0x27, tag + blob(b"action.interact.saddle") + bytes(3)) not in packets(await batch(rx)):
            pass
        send(reliable, use + saddle + bytes(24))
        empty = uint(actor) + bytes(11)
        while (0x1f, empty) not in packets(await batch(rx)):
            pass
        send(reliable, use + bytes(32))
        link = uint(pig * 2) + uint(actor * 2)
        linked = seated = False
        while not (linked and seated):
            for pid, body in packets(await batch(rx)):
                if pid == 0x29 and body == link + bytes([1, 1, 1]) + bytes(4):
                    linked = True
                if pid == 0x27 and body.startswith(uint(actor) + bytes([2, 0, 7, 7])):
                    stream = BytesIO(body[len(uint(actor)) + 4:])
                    self.assertTrue((read_uint(stream, 10) >> 1) & (1 << 2))
                    self.assertEqual(stream.read(3), bytes([56, 8, 8]))
                    x, y, z = struct.unpack("<3f", stream.read(12))
                    self.assertEqual((x, z), (0, 0))
                    self.assertAlmostEqual(y, 1.85, places=5)
                    seated = True
        proc.stdin.write(b"give Interop carrot_on_a_stick 1\n")
        await proc.stdin.drain()
        positions = []
        while len(positions) < 4:
            for pid, body in packets(await batch(rx)):
                if pid == 0x12 and body.startswith(uint(pig)):
                    positions.append(struct.unpack_from("<3f", body, len(uint(pig)) + 1))
        self.assertGreater(positions[-1][2], positions[0][2])
        send(reliable, bytes([0x21, 3]) + uint(pig) + bytes(1))
        while (0x29, link + bytes([0, 1, 1]) + bytes(4)) not in packets(await batch(rx)):
            pass

    async def fence_navigation(self, proc, reliable, rx, actor):
        # Place a three-block barrier in creative through normal transactions.
        proc.stdin.write(b"give Interop oak_fence 3\n")
        await proc.stdin.drain()
        fence = None
        while not fence:
            for pid, body in packets(await batch(rx)):
                if pid == 0x1f and body.startswith(uint(actor)):
                    stack = body[len(uint(actor)):-3]
                    if struct.unpack_from("<hH", stack)[1] == 3:
                        fence = stack
        for x in (1, 0, 2):  # signed VarInt for -1, 0, 1
            header = bytes([0x1e, 0, 0, 2, 0, 0, 1, x, 6, 6, 1, 0, 0])
            click = struct.pack("<6f", 0.5, 5.62, 0.5, 0.5, 1, 0.5)
            send(reliable, header + fence + click + uint(17307) + bytes([1, 0]))
            update = bytes([x, 8, 6]) + uint(15638) + bytes([3, 0])
            while (0x15, update) not in packets(await batch(rx)):
                pass

        proc.stdin.write(b"clear Interop\ngive Interop wheat 1\nsummon cow 0.5 4 6.5\n")
        await proc.stdin.drain()
        cow = None
        went_around = looked_at_player = walking = heard_steps = False
        while True:
            for pid, body in packets(await batch(rx)):
                if pid == 0x0d and b"minecraft:cow" in body:
                    stream = BytesIO(body)
                    read_uint(stream)
                    cow = read_uint(stream)
                elif pid == 0x28 and cow and body.startswith(uint(cow)):
                    dx, dy, dz = struct.unpack_from("<3f", body, len(uint(cow)))
                    walking |= dy == 0 and dx * dx + dz * dz > 0
                elif pid == 0x7b and body.startswith(blob(b"step")) and b"minecraft:cow" in body:
                    heard_steps = True
                elif pid == 0x12 and cow and body.startswith(uint(cow)):
                    x, y, z = struct.unpack_from("<3f", body, len(uint(cow)) + 1)
                    self.assertAlmostEqual(y, 4.0)
                    pitch, yaw, head = body[-3:]
                    looked_at_player |= pitch != 0 and head != yaw
                    if 2.55 < z < 4.45:
                        self.assertGreaterEqual(abs(x - 0.5), 1.949)
                        went_around = True
                    if z < 2.2:
                        self.assertTrue(went_around)
                        self.assertTrue(looked_at_player)
                        self.assertTrue(walking and heard_steps)
                        return

    async def skeleton_draw(self, proc, rx, actor):
        proc.stdin.write(b"time set midnight\nsummon skeleton 0.5 4 7.5\n")
        await proc.stdin.drain()
        skeleton = None
        drawing = released = arrow = sound = False
        while not (released and arrow and sound):
            for pid, body in packets(await batch(rx)):
                if pid == 0x0d and b"minecraft:skeleton" in body:
                    stream = BytesIO(body)
                    read_uint(stream)
                    skeleton = read_uint(stream)
                elif pid == 0x0d and b"minecraft:arrow" in body:
                    self.assertTrue(drawing)
                    arrow = True
                elif pid == 0x56 and body.startswith(blob(b"random.bow")):
                    self.assertTrue(drawing)
                    sound = True
                elif not (pid == 0x27 and skeleton and body.startswith(uint(skeleton))):
                    continue
                # TARGET_EID and FLAGS2 are signed varlongs with duplicate type tags.
                if bytes([6, 7, 7]) + uint(actor * 2) + bytes([92, 7, 7]) + uint(1 << 25) in body:
                    drawing = True
                if drawing and bytes([6, 7, 7, 0, 92, 7, 7, 0]) in body:
                    released = True

    async def mob_fluids(self, proc, reliable, rx, actor):
        receive, equip, click = self.boat_controls(proc, reliable, rx, actor)
        for item, name, x, z in [(365, "water", 0, 4), (366, "lava", 4, 0)]:
            held = await equip(name + "_bucket", item)
            click(x, 3, z, held, 17307)
            await receive(0x15, bytes([x * 2, 8, z * 2]))
            proc.stdin.write(f"summon pig {x + 0.5} 5 {z + 0.5}\n".encode())
            await proc.stdin.drain()
            pig = None
            immersed = hurt = False
            while not immersed or (name == "lava" and not hurt):
                for pid, body in packets(await batch(rx)):
                    if pid == 0x0d and b"minecraft:pig" in body:
                        stream = BytesIO(body)
                        read_uint(stream)
                        pig = read_uint(stream)
                    if pig is None or not body.startswith(uint(pig)):
                        continue
                    if pid == 0x12:
                        flags, px, y, pz = struct.unpack_from("<Bfff", body, len(uint(pig)))
                        if 4 < y < 4.88 and int(px) == x and int(pz) == z:
                            self.assertEqual(flags & 1, 0)
                            immersed = True
                    if pid == 0x1b and body == uint(pig) + bytes([2, 0, 0]):
                        hurt = True
            self.assertEqual(hurt, name == "lava")

    def check_farm_properties(self, stream, name):
        if name == b"minecraft:sheep":
            self.assertEqual(stream.read(), bytes(4))
            return
        self.assertEqual(read_uint(stream), 2)
        self.assertEqual(read_uint(stream), 0)
        self.assertEqual(read_uint(stream), 0)  # temperate plains
        self.assertEqual(read_uint(stream), 1)
        self.assertIn(read_uint(stream), (0, 2, 4) if name == b"minecraft:pig" else (0, 2))
        self.assertEqual(stream.read(), bytes(3))

    async def passive_animals(self, proc, reliable, rx, actor):
        # Verify AddActor data independently of the Rust world and serializer.
        proc.stdin.write(b"give Interop bucket 1\nsummon cow 0.5 4 2.5\n"
                         b"summon sheep -1.5 4 2.5\nsummon pig 2.5 4 2.5\n")
        await proc.stdin.drain()
        actors = {}
        bucket = None
        while len(actors) < 3 or not bucket:
            for pid, body in packets(await batch(rx)):
                if pid == 0x1f and body.startswith(uint(actor) + struct.pack("<hH", 363, 1)):
                    bucket = body[len(uint(actor)):-3]
                if pid != 0x0d:
                    continue
                stream = BytesIO(body)
                unique, runtime = read_uint(stream), read_uint(stream)
                self.assertEqual(unique, runtime * 2)
                self.assertNotEqual(runtime, actor)
                name = stream.read(read_uint(stream))
                self.assertIn(name, (b"minecraft:cow", b"minecraft:sheep", b"minecraft:pig"))
                self.assertNotIn(runtime, actors.values())
                self.assertNotIn(name, actors)
                actors[name] = runtime
                self.assertEqual(struct.unpack("<3f", stream.read(12))[1], 4.)
                stream.read(28)  # velocity and rotations
                self.assertEqual(read_uint(stream), 1)
                self.assertEqual(stream.read(read_uint(stream)), b"minecraft:health")
                hp = 8 if name == b"minecraft:sheep" else 10
                self.assertEqual(struct.unpack("<3f", stream.read(12)), (0, hp, hp))
                self.assertEqual(read_uint(stream), 5 if hp == 8 else 4)
                self.assertEqual(stream.read(3), bytes([0, 7, 7]))
                while stream.read(1)[0] & 128:
                    pass
                if hp == 8:
                    self.assertEqual(stream.read(3), bytes([3, 0, 0]))
                    self.assertIn(stream.read(1)[0], (0, 6, 7, 8, 12, 15))
                self.assertEqual(stream.read(3), bytes([38, 3, 3]))
                self.assertAlmostEqual(struct.unpack("<f", stream.read(4))[0], 1)
                self.assertEqual(stream.read(3), bytes([53, 3, 3]))
                self.assertAlmostEqual(struct.unpack("<f", stream.read(4))[0], 0.9)
                self.assertEqual(stream.read(3), bytes([54, 3, 3]))
                height = 0.9 if name == b"minecraft:pig" else 1.3
                self.assertAlmostEqual(struct.unpack("<f", stream.read(4))[0], height)
                self.check_farm_properties(stream, name)

        def use(target, action, stack):
            header = bytes([0x1e, 0, 0, 3, 0]) + uint(target) + bytes([action * 2, 0, 0])
            send(reliable, header + stack + bytes(24))

        use(actors[b"minecraft:cow"], 0, bucket)
        milk = None
        while not milk:
            for pid, body in packets(await batch(rx)):
                if pid == 0x1f and body.startswith(uint(actor) + struct.pack("<hH", 364, 1)):
                    milk = body[len(uint(actor)):-3]
        # Dye the sheep and check its colour via SetActorData before attacking the pig.
        proc.stdin.write(b"clear Interop\ngive Interop red_dye 1\n")
        await proc.stdin.drain()
        dye = None
        while not dye:
            for pid, body in packets(await batch(rx)):
                if pid == 0x1f and body.startswith(uint(actor) + struct.pack("<hH", 399, 1)):
                    dye = body[len(uint(actor)):-3]
        sheep = actors[b"minecraft:sheep"]
        use(sheep, 0, dye)
        dyed = False
        while not dyed:
            for pid, body in packets(await batch(rx)):
                if pid == 0x27 and body.startswith(uint(sheep)) and bytes([3, 0, 0, 14]) in body:
                    dyed = True
        pig = actors[b"minecraft:pig"]
        use(pig, 1, bytes(8))
        hurt = moved = pushed = False
        while not (hurt and moved and pushed):
            for pid, body in packets(await batch(rx)):
                if pid == 0x1b and body == uint(pig) + bytes([2, 0, 0]):
                    hurt = True
                if pid == 0x28 and body.startswith(uint(pig)):
                    dx, dy, dz, tick = struct.unpack("<3fB", body[len(uint(pig)):])
                    self.assertFalse(pushed)
                    self.assertGreater(dx, 0.)
                    self.assertGreater(dz, 0.)
                    self.assertAlmostEqual(dy, 0.3, places=5)
                    self.assertEqual(tick, 0)
                    pushed = True
                if pid == 0x12 and body.startswith(uint(pig)):
                    self.assertEqual(len(body), len(uint(pig)) + 16)
                    x, _, z = struct.unpack_from("<3f", body, len(uint(pig)) + 1)
                    moved |= (x - 2.5)**2 + (z - 2.5)**2 >= 1.

    def check_last_death(self, body, actor, died):
        data = BytesIO(body)
        self.assertEqual(read_uint(data), actor)
        self.assertEqual(data.read(4), bytes([4, 0, 7, 7]))
        for _ in range(10):  # FLAGS is a signed VarLong
            if data.read(1)[0] < 128:
                break
        # Signed block position (-3, 6, 5), Overworld, has died.
        expected = bytes([5, 12, 10]) if died else bytes(3)
        self.assertEqual(data.read(), uint(127) + bytes([6, 6]) + expected +
                         uint(128) + bytes([2, 2, 0]) + uint(129) +
                         bytes([0, 0, died]) + bytes(3))

    async def death_and_respawn(self, proc, reliable, rx, actor):
        proc.stdin.write(b"tp Interop -2.25 6.25 5.5\neffect Interop instant_damage 1 2\n")
        await proc.stdin.drain()
        text = blob(b"death.attack.magic") + uint(1) + blob(b"Interop")
        chat = screen = searching = marker = False
        while not (chat and screen and searching and marker):
            for pid, body in packets(await batch(rx)):
                if pid == 0x27:
                    self.check_last_death(body, actor, True)
                    marker = True
                elif pid == 9:
                    self.assertEqual(body, bytes([1, 2, 2]) + text + bytes(4))
                    self.assertFalse(chat)
                    chat = True
                elif pid == 0xbd:
                    self.assertEqual(body, text)
                    self.assertFalse(screen)
                    screen = True
                elif pid == 0x2d:
                    self.assertEqual(body[12:], bytes([0]) + uint(actor))
                    searching = True
        send(reliable, bytes([0x2d]) + bytes(12) + bytes([2]) + uint(actor))
        while True:
            if any(pid == 0x2d and body[12:] == bytes([1]) + uint(actor)
                   for pid, body in packets(await batch(rx))):
                break
        send(reliable, bytes([0x24]) + uint(actor) + uint(7 * 2) + bytes(7))
        respawned = marker = False
        while not (respawned and marker):
            for pid, body in packets(await batch(rx)):
                if pid == 0x27:
                    self.check_last_death(body, actor, True)
                    marker = True
                elif pid == 0x1b and body == uint(actor) + bytes([18, 0, 0]):
                    respawned = True

    async def machines(self, proc, reliable, rx, actor):
        async def receive(pid, prefix):
            while True:
                for code, body in packets(await batch(rx)):
                    if code == pid and body.startswith(prefix):
                        return body

        async def give(name, item):
            proc.stdin.write(f"give Interop {name} 1\n".encode())
            await proc.stdin.drain()
            hand = await receive(0x1f, uint(actor) + struct.pack("<hH", item, 1))
            return hand[len(uint(actor)):-3]

        snowball = await give("snowball", 377)
        use = bytes([0x1e, 0, 0, 2, 0, 2, 1]) + bytes(6) + snowball + bytes(27)
        send(reliable, use)
        shot = BytesIO(await receive(0x0d, b""))
        read_uint(shot)
        read_uint(shot)
        self.assertEqual(shot.read(read_uint(shot)), b"minecraft:snowball")

        def click(y, held, block):
            header = bytes([0x1e, 0, 0, 2, 0, 0, 1, 4, y * 2, 0, 1, 0, 0])
            hit = struct.pack("<6f", 0.5, 5.62, 0.5, 0.5, 1, 0.5)
            send(reliable, header + held + hit + uint(block) + bytes([1, 0]))

        furnace = await give("furnace", 61)
        state = BytesIO(furnace[6:])
        read_uint(state)
        block = read_uint(state)
        click(3, furnace, 17307)
        empty = (await receive(0x32, bytes(4)))[4:]
        click(4, empty, block)
        self.assertEqual((await receive(0x31, bytes([2, 3])))[2:6], bytes(4))
        for i, (name, item, ui) in enumerate([("raw_iron", 516, 25), ("coal", 304, 24)]):
            stack = await give(name, item)
            network_id = read_uint(BytesIO(stack[6:])) >> 1
            action = bytes([1, 1, 1, 12, 0, 0]) + struct.pack("<i", network_id)
            action += bytes([ui, 0, i]) + bytes(4)
            send(reliable, uint(0x93) + bytes([1, 1 + i * 4, 1]) + action + bytes(5))
            self.assertEqual((await receive(0x94, b""))[:3], bytes([1, 0, 1 + i * 4]))
        await receive(0x33, bytes([2, 0]))
        ingot = struct.pack("<hH", 307, 1)
        while ingot not in await receive(0x31, bytes([2, 3])):
            pass
        send(reliable, bytes([0x2f, 2, 2, 0]))
        await receive(0x2f, bytes([2, 2, 0]))

    async def workstations(self, proc, reliable, rx, actor, recipe):
        async def receive(pid, prefix=b""):
            while True:
                for code, body in packets(await batch(rx)):
                    if code == pid and body.startswith(prefix):
                        return body

        async def give(name, item):
            proc.stdin.write(f"give Interop {name} 1\n".encode())
            await proc.stdin.drain()
            hand = await receive(0x1f, uint(actor) + struct.pack("<hH", item, 1))
            return hand[len(uint(actor)):-3]

        def click(x, y, held, block):
            x, z = (x, 0) if isinstance(x, int) else x
            header = bytes([0x1e, 0, 0, 2, 0, 0, 1, x * 2, y * 2, z * 2, 1, 0, 0])
            hit = struct.pack("<6f", 0.5, 5.62, 0.5, 0.5, 1, 0.5)
            send(reliable, header + held + hit + uint(block) + bytes([1, 0]))

        async def place(x, name, item):
            stack = await give(name, item)
            state = BytesIO(stack[6:])
            read_uint(state)
            block = read_uint(state)
            click(x, 3, stack, 17307)
            empty = (await receive(0x32, bytes(4)))[4:]
            self.assertEqual(empty[:4], bytes(4))
            return empty, block

        async def request(seq, *actions):
            send(reliable, uint(0x93) + bytes([1, seq, len(actions)]) + b"".join(actions) + bytes(5))
            response = await receive(0x94)
            self.assertEqual(response[:3], bytes([1, 0, seq]))
            return response

        async def deposit(seq, name, item, ui, index):
            stack = await give(name, item)
            network_id = read_uint(BytesIO(stack[6:])) >> 1
            action = bytes([1, 1, 1, 12, 0, 0]) + struct.pack("<i", network_id)
            await request(seq, action + bytes([ui, 0, index]) + bytes(4))

        empty, block = await place(1, "stonecutter_block", -197)
        click(1, 4, empty, block)
        await receive(0x2e, bytes([2, 29]))
        await deposit(1, "stone", 1, 53, 3)
        craft = bytes([10, 12]) + uint(recipe[0]) + bytes([1])
        consume = bytes([5, 5, 1, 53, 0, 3]) + struct.pack("<i", -1)
        take = bytes([0, 0, 2, 60, 0, 50]) + struct.pack("<i", -1) + bytes([12, 0, 1]) + bytes(4)
        response = await request(5, craft, consume, take)
        self.assertIn(bytes([12, 0, 1, 1, 1, 2, 1]), response)
        send(reliable, bytes([0x2f, 2, 29, 0]))
        await receive(0x2f, bytes([2, 29, 0]))

        await place(2, "chest", 54)
        empty, block = await place(3, "chest", 54)
        click(3, 4, empty, block)
        await receive(0x31, bytes([3, 54]))
        await deposit(9, "diamond", 306, 7, 53)
        send(reliable, bytes([0x2f, 3, 0, 0]))
        await receive(0x2f, bytes([3, 0, 0]))
        click(2, 4, empty, block)
        items = await receive(0x31, bytes([4, 54]))
        self.assertIn(struct.pack("<hH", 306, 1), items)

        send(reliable, bytes([0x2f, 4, 0, 0]))
        await receive(0x2f, bytes([4, 0, 0]))

        empty, block = await place((0, 2), "smithing_table", -202)
        click((0, 2), 4, empty, block)
        await receive(0x2e, bytes([5, 33]))
        payments = []
        for seq, name, item, ui, index in [
                (13, "diamond_pickaxe", 320, 3, 51),
                (17, "netherite_ingot", 624, 4, 52),
                (21, "netherite_upgrade_smithing_template", 696, 61, 53)]:
            await deposit(seq, name, item, ui, index)
            payments.append(bytes([5, 5, 1, ui, 0, index]) + struct.pack("<i", -(seq + 1) // 2))
        upgrade = bytes([10, 12]) + uint(recipe[1]) + bytes([1])
        take = bytes([0, 0, 1, 60, 0, 50]) + struct.pack("<i", -1) + bytes([12, 0, 2]) + bytes(4)
        await request(25, upgrade, *payments, take)
        send(reliable, bytes([0x2f, 5, 33, 0]))
        await receive(0x2f, bytes([5, 33, 0]))

        empty, block = await place((0, 1), "grindstone", -195)
        click((0, 1), 4, empty, block)
        await receive(0x2e, bytes([6, 26]))
        await deposit(29, "diamond_sword", 318, 50, 16)
        await deposit(33, "diamond_sword", 318, 51, 17)
        grind = bytes([14, 16]) + bytes(4) + bytes([1, 0])
        take = bytes([0, 0, 1, 60, 0, 50]) + struct.pack("<i", -1) + bytes([12, 0, 3]) + bytes(4)
        await request(37, grind, take)

    async def storage_windows(self, proc, reliable, rx, actor):
        async def receive(pid, prefix=b""):
            while True:
                for code, body in packets(await batch(rx)):
                    if code == pid and body.startswith(prefix):
                        return body

        async def give(name, item_id):
            proc.stdin.write(f"give Interop {name} 1\n".encode())
            await proc.stdin.drain()
            hand = await receive(0x1f, uint(actor) + struct.pack("<hH", item_id, 1))
            return hand[len(uint(actor)):-3]

        for i, (name, item_id, ui) in enumerate([
                ("chest", 54, 7), ("ender_chest", 130, 7), ("red_shulker_box", -626, 30)]):
            wrapper = await give(name, item_id)
            x = 1 if ui == 30 else 2 + i

            def click(y, held, block):
                header = bytes([0x1e, 0, 0, 2, 0, 0, 1, x * 2, y * 2, 0, 1, 0, 0])
                hit = struct.pack("<6f", 0.5, 5.62, 0.5, 0.5, 1, 0.5)
                send(reliable, header + held + hit + uint(block) + bytes([1, 0]))

            state = BytesIO(wrapper[6:])
            read_uint(state)  # stack network ID
            block = read_uint(state)
            self.assertGreater(block, 0)
            click(3, wrapper, 17307)
            empty = (await receive(0x32, bytes(4)))[4:]
            self.assertEqual(empty[:4], bytes(4))
            for attempt in range(2):
                click(4, empty, block)
                window = 2 + i * 2 + attempt
                contents = await receive(0x31, bytes([window, 27]))
                if not attempt:
                    self.assertEqual(contents[2:6], bytes(4))
                    diamond = await give("diamond", 306)
                    stack_id = read_uint(BytesIO(diamond[6:])) >> 1
                    action = bytes([1, 1, 1, 12, 0, 0]) + struct.pack("<i", stack_id)
                    action += bytes([ui, 0, 0]) + bytes(4)
                    send(reliable, uint(0x93) + bytes([1, 1 + i * 4, 1]) + action + bytes(5))
                    response = await receive(0x94)
                    self.assertEqual(response[:3], bytes([1, 0, 1 + i * 4]))
                else:
                    self.assertEqual(contents[2:6], struct.pack("<hH", 306, 1))
                send(reliable, bytes([0x2f, window, 0, 0]))
                self.assertEqual(await receive(0x2f), bytes([window, 0, 0]))

            if ui == 30:
                # Break the filled box in Creative, pick it up, then place it once.
                proc.stdin.write(b"gamemode creative Interop\n")
                await proc.stdin.drain()
                await receive(0x3e, bytes([2]))
                pose = struct.pack("<8f", 0, 0, 0.5, 5.62, 0.5, 0, 0, 0)
                actions = bytes([1, 1, 52, x * 2, 8, 0, 2])
                send(reliable, uint(0x90) + pose + bytes(27) + actions + bytes(30))
                await receive(0x15, bytes([x * 2, 8, 0]) + uint(19888))
                # Stand at the drop origin so random item motion cannot carry
                # the box out of reach. Step back before placing it again.
                pickup = struct.pack("<8f", 0, 0, x + 0.5, 5.62, 0.5, 0, 0, 0)
                send(reliable, uint(0x90) + pickup + bytes(58))
                hand = await receive(0x1f, uint(actor) + struct.pack("<hH", item_id, 1))
                packed = hand[len(uint(actor)):-3]
                self.assertIn(b"Items\x0a\x01\0\0\0", packed)
                self.assertIn(b"minecraft:diamond", packed)
                send(reliable, uint(0x90) + pose + bytes(58))
                click(3, packed, 17307)
                self.assertEqual((await receive(0x32, bytes(4)))[4:8], bytes(4))
                click(4, empty, block)
                contents = await receive(0x31, bytes([window + 1, 27]))
                self.assertEqual(contents[2:6], struct.pack("<hH", 306, 1))
                send(reliable, bytes([0x2f, window + 1, 0, 0]))
                await receive(0x2f)

                # A Survival harvest replaces the ordinary pickaxe drop with
                # one packed box. Wait for the server to finish mining.
                proc.stdin.write(b"gamemode survival Interop\n")
                await proc.stdin.drain()
                await receive(0x3e, bytes([0]))
                await give("diamond_pickaxe", 320)
                start = bytes([1, 1, 0, x * 2, 8, 0, 2])
                send(reliable, uint(0x90) + pose + bytes(27) + start + bytes(30))
                await receive(0x19, uint(3601 * 2) + struct.pack("<3f", x, 4, 0))
                send(reliable, uint(0x90) + pose + bytes(27) + actions + bytes(30))
                dropped = BytesIO(await receive(0x0f))
                read_uint(dropped)
                read_uint(dropped)
                self.assertEqual(dropped.read(4), struct.pack("<hH", item_id, 1))
                self.assertIn(b"minecraft:diamond", dropped.read())

    async def drink_potion(self, proc, reliable, rx, actor):
        proc.stdin.write(b"give Interop strong_swiftness_potion\n")
        await proc.stdin.drain()
        potion = uint(actor) + struct.pack("<hH", 430, 1)
        bottle = uint(actor) + struct.pack("<hH", 431, 1) + uint(0)
        wrapper = None
        while wrapper is None:
            for pid, body in packets(await batch(rx)):
                if pid == 0x1f and body.startswith(potion):
                    self.assertEqual(body[len(potion)], 16)
                    wrapper = body[len(uint(actor)):-3]

        use = bytes([0x1e, 0, 0, 2, 0, 2, 1]) + bytes(6) + wrapper + bytes(27)
        send(reliable, use)
        sips = 0
        speed = empty = sound = False
        while not (speed and empty and sound):
            for pid, body in packets(await batch(rx)):
                if pid == 0x1b and body.startswith(uint(actor) + bytes([57])):
                    self.assertEqual(body, uint(actor) + bytes([57]) + uint(((430 << 16) | 16) * 2) + bytes(1))
                    sips += 1
                    if sips == 8:
                        send(reliable, use)
                elif pid == 0x1c and body.startswith(uint(actor) + bytes([1, 2, 2, 1])):
                    speed = True  # Add Speed II with visible particles.
                elif pid == 0x1f and body.startswith(bottle):
                    empty = True
                elif pid == 0x7b and body.startswith(blob(b"bottle.empty")):
                    sound = True
        self.assertGreaterEqual(sips, 8)

    async def drink_milk(self, proc, reliable, rx):
        proc.stdin.write(b"effect Interop speed infinite\ngive Interop milk_bucket 1\n")
        await proc.stdin.drain()
        added = False
        wrapper = None
        while not added or wrapper is None:
            for pid, body in packets(await batch(rx)):
                if pid == 0x1c and body.startswith(bytes([1, 1, 2])):
                    added = True
                if pid == 0x1f and body.startswith(b"\x01" + struct.pack("<hH", 364, 1)):
                    wrapper = body[1:-3]

        # UseItemTransactionData::ACTION_CLICK_AIR with the received hand.
        use = bytes([0x1e, 0, 0, 2, 0, 2, 1]) + bytes(6) + wrapper + bytes(27)
        send(reliable, use)
        bites = 0
        cleared = bucket = False
        while not (cleared and bucket):
            for pid, body in packets(await batch(rx)):
                if pid == 0x1b and body.startswith(bytes([1, 57])):
                    self.assertEqual(body, bytes([1, 57]) + uint(364 << 17) + bytes(1))
                    bites += 1
                    if bites == 8:
                        send(reliable, use)
                elif pid == 0x1c and body.startswith(bytes([1, 3, 2])):
                    cleared = True
                elif pid == 0x1f and body.startswith(b"\x01" + struct.pack("<hH", 363, 1)):
                    bucket = True
                elif pid == 0x7b:
                    self.assertFalse(body.startswith(blob(b"burp")))
        self.assertGreaterEqual(bites, 8)

    async def protected_break(self, reliable, rx):
        for x, protected in [(3, True), (5, False)]:
            send(reliable, bytes([0x24, 1, 52, x * 2, 6, 0, 0, 0, 0, 2]))
            updated = feedback = False
            while not (updated and feedback):
                for pid, body in packets(await batch(rx)):
                    if pid == 0x15:
                        block = 17307 if protected else 19888
                        self.assertEqual(body, bytes([x * 2, 6, 0]) + uint(block) + bytes([3, 0]))
                        updated = True
                    elif pid == 9:
                        self.assertTrue(protected)
                        self.assertEqual(body, bytes(3) + blob(b"Protected area") + bytes(3))
                        feedback = True
                    elif pid == 0x19 and body.startswith(uint(2001 * 2)):
                        self.assertFalse(protected)
                        feedback = True

    async def forms_plugin(self, reliable, rx):
        async def next_event(expected):
            while True:
                for pid, body in packets(await batch(rx)):
                    if pid in (9, 0x64):
                        self.assertEqual(pid, expected)
                        return body

        chat = bytes([9, 0, 1, 1]) + blob(b"OtherName") + blob(b"!menu") + bytes(3)
        for form_id, reply, expected in [(0, bytes([1]) + blob(b"true") + bytes(1), b"Interop"),
                                          (1, bytes([0, 1, 0]), b"Closed")]:
            send(reliable, chat)
            stream = BytesIO(await next_event(0x64))
            self.assertEqual(read_uint(stream), form_id)
            menu = json.loads(stream.read(read_uint(stream)))
            self.assertEqual(stream.read(), b"")
            self.assertEqual(menu["type"], "modal")
            self.assertEqual(menu["content"], "Show your name?")
            response = bytes([0x65, form_id]) + reply
            send(reliable, response)
            self.assertEqual(await next_event(9), bytes(3) + blob(expected) + bytes(3))
            if form_id == 0:
                send(reliable, response)  # replay must not invoke the callback

    async def live_skin(self, reliable, rx, listing):
        # An incompressible 128x128 skin spans multiple messages in both directions.
        pixels = os.urandom(128 * 128 * 4)
        patch = compact({"geometry": {"default": "geometry.humanoid.custom"}})
        skin = blob(b"Changed") + blob(patch) + struct.pack("<II", 128, 128) + blob(pixels)
        skin += bytes(10) + blob(b"{}") + bytes(3) + blob(b"client-full-id")
        skin += bytes([1]) + bytes(11) + blob(b"client-trust") + blob(b"client-hash")
        send(reliable, bytes([0x5d]) + bytes(16) + skin + blob(b"new") + blob(b"old"))
        while True:
            for pid, body in packets(await batch(rx)):
                if pid == 0x5d:
                    stream = BytesIO(body)
                    self.assertEqual(stream.read(16), listing[3:19])
                    self.assertEqual(stream.read(read_uint(stream)), b"Changed")
                    self.assertEqual(stream.read(read_uint(stream)), patch)
                    self.assertEqual(struct.unpack("<II", stream.read(8)), (128, 128))
                    self.assertEqual(stream.read(read_uint(stream)), pixels)
                    tail = stream.read()
                    self.assertNotIn(b"client-", tail)
                    self.assertTrue(tail.endswith(blob(b"true") + bytes(3)))
                    return

    async def sneaking_reach(self, reliable, rx):
        # Dirt at (13,2,0) is just beyond 13 blocks when standing, but reachable
        # at the same network position after lowering the eyes by 0.31.
        pose = struct.pack("<8f", 0, 0, 0.85, 5.62, 0.5, 0, 0, 0)
        pick = bytes([0x22, 26, 4, 0, 0, 0])
        send(reliable, uint(0x90) + pose + bytes(58))
        send(reliable, pick)
        send(reliable, uint(0x90) + pose + bytes([1, 54]) + bytes(57))
        while True:
            response = packets(await batch(rx))
            self.assertFalse(any(pid == 0x32 for pid, _ in response))
            if any(pid == 0x27 and body[5] & 4 for pid, body in response):
                break
        send(reliable, pick)
        while True:
            for pid, body in packets(await batch(rx)):
                if pid == 0x32:
                    self.assertEqual(body[:4], bytes([0, 1, 0, 0]))
                    stream = BytesIO(body[8:])
                    self.assertEqual(read_uint(stream), 0)
                    self.assertEqual(stream.read(1), bytes([1]))
                    self.assertGreater(read_uint(stream), 0)
                    self.assertEqual(read_uint(stream), 15657)
                    return

    async def pick_and_place(self, reliable, rx):
        # Pick grass at (3,3,0). The server selects its first empty slot.
        send(reliable, bytes([0x22, 6, 6, 0, 0, 8]))
        while True:
            slots = [body for pid, body in packets(await batch(rx)) if pid == 0x32]
            if slots:
                self.assertEqual(slots[0][:4], bytes(4))
                wrapper = slots[0][4:]
                stream = BytesIO(wrapper)
                self.assertEqual(struct.unpack("<hH", stream.read(4))[1], 1)
                self.assertEqual(read_uint(stream), 0)
                self.assertEqual(stream.read(1), bytes([1]))
                self.assertGreater(read_uint(stream), 0)
                self.assertEqual(read_uint(stream), 17307)
                break
        # Place with the returned stack, using the authoritative selected slot.
        header = bytes([0x1e, 0, 0, 2, 0, 0, 1, 6, 6, 0, 1, 0, 0])
        click = struct.pack("<6f", 0.5, 5.62, 0.5, 0.5, 1, 0.5)
        send(reliable, header + wrapper + click + uint(17307) + bytes([1, 0]))
        updated = sounded = False
        while not (updated and sounded):
            for pid, body in packets(await batch(rx)):
                if pid == 0x15:
                    self.assertFalse(updated)
                    self.assertEqual(body, bytes([6, 8, 0]) + uint(17307) + bytes([3, 0]))
                    updated = True
                elif pid == 0x7b:
                    self.assertFalse(sounded)
                    self.assertEqual(body, blob(b"place") + struct.pack("<3f", 3, 4, 0) +
                                     uint(17307 * 2) + blob(b":") + bytes(2) + struct.pack("<qB", -1, 0))
                    sounded = True

    async def creative_flight(self, reliable, rx, actor):
        pose = struct.pack("<8f", 0, 0, 0.5, 5.62, 0.5, 0, 0, 0)
        for flag, flying in [(42, True), (43, False)]:
            send(reliable, uint(0x90) + pose + bytes([1, flag * 2]) + bytes(57))
            while True:
                abilities = [body for pid, body in packets(await batch(rx)) if pid == 0xbb]
                if abilities:
                    owner, _, _, layers, base, defined, enabled = struct.unpack_from(
                        "<qBBBHII", abilities[0])
                    self.assertEqual((owner, layers, base), (actor, 1, 1))
                    self.assertTrue(defined & 1 << 9)
                    self.assertTrue(enabled & 1 << 10)
                    self.assertEqual(bool(enabled & 1 << 9), flying)
                    break

    async def movement(self, reliable, rx, actor):
        pose = struct.pack("<8f", 0, 0, 0.5, 5.62, 0.5, 0, 0, 0)
        for flags, expected in [([25], 8), ([26, 27, 8], 2), ([28], 0)]:
            actions = uint(len(flags)) + b"".join(uint(i * 2) for i in flags)
            send(reliable, uint(0x90) + pose + actions + bytes(57))
            while True:
                metadata = [BytesIO(body) for pid, body in packets(await batch(rx)) if pid == 0x27]
                own = next((stream for stream in metadata if read_uint(stream) == actor), None)
                if own is not None:
                    self.assertEqual(own.read(4), bytes([1, 0, 7, 7]))
                    # Positive signed VarLong. Sneak and sprint fit in its first byte.
                    self.assertEqual((own.read(1)[0] >> 1) & 10, expected)
                    break

    async def survival_mining(self, reliable, rx):
        pose = struct.pack("<8f", 0, 0, 0.5, 5.62, 0.5, 0, 0, 0)

        def actions(*codes):
            body = b"".join(bytes([2 * code, 6, 6, 0, 2]) for code in codes)
            send(reliable, uint(0x90) + pose + bytes(27) + bytes([1, len(codes)]) + body + bytes(30))

        # The fourth hit is tick 16. Submit Bedrock's prediction then, so a
        # fast response can arrive just before the full 18 server ticks.
        pos = struct.pack("<3f", 3, 3, 0)
        hit = blob(b"hit") + pos + uint(17307 * 2) + blob(b":") + bytes(2) + struct.pack("<qB", -1, 0)
        punch = uint(2014 * 2) + pos + uint((17307 | 1 << 24) * 2)
        broken = uint(2001 * 2) + struct.pack("<3f", 3.5, 3.5, 0.5) + uint(17307 * 2)
        air = bytes([6, 6, 0]) + uint(19888) + bytes([3, 0])
        hits = punches = updates = effects = drops = 0
        actions(0)
        while not (updates and effects and drops):
            for pid, body in packets(await batch(rx)):
                if pid == 0x7b:
                    self.assertEqual(body, hit)
                    hits += 1
                    if hits == 4:
                        actions(27, 26, 2)
                elif pid == 0x19 and body.startswith(uint(2014 * 2)):
                    self.assertEqual(body, punch)
                    punches += 1
                elif pid == 0x19 and body.startswith(uint(2001 * 2)):
                    self.assertEqual(body, broken)
                    effects += 1
                elif pid == 0x15:
                    self.assertEqual(body, air)
                    updates += 1
                elif pid == 0x0f:
                    drops += 1
        self.assertEqual((hits, punches, updates, effects, drops), (4, 4, 1, 1, 1))

    async def inventory_and_break(self, reliable, rx):
        async def response(first_id):
            while True:
                reply = packets(await batch(rx))
                if reply[0][0] == first_id:
                    return reply

        # Open the actor's own inventory, close it, then open a fresh window.
        for window in (2, 3):
            send(reliable, bytes([0x21, 6, 1, 0]))
            self.assertEqual(await response(0x2e), [(0x2e, bytes([window, 255, 0, 0, 0, 2]))])
            send(reliable, bytes([0x2f, window, 255, 0]))
            self.assertEqual(await response(0x2f), [(0x2f, bytes([window, 255, 0]))])

        # Creative PlayerAuthInput predicting a grass break at (3, 3, 0).
        pose = struct.pack("<8f", 0, 0, 0.5, 5.62, 0.5, 0, 0, 0)
        actions = bytes([1, 1, 52, 6, 6, 0, 2])
        send(reliable, uint(0x90) + pose + bytes(27) + actions + bytes(30))
        update = bytes([6, 6, 0]) + uint(19888) + bytes([3, 0])
        effect = uint(2001 * 2) + struct.pack("<3f", 3.5, 3.5, 0.5) + uint(17307 * 2)
        self.assertEqual(await response(0x15), [(0x15, update), (0x19, effect)])
        # A repeated break only corrects the block. No second sound or debris.
        send(reliable, bytes([0x24, 1, 52, 6, 6, 0, 0, 0, 0, 2]))
        self.assertEqual(await response(0x15), [(0x15, update)])

    async def craft_oak(self, proc, reliable, rx, recipe):
        proc.stdin.write(b"clear Interop\ngive Interop oak_log 1\n")
        await proc.stdin.drain()
        stack_id = 0
        while not stack_id:
            for pid, body in packets(await batch(rx)):
                if pid == 0x31 and body.startswith(b"\0\x24" + struct.pack("<hH", 17, 1)):
                    stream = BytesIO(body[6:])
                    self.assertEqual(read_uint(stream), 0)
                    self.assertEqual(stream.read(1), b"\x01")
                    stack_id = read_uint(stream) >> 1
        # Recipe book, consume the log in slot zero, move the result to slot one.
        craft = bytes([11, 13]) + uint(recipe) + bytes([1, 0])
        consume = bytes([5, 5, 1, 12, 0, 0]) + struct.pack("<i", stack_id)
        take = bytes([0, 0, 4, 60, 0, 50]) + struct.pack("<i", -1) + bytes([12, 0, 1]) + bytes(4)
        send(reliable, uint(0x93) + bytes([1, 1, 3]) + craft + consume + take + bytes(5))
        while True:
            for pid, body in packets(await batch(rx)):
                if pid != 0x94:
                    continue
                self.assertEqual(body[:8], bytes([1, 0, 1, 1, 1, 12, 0, 2]))
                stream = BytesIO(body[8:])
                for slot, count in [(0, 0), (1, 4)]:
                    self.assertEqual(stream.read(4), bytes([slot, slot, count, 1]))
                    self.assertEqual(read_uint(stream) > 0, count > 0)
                    self.assertEqual(stream.read(4), bytes([0, 1, 0, 0]))
                self.assertEqual(stream.read(), b"")
                return


if __name__ == "__main__":
    unittest.main()
