// Standalone compatibility tests. Only temporary keys and loopback listeners.
import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { createHash, randomBytes, randomUUID } from "node:crypto";
import { createSocket } from "node:dgram";
import { once } from "node:events";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { connect, createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { setTimeout as wait } from "node:timers/promises";
import { connect as secure, createSecureContext, TLSSocket } from "node:tls";
import { promisify } from "node:util";

const run = promisify(execFile);
const bin = resolve(process.env.RELAY_BIN || "target/debug/tarobird-relay");
const host = "127.0.0.1";
async function poll(read, max = 5000) {
  const until = Date.now() + max;
  while (Date.now() < until) {
    try {
      if (await read()) return;
    } catch {}
    await wait(25);
  }
  throw new Error("state did not converge");
}
async function ports() {
  const servers = [createServer(), createServer(), createServer()];
  try {
    for (const s of servers) {
      s.listen(0, host);
      await once(s, "listening");
    }
    return servers.map((s) => s.address().port);
  } finally {
    for (const s of servers) s.close();
  }
}
async function fixture(t, capacity = 8, screen = false) {
  const root = await mkdtemp(join(tmpdir(), "relay-wire-"));
  const config = join(root, "lab/vps/relay.json");
  const sockets = new Set();
  let child;
  t.after(async () => {
    for (const s of sockets) s.destroy();
    if (child && child.exitCode === null && child.signalCode === null) {
      const exit = once(child, "exit");
      child.kill("SIGTERM");
      await exit;
    }
    await rm(root, { recursive: true, force: true });
  });
  await run("sh", [
    "deploy/prepare.sh",
    "relay.test",
    join(root, "lab"),
    ...(screen ? ["--screen-udp", host] : []),
  ]);
  await assert.rejects(run("sh", ["deploy/prepare.sh", "relay.test", join(root, "lab")]));
  const dir = join(root, "lab/host");
  await run(
    "openssl",
    [
      "x509",
      "-req",
      "-in",
      "hub.csr",
      "-signkey",
      "hub.key",
      "-days",
      "1",
      "-copy_extensions",
      "copy",
      "-out",
      "hub.crt",
    ],
    { cwd: dir },
  );
  const [publicPort, tunnelPort, healthPort] = await ports();
  const json = JSON.parse(await readFile(config));
  Object.assign(json, {
    publicHost: host,
    tunnelHost: host,
    publicPort,
    tunnelPort,
    healthPort,
    maxConnections: capacity,
  });
  assert.equal(json.screenUdp?.address, screen ? host : undefined);
  if (screen === "occupied") {
    const busy = createSocket("udp4");
    busy.bind(tunnelPort, host);
    await once(busy, "listening");
    t.after(() => busy.close());
  }
  await writeFile(config, JSON.stringify(json));
  const cli = (flag) => run(bin, ["--config", config, flag], { timeout: 4500 });
  await cli("--check");
  child = spawn(bin, ["--config", config], { stdio: ["ignore", "ignore", "inherit"] });
  const health = async () => (await fetch("http://" + host + ":" + healthPort + "/health")).json();
  const state = async () => (await health()).hosts[0];
  await poll(async () => !(await state()).connected);
  await cli("--health");
  await assert.rejects(cli("--status"));
  const read = (file) => readFile(join(dir, file));
  const tls = {
    host,
    port: tunnelPort,
    servername: "tarobot-tunnel.internal",
    ca: await read("tunnel-ca.pem"),
    cert: await read("tunnel-client.pem"),
    key: await read("tunnel-client.key"),
  };
  const cert = await read("hub.crt");
  const ctx = createSecureContext({ key: await read("hub.key"), cert });
  function track(s) {
    sockets.add(s);
    s.once("close", () => sockets.delete(s));
    s.on("error", () => {});
    return s;
  }
  const tunnel = (type) => track(secure({ ...tls, ALPNProtocols: ["tarocub-relay-" + type] }));
  const device = () =>
    track(secure({ host, port: publicPort, servername: "relay.test", ca: cert }));
  const control = (version) => {
    const socket = tunnel("control-v" + version);
    const lines = createInterface({ input: socket, crlfDelay: Infinity });
    lines.on("error", () => {});
    const iter = lines[Symbol.asyncIterator]();
    return { socket, read: async () => JSON.parse((await iter.next()).value) };
  };
  async function pair(control, version, badFirst = false) {
    const client = device();
    const connected = once(client, "secureConnect");
    let frame = await control.read();
    while (frame.type === "ping") {
      control.socket.write('{"type":"pong"}\n');
      frame = await control.read();
    }
    assert.equal(frame.type, "open");
    assert.equal(frame.source, version === 1 ? undefined : host);
    const { id, token } = frame;
    if (badFirst) {
      const wrong = tunnel("data-v1");
      wrong.end(JSON.stringify({ id, token: randomBytes(32).toString("base64url") }) + "\n");
      await poll(() => wrong.destroyed);
      assert.equal((await state()).pending, 1);
    }
    const data = tunnel("data-v1");
    await once(data, "secureConnect");
    data.write(JSON.stringify({ id, token }) + "\n");
    const local = track(new TLSSocket(data, { isServer: true, secureContext: ctx }));
    await connected;
    if (badFirst) {
      const repeat = tunnel("data-v1");
      repeat.end(JSON.stringify({ id, token }) + "\n");
      await poll(() => repeat.destroyed);
      assert.equal((await state()).active, 1);
    }
    return { client, local, data };
  }
  return {
    control,
    device,
    pair,
    state,
    cli,
    health,
    tunnel,
    publicPort,
    tunnelPort,
    pid: child.pid,
    track,
  };
}

for (const version of [1, 2, 3, 4]) {
  test(
    "control v" + version + " authenticates, validates one-use open and carries opaque TLS",
    { timeout: 18000 },
    async (t) => {
      const f = await fixture(t);
      const ctrl = f.control(version);
      assert.deepEqual(await ctrl.read(), { type: "ready" });
      await f.cli("--status");
      const { client, local } = await f.pair(ctrl, version, true);
      const received = once(client, "data");
      local.write("opaque");
      assert.equal((await received)[0].toString(), "opaque");
      client.end();
      local.end();
      await poll(async () => !(await f.state()).active);
    },
  );
}
function grant() {
  const peer = () => ({
    username: randomBytes(18).toString("base64url"),
    credential: randomBytes(24).toString("base64url"),
  });
  return { type: "screen-udp-allocate", id: randomUUID(), sender: peer(), viewer: peer() };
}
const sendFrame = (ctrl, frame) => ctrl.socket.write(JSON.stringify(frame) + "\n");
async function claim(ctrl, frame, accepted = true) {
  sendFrame(ctrl, frame);
  assert.deepEqual(await ctrl.read(), { type: "screen-udp-reply", id: frame.id, accepted });
}
for (const [version, screen] of [
  [1, true],
  [2, true],
  [3, true],
  [4, true],
  [4, "occupied"],
]) {
  test(
    "screen negotiation v" + version + " with UDP " + (screen === true ? "enabled" : screen),
    { timeout: 12000 },
    async (t) => {
      const f = await fixture(t, 8, screen),
        ctrl = f.control(version);
      assert.deepEqual(await ctrl.read(), { type: "ready" });
      const status = (await f.health()).screenUdp;
      assert.equal(status.listening, screen === true);
      assert.deepEqual(status.hosts, [
        { publicPort: f.publicPort, bytesForwarded: 0, droppedPackets: 0, pairs: 0 },
      ]);
      if (version >= 3 && screen === true) {
        assert.deepEqual(await ctrl.read(), {
          type: "screen-udp-ready",
          address: host,
          port: f.tunnelPort,
        });
        const one = grant();
        await claim(ctrl, one);
        await claim(ctrl, one, false);
        for (let i = 0; i < 3; i++) await claim(ctrl, grant());
        await claim(ctrl, grant(), false);
        sendFrame(ctrl, { type: "screen-udp-release", id: one.id });
        await claim(ctrl, grant());
        assert.equal((await f.health()).screenUdp.hosts[0].pairs, 4);
      }
      const { client, local } = await f.pair(ctrl, version);
      const data = once(client, "data");
      local.write("tcp");
      assert.equal((await data)[0].toString(), "tcp");
    },
  );
}
test(
  "a healthy owner survives takeover, then an unresponsive owner yields",
  { timeout: 16000 },
  async (t) => {
    const f = await fixture(t, 16, true);
    const old = f.control(4);
    await old.read();
    assert.equal((await old.read()).type, "screen-udp-ready");
    assert.equal((await old.read()).type, "pool-ready");
    await claim(old, grant());
    const duplicate = f.tunnel("control-v4");
    assert.deepEqual(await old.read(), { type: "ping" });
    old.socket.write('{"type":"pong"}\n');
    await poll(() => duplicate.destroyed);
    assert.equal((await f.health()).screenUdp.hosts[0].pairs, 1);
    await wait(2050);
    const fresh = f.control(4);
    assert.deepEqual(await old.read(), { type: "ping" });
    assert.deepEqual(await fresh.read(), { type: "ready" });
    await poll(() => old.socket.destroyed);
    assert.equal((await f.health()).screenUdp.hosts[0].pairs, 0);
    await f.cli("--status");
  },
);
test(
  "8 MiB survives control loss and reconnect, old pending requests are retired",
  { timeout: 28000 },
  async (t) => {
    const f = await fixture(t);
    const old = f.control(4);
    await old.read();
    const { client, local } = await f.pair(old, 4);
    const received = createHash("sha256");
    const expected = createHash("sha256");
    let size = 0;
    client.on("data", (chunk) => {
      received.update(chunk);
      size += chunk.length;
    });
    const finished = once(client, "end");
    for (let i = 0; i < 256; i++) {
      if (i === 16) {
        client.pause();
        const pending = f.device();
        assert.equal((await old.read()).type, "open");
        old.socket.destroy();
        await poll(async () => pending.destroyed && !(await f.state()).connected);
        const fresh = f.control(4);
        assert.deepEqual(await fresh.read(), { type: "ready" });
        const state = await f.state();
        assert.equal(state.pending, 0);
        assert.equal(state.active, 1);
        await wait(50);
        client.resume();
      }
      const bytes = randomBytes(32768);
      expected.update(bytes);
      if (!local.write(bytes)) await once(local, "drain");
    }
    local.end();
    await finished;
    assert.equal(size, 8 * 1024 * 1024);
    assert.equal(received.digest("hex"), expected.digest("hex"));
    await poll(async () => !(await f.state()).active);
  },
);
test("a stalled standby is retired together with idle siblings", { timeout: 21000 }, async (t) => {
  const f = await fixture(t, 16);
  const ctrl = f.control(4);
  await ctrl.read();
  assert.deepEqual(await ctrl.read(), { type: "pool-ready", maxIdle: 2 });
  const a = f.tunnel("pool-v1"),
    b = f.tunnel("pool-v1");
  a.resume();
  b.resume();
  await poll(async () => (await f.state()).standby === 2);
  const client = f.device();
  await poll(async () => (await f.state()).active === 1);
  await poll(async () => client.destroyed && !(await f.state()).standby, 12500);
  await f.cli("--status");
});
test("an idle tunnel dial expires without displacing the registered Host", async (t) => {
  const f = await fixture(t);
  const idle = f.track(connect({ host, port: f.tunnelPort }));
  await once(idle, "connect");
  const ctrl = f.control(4);
  assert.equal((await ctrl.read()).type, "ready");
  await poll(() => idle.destroyed, 4000);
  await f.cli("--status");
});

test("slow partial handshakes cannot occupy an entire route", { timeout: 12000 }, async (t) => {
  const f = await fixture(t, 4);
  const ctrl = f.control(2);
  await ctrl.read();
  const idle = Array.from({ length: 4 }, () => f.track(connect(f.publicPort, host)));
  await poll(() => idle.filter((s) => s.destroyed).length === 2);
  const { client, local } = await f.pair(ctrl, 2);
  client.end();
  local.end();
});

if (process.env.RELAY_LOAD === "1")
  test(
    "repeat 1000 independent transfers and sample only the relay",
    { timeout: 120000 },
    async (t) => {
      const f = await fixture(t, 32);
      const ctrl = f.control(4);
      await ctrl.read();
      await ctrl.read();
      const rss = [];
      const sample = async () => {
        const n =
          process.platform === "linux"
            ? (await readFile("/proc/" + f.pid + "/status", "utf8")).match(/^VmRSS:\s+(\d+)/m)[1]
            : (await run("ps", ["-o", "rss=", "-p", String(f.pid)])).stdout.trim();
        assert.ok(Number(n) > 0);
        rss.push(Number(n));
      };
      await sample();
      const bytes = randomBytes(65536);
      for (let batch = 0; batch < 10; batch++) {
        for (let i = 0; i < 100; i++) {
          const { client, local } = await f.pair(ctrl, 4);
          const chunks = [];
          const done = once(client, "end");
          client.on("data", (chunk) => chunks.push(chunk));
          local.end(bytes);
          await done;
          assert.deepEqual(Buffer.concat(chunks), bytes);
        }
        await poll(async () => {
          const s = await f.state();
          return !s.active && !s.pending;
        });
        await sample();
      }
      t.diagnostic("relay RSS (KiB) at start and every 100 transfers: " + rss.join(", "));
    },
  );

// Real timers and real TCP receive windows. Opt in to the minute-long tests.
if (process.env.RELAY_SLOW === "1") {
  test("unsolicited pings cannot keep a one-way control online", { timeout: 61000 }, async (t) => {
    const f = await fixture(t);
    const { socket, read } = f.control(4);
    assert.equal((await read()).type, "ready");
    let probes = 0;
    socket.on("data", (data) => {
      if (data.toString().includes('"ping"')) probes++;
    });
    const timer = setInterval(() => socket.write('{"type":"ping"}\n'), 10000);
    t.after(() => clearInterval(timer));
    await wait(35000);
    assert.equal((await f.state()).connected, true);
    assert.ok(probes > 0);
    await poll(async () => !(await f.state()).connected, 18000);
    await assert.rejects(f.cli("--status"));
  });

  test("a download can pause for a minute and resume intact", { timeout: 100000 }, async (t) => {
    const f = await fixture(t);
    const ctrl = f.control(4);
    await ctrl.read();
    const { client, local } = await f.pair(ctrl, 4);
    ctrl.socket.on("data", (data) => {
      if (data.toString().includes('"ping"')) ctrl.socket.write('{"type":"pong"}\n');
    });
    const sent = randomBytes(16 * 1024 * 1024);
    const hash = createHash("sha256");
    client.on("data", (bytes) => hash.update(bytes));
    client.pause();
    const received = once(client, "end").then(
      () => true,
      () => false,
    );
    local.end(sent);
    await wait(60000);
    const state = await f.state();
    assert.ok(state.connected);
    assert.equal(state.active, 1);
    client.resume();
    assert.ok(await received);
    assert.equal(hash.digest("hex"), createHash("sha256").update(sent).digest("hex"));
  });
}
