import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { X509Certificate } from "node:crypto";
import { once } from "node:events";
import { access, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { constants } from "node:fs";
import { request as httpRequest } from "node:http";
import { request as httpsRequest } from "node:https";
import { createRequire } from "node:module";
import { connect, createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { connect as tlsConnect } from "node:tls";
import { fileURLToPath, pathToFileURL } from "node:url";
import { promisify } from "node:util";

const loopback = "127.0.0.1";
const hubName = "hub.test";
const relayName = "relay.test";
const nativeOrigin = "tauri://localhost";
const onDemandAlpn = "tarocub-relay-data-v1";
const standbyAlpn = "tarocub-relay-pool-v1";
const repoRoot = fileURLToPath(new URL("..", import.meta.url));
const relayBin = resolve(process.env.RELAY_BIN || join(repoRoot, "target/debug/tarobird-relay"));
const run = promisify(execFile);

async function loadTaroBird() {
  assert.ok(
    process.env.TAROBIRD_SOURCE,
    "Set TAROBIRD_SOURCE to a TaroBird checkout with its dependencies installed",
  );
  const source = resolve(process.env.TAROBIRD_SOURCE);
  const require = createRequire(join(source, "package.json"));
  const { tsImport } = await import(pathToFileURL(require.resolve("tsx/esm/api")));
  const load = (file) => tsImport(pathToFileURL(join(source, "src", file)).href, import.meta.url);
  const [{ RelayTunnel }, { HubServer }] = await Promise.all([
    load("relay/tunnel.ts"),
    load("hub/server.ts"),
  ]);
  return { RelayTunnel, HubServer };
}

async function certificates(root) {
  const openssl = (...args) => run("openssl", args, { cwd: root, timeout: 8000 });
  async function createCa(name) {
    await openssl(
      "req",
      "-x509",
      "-newkey",
      "rsa:2048",
      "-nodes",
      "-days",
      "1",
      "-subj",
      "/CN=" + name,
      "-keyout",
      name + ".key",
      "-out",
      name + ".pem",
      "-addext",
      "basicConstraints=critical,CA:TRUE",
    );
    return {
      name,
      path: join(root, name + ".pem"),
      pem: await readFile(join(root, name + ".pem")),
    };
  }
  async function leaf(name, usage, ca, altNames) {
    await openssl(
      "req",
      "-newkey",
      "rsa:2048",
      "-nodes",
      "-subj",
      "/CN=" + name,
      "-keyout",
      name + ".key",
      "-out",
      name + ".csr",
    );
    const extensions = [
      "basicConstraints=critical,CA:FALSE",
      "keyUsage=critical,digitalSignature",
      "extendedKeyUsage=" + usage,
    ];
    if (altNames) extensions.push("subjectAltName=" + altNames);
    await writeFile(join(root, name + ".ext"), extensions.join("\n") + "\n");
    await openssl(
      "x509",
      "-req",
      "-in",
      name + ".csr",
      "-CA",
      ca.name + ".pem",
      "-CAkey",
      ca.name + ".key",
      "-CAcreateserial",
      "-days",
      "1",
      "-out",
      name + ".pem",
      "-extfile",
      name + ".ext",
    );
    const files = { ca: ca.path, cert: join(root, name + ".pem"), key: join(root, name + ".key") };
    const pair = { cert: await readFile(files.cert), key: await readFile(files.key) };
    return { files, pair, fingerprint: new X509Certificate(pair.cert).fingerprint256 };
  }
  const hubCa = await createCa("fixture-hub-ca");
  const relayCa = await createCa("fixture-relay-ca");
  const relay = await leaf("fixture-relay", "serverAuth", relayCa, "DNS:" + relayName);
  const hubs = [];
  const hosts = [];
  for (const name of ["first", "second"]) {
    hubs.push(await leaf("hub-" + name, "serverAuth", hubCa, "DNS:" + hubName + ",IP:" + loopback));
    hosts.push(await leaf("host-" + name, "clientAuth", relayCa));
  }
  const unregistered = await leaf("unregistered-host", "clientAuth", relayCa);
  return { hubCa, relayCa, relay, hubs, hosts, unregistered };
}

async function listen(server) {
  server.listen(0, loopback);
  await once(server, "listening");
  return server.address().port;
}

function closeServer(server) {
  return new Promise((resolveClose, reject) =>
    server.close((error) => {
      if (error) reject(error);
      else resolveClose();
    }),
  );
}

async function reservePorts(count) {
  const listeners = Array.from({ length: count }, () => createServer());
  try {
    return await Promise.all(listeners.map(listen));
  } finally {
    await Promise.all(listeners.filter((server) => server.listening).map(closeServer));
  }
}

async function openTap(targetPort, dialDelay = 0) {
  const sockets = new Set();
  const fromClient = [];
  const fromTarget = [];
  const server = createServer((downstream) => {
    const upstream = connect(targetPort, loopback);
    for (const socket of [downstream, upstream]) {
      const peer = socket === downstream ? upstream : downstream;
      sockets.add(socket);
      socket.on("error", () => peer.destroy());
      socket.once("close", () => {
        sockets.delete(socket);
        peer.destroy();
      });
    }
    downstream.on("data", (bytes) => fromClient.push(bytes));
    upstream.on("data", (bytes) => fromTarget.push(bytes));
    if (dialDelay) {
      downstream.pause();
      const timer = setTimeout(() => downstream.pipe(upstream).pipe(downstream), dialDelay);
      downstream.once("close", () => clearTimeout(timer));
    } else {
      downstream.pipe(upstream).pipe(downstream);
    }
  });
  const port = await listen(server);
  return {
    port,
    sockets,
    fromClient,
    fromTarget,
    async close() {
      for (const socket of sockets) socket.destroy();
      await closeServer(server);
    },
  };
}

function request(send, port, path, options = {}) {
  return new Promise((resolveRequest, reject) => {
    const req = send(
      {
        hostname: loopback,
        port,
        path,
        agent: false,
        signal: AbortSignal.timeout(3500),
        ...options,
      },
      (res) => {
        const certificate = res.socket.getPeerCertificate?.();
        const chunks = [];
        res.on("data", (bytes) => chunks.push(bytes));
        res.on("error", reject);
        res.on("end", () =>
          resolveRequest({
            status: res.statusCode,
            bytes: Buffer.concat(chunks),
            fingerprint: certificate?.fingerprint256,
          }),
        );
      },
    );
    req.on("error", reject);
    req.end();
  });
}

async function waitFor(description, check, ms = 5000) {
  const deadline = performance.now() + ms;
  for (;;) {
    try {
      const result = await check();
      if (result) return result;
    } catch (error) {
      if (performance.now() >= deadline)
        throw new Error("Timed out waiting for " + description, { cause: error });
    }
    if (performance.now() >= deadline) throw new Error("Timed out waiting for " + description);
    await delay(25);
  }
}

function startRelay(configPath) {
  const child = spawn(relayBin, ["--config", configPath], { stdio: ["ignore", "pipe", "pipe"] });
  let output = "";
  for (const stream of [child.stdout, child.stderr]) {
    stream.setEncoding("utf8");
    stream.on("data", (chunk) => {
      output = (output + chunk).slice(-8192);
    });
  }
  let result;
  const exited = new Promise((resolveExit) => {
    const finished = (value) => {
      result = value;
      resolveExit(value);
    };
    child.once("error", (error) => finished({ error }));
    child.once("close", (code, signal) => finished({ code, signal }));
  });
  return {
    get result() {
      return result;
    },
    get output() {
      return output;
    },
    async stop() {
      if (!result) child.kill("SIGTERM");
      const graceful = await Promise.race([exited, delay(3000, null, { ref: false })]);
      if (graceful) return graceful;
      child.kill("SIGKILL");
      await exited;
      throw new Error("Relay did not exit within three seconds of SIGTERM");
    },
  };
}

async function confirmUnregisteredHostRejected(tunnelPort, pki) {
  await new Promise((resolveClose, reject) => {
    const socket = tlsConnect({
      host: loopback,
      port: tunnelPort,
      servername: relayName,
      ca: pki.relayCa.pem,
      ...pki.unregistered.pair,
      ALPNProtocols: ["tarocub-relay-control-v4"],
      minVersion: "TLSv1.3",
    });
    const timeout = setTimeout(() => {
      socket.destroy();
      reject(new Error("Relay kept an unregistered host tunnel open"));
    }, 3500);
    let established = false;
    socket.once("secureConnect", () => {
      established = socket.authorized && socket.alpnProtocol === "tarocub-relay-control-v4";
    });
    socket.on("error", (error) => {
      if (!established) reject(error);
    });
    socket.on("data", () => {
      socket.destroy();
      reject(new Error("Unregistered host received control channel data"));
    });
    socket.once("close", () => {
      clearTimeout(timeout);
      if (!established) reject(new Error("Relay unavailable before host registration check"));
      else resolveClose();
    });
  });
}

async function healthy(port) {
  const response = await request(httpRequest, port, "/health");
  assert.equal(response.status, 200);
  const snapshot = JSON.parse(response.bytes);
  assert.equal(snapshot.service, "tarocub-relay");
  assert.ok(Array.isArray(snapshot.hosts));
  return snapshot;
}

async function checkRoundTrip(port, servername, pki, hub, index) {
  const response = await request(httpsRequest, port, "/health", {
    servername,
    ca: pki.hubCa.pem,
    headers: { Origin: nativeOrigin },
  });
  assert.equal(response.status, 200);
  assert.equal(response.fingerprint, pki.hubs[index].fingerprint);
  const health = JSON.parse(response.bytes);
  assert.equal(health.ok, true);
  assert.equal(health.publicKey, hub.auth.publicKey);
}

function deviceOptions(pki, servername) {
  return { servername, ca: pki.hubCa.pem };
}

async function exercise(
  { capacity, standby, publicName, deviceName, burst = false, screen = false },
  t,
) {
  await access(relayBin, constants.X_OK);
  const root = await mkdtemp(join(tmpdir(), "tarobird-relay-interop-"));
  const hubs = [];
  const taps = [];
  const tunnels = [];
  const sources = [[], []];
  const warnings = [[], []];
  let relay;
  let tunnelTap;
  t.after(async () => {
    try {
      for (const tunnel of tunnels) tunnel.stop();
      const results = await Promise.allSettled([
        ...taps.map((tap) => tap.close()),
        tunnelTap?.close(),
        ...hubs.map((hub) => hub.close()),
        relay?.stop(),
      ]);
      const failures = results.filter((result) => result.status === "rejected");
      if (failures.length)
        throw new AggregateError(
          failures.map((result) => result.reason),
          "Fixture cleanup failed",
        );
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });
  const pki = await certificates(root);
  const { RelayTunnel, HubServer } = await loadTaroBird();
  const [publicPort, secondaryPort, tunnelPort, healthPort] = await reservePorts(4);
  const publicPorts = [publicPort, secondaryPort];
  const configPath = join(root, "relay.json");
  await writeFile(
    configPath,
    JSON.stringify({
      publicHost: loopback,
      publicPort,
      tunnelHost: loopback,
      tunnelPort,
      healthPort,
      serverName: publicName,
      maxConnections: capacity,
      clientFingerprint256: pki.hosts[0].fingerprint,
      additionalHosts: [
        { publicPort: secondaryPort, clientFingerprint256: pki.hosts[1].fingerprint },
      ],
      tls: pki.relay.files,
      ...(screen
        ? {
            screenUdp: {
              address: loopback,
              hosts: screen === "both" ? undefined : [pki.hosts[0].fingerprint.toLowerCase()],
            },
          }
        : {}),
    }),
    { mode: 0o600 },
  );

  tunnelTap = await openTap(tunnelPort, burst ? 115 : 0);
  for (const index of [0, 1]) {
    const hub = await HubServer.start({
      host: loopback,
      port: 0,
      stateDir: join(root, "hub-state-" + index),
      tls: pki.hubs[index].pair,
    });
    hubs.push(hub);
    const tap = await openTap(Number(new URL(hub.url).port));
    taps.push(tap);
    tunnels.push(
      new RelayTunnel({
        host: loopback,
        port: screen ? tunnelPort : tunnelTap.port,
        servername: relayName,
        tls: { ca: pki.relayCa.pem, ...pki.hosts[index].pair },
        targetHost: loopback,
        targetPort: tap.port,
        onSource: (_socket, source) => sources[index].push(source),
        onWarning: (warning) => warnings[index].push(warning),
      }),
    );
  }
  assert.notEqual(hubs[0].auth.publicKey, hubs[1].auth.publicKey);

  async function start() {
    relay = startRelay(configPath);
    await waitFor("relay health endpoint", async () => {
      assert.equal(relay.result, undefined, relay.output);
      return healthy(healthPort);
    });
  }

  async function settled(connected = [true, true]) {
    return waitFor("expected relay host state and idle capacity", async () => {
      const snapshot = await healthy(healthPort);
      assert.deepEqual(
        snapshot.hosts.map((host) => host.publicPort),
        publicPorts,
      );
      assert.equal(snapshot.connected, connected[0]);
      assert.equal(snapshot.pending, 0);
      for (const [index, host] of snapshot.hosts.entries()) {
        assert.equal(host.connected, connected[index]);
        assert.equal(host.active, 0);
        assert.equal(host.pending, 0);
        assert.equal(host.standby, connected[index] ? standby : 0);
        assert.equal(tunnels[index].online, connected[index]);
        assert.equal(tunnels[index].standbyCount, connected[index] ? standby : 0);
        assert.equal(taps[index].sockets.size, 0);
      }
      return snapshot;
    });
  }

  async function route(index) {
    return checkRoundTrip(publicPorts[index], deviceName, pki, hubs[index], index);
  }

  try {
    await start();
    await settled([false, false]);
    await confirmUnregisteredHostRejected(tunnelPort, pki);
    for (const tunnel of tunnels) tunnel.start();
    const baseline = await settled();
    if (screen) {
      assert.equal(baseline.screenUdp.listening, true);
      const source = resolve(process.env.TAROBIRD_SOURCE);
      const require = createRequire(join(source, "package.json"));
      const { tsImport } = await import(pathToFileURL(require.resolve("tsx/esm/api")));
      const load = (file) =>
        tsImport(pathToFileURL(join(source, "src/relay", file)).href, import.meta.url);
      const { probeScreenUdp } = await load("screen-udp-probe.ts");
      assert.equal(await probeScreenUdp(loopback, tunnelPort), true);
      await waitFor("host UDP endpoint", () => tunnels[0].screenUdpEndpoint);
      const stats = async () => (await healthy(healthPort)).screenUdp.hosts;
      const { checkWire, checkMedia } = await import("./fixtures/screen.mjs");
      const stun = await load("screen-stun.ts");
      if (screen === "both") {
        await waitFor("other endpoint", () => tunnels[1].screenUdpEndpoint);
        const leases = await Promise.all(tunnels.map((t) => t.screenUdpLease()));
        try {
          await Promise.all(leases.map((lease) => checkWire(lease, stun)));
          assert.deepEqual(
            (await stats()).map((x) => x.bytesForwarded),
            [512, 512],
          );
          tunnels[0].stop();
          await settled([false, true]);
          await waitFor(
            "only second Host lease remains",
            async () => (await stats())[0].pairs === 0,
          );
          assert.deepEqual(
            (await stats()).map((x) => x.pairs),
            [0, 1],
          );
          const other = await tunnels[1].screenUdpLease();
          try {
            await checkWire(other, stun);
          } finally {
            other.close();
          }
          assert.deepEqual(
            (await stats()).map((x) => x.bytesForwarded),
            [512, 1024],
          );
          await route(1);
        } finally {
          leases.forEach((lease) => lease.close());
        }
        return;
      }
      assert.equal(tunnels[1].screenUdpEndpoint, undefined);
      assert.equal(await tunnels[1].screenUdpLease(), undefined);
      const lease = await tunnels[0].screenUdpLease();
      assert.ok(lease);
      try {
        assert.deepEqual(
          (await stats()).map((x) => x.pairs),
          [1, 0],
        );
        await checkWire(lease, stun);
        assert.deepEqual(
          (await stats()).map((x) => x.bytesForwarded),
          [512, 0],
        );
        if (process.env.RELAY_BROWSER === "1") {
          const second = await tunnels[0].screenUdpLease();
          assert.ok(second);
          try {
            await checkMedia(second, stats);
          } finally {
            second.close();
          }
        }
      } finally {
        lease.close();
      }
      await waitFor("release", async () => (await stats())[0].pairs === 0);
      await route(0);
      await route(1);
      const pending = await tunnels[0].screenUdpLease();
      assert.ok(pending);
      tunnels[0].stop();
      await settled([false, true]);
      await waitFor("disconnect", async () => (await stats())[0].pairs === 0);
      await route(1);
      return;
    }
    if (burst) {
      // Same client address and same tunnel address. Delay the Host dials
      // to keep more than 32 tunnel handshakes in flight simultaneously.
      for (const spacing of [0, 10]) {
        await Promise.all(
          Array.from({ length: 48 }, async (_, i) => {
            if (spacing) await delay(Math.floor(i / 8) * spacing);
            await route(0);
          }),
        );
        assert.equal((await settled()).connections, baseline.connections);
        await route(1);
        await settled();
      }
      return;
    }

    // The outer ClientHello exposes ALPN. A warm request must use an existing
    // pool connection and refill it, with no new on-demand data connection.
    const firstRequestOffset = tunnelTap.fromClient.length;
    await route(0);
    await settled();
    const newTunnelBytes = Buffer.concat(tunnelTap.fromClient.slice(firstRequestOffset));
    assert.equal(newTunnelBytes.includes(Buffer.from(standbyAlpn)), standby > 0);
    assert.equal(newTunnelBytes.includes(Buffer.from(onDemandAlpn)), standby === 0);

    // Observe cleanup on both ends after more complete sessions than fit at once.
    for (const index of [0, 1]) {
      for (let count = 0; count <= capacity; count++) await route(index);
    }
    await Promise.all(publicPorts.map((_port, index) => route(index)));
    const cleaned = await settled();
    assert.equal(cleaned.connections, baseline.connections);

    // A client can disappear after TLS without sending an HTTP request.
    const abandoned = tlsConnect({
      host: loopback,
      port: publicPort,
      ...deviceOptions(pki, deviceName),
    });
    abandoned.on("error", () => {});
    try {
      await once(abandoned, "secureConnect", { signal: AbortSignal.timeout(3500) });
      await waitFor(
        "an active HTTPS stream",
        async () => (await healthy(healthPort)).hosts[0].active === 1,
      );
    } finally {
      abandoned.destroy();
    }
    assert.equal((await settled()).connections, baseline.connections);

    for (const [index, seen] of sources.entries()) {
      assert.ok(seen.length > 1, "each host should receive actual tunnel traffic");
      assert.ok(
        seen.every((source) => source === loopback),
        "tunnel should pass the actual client address",
      );
      const clientWire = Buffer.concat(taps[index].fromClient);
      const hubWire = Buffer.concat(taps[index].fromTarget);
      assert.equal(clientWire[0], 22, "first client bytes are a TLS handshake record");
      assert.equal(hubWire[0], 22, "first Hub bytes are a TLS handshake record");
      assert.ok(!clientWire.includes(Buffer.from("GET /health")));
      assert.ok(!clientWire.includes(Buffer.from(nativeOrigin)));
      assert.ok(!hubWire.includes(Buffer.from(hubs[index].auth.publicKey)));
    }

    const rejected = (error) => error.name !== "TimeoutError" && error.name !== "AbortError";
    await assert.rejects(
      request(httpsRequest, publicPort, "/health", {
        ...deviceOptions(pki, "unknown.test"),
        // A certificate hostname error would mask an incorrect SNI routing decision.
        checkServerIdentity: () => undefined,
      }),
      rejected,
    );
    if (deviceName)
      await assert.rejects(
        request(httpsRequest, publicPort, "/health", deviceOptions(pki, "")),
        rejected,
      );

    // A stopped Host does not take the other public port offline.
    tunnels[0].stop();
    await settled([false, true]);
    await assert.rejects(
      request(httpsRequest, publicPort, "/health", deviceOptions(pki, deviceName)),
      rejected,
    );
    await route(1);
    tunnels[0].start();
    await settled();
    await route(0);

    // Keep both real Host tunnels running while restarting the same relay ports.
    const stopped = await relay.stop();
    assert.ok(stopped.code === 0 || stopped.signal === "SIGTERM", JSON.stringify(stopped));
    await waitFor("both Host tunnels to observe relay loss", () =>
      tunnels.every((tunnel) => !tunnel.online),
    );
    await start();
    await settled();
    await Promise.all(publicPorts.map((_port, index) => route(index)));
    await settled();
  } catch (error) {
    const details = JSON.stringify({
      warnings,
      relayExit: relay?.result,
      relayOutput: relay?.output,
    });
    throw new Error("TaroBird interoperability failed. " + details, { cause: error });
  }
}

test("current TaroBird over on-demand TLS with DNS SNI", { timeout: 45_000 }, (t) =>
  exercise({ capacity: 8, standby: 0, publicName: hubName, deviceName: hubName }, t),
);

test(
  "current TaroBird over pooled TLS with dedicated IP and native Origin",
  { timeout: 45_000 },
  (t) => exercise({ capacity: 16, standby: 2, publicName: loopback, deviceName: "" }, t),
);

test("one NAT can open a burst while the other Host remains available", { timeout: 30000 }, (t) =>
  exercise({ capacity: 128, standby: 4, publicName: hubName, deviceName: hubName, burst: true }, t),
);

test("screen UDP with real TaroBird Host grants, restricted to one Host", { timeout: 60000 }, (t) =>
  exercise({ capacity: 32, standby: 4, publicName: hubName, deviceName: hubName, screen: true }, t),
);

test("screen UDP isolates concurrent Hosts on the same tunnel port", { timeout: 45000 }, (t) =>
  exercise(
    { capacity: 32, standby: 4, publicName: hubName, deviceName: hubName, screen: "both" },
    t,
  ),
);
