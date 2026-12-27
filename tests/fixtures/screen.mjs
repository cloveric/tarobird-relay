// Local ephemeral ICE credentials only. The native TaroBird Host grants the
// lease over mTLS. No webcam, desktop, remote services or real devices.
import assert from "node:assert/strict";
import { createHash, randomBytes } from "node:crypto";
import { createSocket } from "node:dgram";
import { createRequire } from "node:module";
import { join } from "node:path";
export async function checkWire(lease, stun) {
  const { STUN, decodeStun, encodeStun, encodeStunAddress } = stun;
  const sender = createSocket("udp4"),
    viewer = createSocket("udp4"),
    other = createSocket("udp4");
  const target = encodeStunAddress(lease);
  const send = (s, b) => s.send(b, lease.port, lease.address);
  function message(s, start, ms = 1800) {
    return new Promise((resolve) => {
      const finish = (bytes) => {
        clearTimeout(timer);
        s.off("message", finish);
        resolve(bytes);
      };
      const timer = setTimeout(finish, ms);
      s.once("message", finish);
      start();
    });
  }
  async function call(s, kind, attrs, key, tx = randomBytes(12)) {
    const bytes = await message(s, () => send(s, encodeStun(kind, tx, attrs, key)));
    assert.ok(bytes, "UDP response " + kind);
    const r = decodeStun(bytes);
    assert.deepEqual(r?.transaction, tx);
    return r;
  }
  async function allocate(s, user, bad = false) {
    const transport = [STUN.transport, Buffer.from([17, 0, 0, 0])];
    const first = await call(s, STUN.allocate, [transport]);
    assert.equal(first.type, 0x0113);
    const realm = first.attributes.get(STUN.realm);
    const key = createHash("md5")
      .update([user.username, realm, bad ? "invalid" : user.credential].join(":"))
      .digest();
    let nonce = first.attributes.get(STUN.nonce);
    const retryTx = randomBytes(12);
    const auth = async (kind, ...attrs) => {
      const reply = await call(
        s,
        kind,
        [
          [STUN.username, Buffer.from(user.username)],
          [STUN.realm, realm],
          [STUN.nonce, nonce],
          ...attrs,
        ],
        key,
        kind === STUN.allocate ? retryTx : undefined,
      );
      if (!bad) assert.ok(reply.authenticated(key));
      return reply;
    };
    if (!bad) {
      nonce = Buffer.from("expired");
      const stale = await auth(STUN.allocate, transport);
      assert.equal(stale.attributes.get(STUN.error)[3], 38);
      nonce = stale.attributes.get(STUN.nonce);
    }
    const result = await auth(STUN.allocate, transport);
    assert.equal(result.type, bad ? 0x113 : 0x103);
    if (!bad) {
      assert.deepEqual(result.attributes.get(STUN.relayed), target);
      const replay = await auth(STUN.allocate, transport);
      assert.deepEqual(replay.attributes.get(STUN.relayed), target);
      const mismatch = await call(
        s,
        STUN.allocate,
        [
          [STUN.username, Buffer.from(user.username)],
          [STUN.realm, realm],
          [STUN.nonce, nonce],
          transport,
        ],
        key,
      );
      assert.equal(mismatch.attributes.get(STUN.error)[3], 37);
      const forbidden = await auth(STUN.permission, [
        STUN.peer,
        encodeStunAddress({ address: "127.0.0.1", port: 1 }),
      ]);
      assert.equal(forbidden.type, 0x118);
      assert.equal(forbidden.attributes.get(STUN.error)[3], 3);
    }
    return auth;
  }
  try {
    await allocate(other, lease.sender, true);
    const left = await allocate(sender, lease.sender),
      right = await allocate(viewer, lease.viewer);
    const peer = [STUN.peer, target],
      payload = randomBytes(256);
    const indicate = () => encodeStun(STUN.send, randomBytes(12), [peer, [STUN.data, payload]]);
    assert.equal((await left(STUN.permission, peer)).type, 0x108);
    assert.equal(await message(viewer, () => send(sender, indicate()), 100), undefined);
    assert.equal((await right(STUN.permission, peer)).type, 0x108);
    assert.equal(await message(viewer, () => send(other, indicate()), 100), undefined);
    const packet = decodeStun(await message(viewer, () => send(sender, indicate())));
    assert.equal(packet.type, STUN.dataIndication);
    assert.deepEqual(packet.attributes.get(STUN.data), payload);
    const channel = Buffer.from([0x40, 2, 0, 0]);
    for (const ask of [left, right]) {
      assert.equal((await ask(STUN.channelBind, peer, [STUN.channel, channel])).type, 0x109);
      assert.equal((await ask(STUN.refresh, [STUN.lifetime, stun.stunNumber(75)])).type, 0x104);
    }
    channel.writeUInt16BE(payload.length, 2);
    const wire = Buffer.concat([channel, payload]);
    assert.deepEqual(await message(sender, () => send(viewer, wire)), wire);

    assert.equal((await left(STUN.refresh, [STUN.lifetime, stun.stunNumber(0)])).type, 0x104);
    assert.equal(await message(viewer, () => send(sender, wire), 100), undefined);
  } finally {
    for (const s of [sender, viewer, other]) s.close();
  }
}

// Two synthetic WebRTC peers. The test fails if the browser silently chooses
// a local candidate on this machine instead of the relay under test.
export async function checkMedia({ address, port, sender, viewer }, stats) {
  const root = process.env.PLAYWRIGHT_ROOT || join(process.env.TAROBIRD_SOURCE, "client");
  const { chromium, webkit } = createRequire(join(root, "package.json"))("playwright");
  const engine = process.env.RELAY_WEBKIT === "1" ? webkit : chromium;
  const browser = await engine.launch();
  try {
    const before = await stats();
    const page = await browser.newPage();
    const receipt = await page.evaluate(
      async ({ address, port, sender, viewer }) => {
        const pc = ({ username, credential }) =>
          new RTCPeerConnection({
            iceTransportPolicy: "relay",
            bundlePolicy: "max-bundle",
            iceServers: [
              { urls: "turn:" + address + ":" + port + "?transport=udp", username, credential },
            ],
          });
        const left = pc(sender),
          right = pc(viewer);
        const canvas = document.createElement("canvas"),
          video = document.createElement("video");
        canvas.width = 640;
        canvas.height = 360;
        const context = canvas.getContext("2d");
        video.muted = true;
        video.autoplay = true;
        video.playsInline = true;
        document.body.append(video);
        const sample = document
          .createElement("canvas")
          .getContext("2d", { willReadFrequently: true });
        let tick = 0;
        const clock = setInterval(() => {
          context.fillStyle = ++tick % 6 < 3 ? "#ef5124" : "#218472";
          context.fillRect(0, 0, 640, 360);
          context.fillStyle = "white";
          context.fillText(String(tick), 50, 50);
        }, 80);
        const stream = canvas.captureStream(12);
        right.ontrack = (e) => {
          video.srcObject = e.streams[0];
        };
        left.addTrack(stream.getVideoTracks()[0], stream);
        const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
        const exchange = async (a, b) => {
          await a.setLocalDescription();
          for (let i = 0; i < 100 && a.iceGatheringState !== "complete"; i++) await sleep(50);
          if (!a.localDescription.sdp.includes(" " + address + " " + port + " typ relay"))
            throw Error("missing relay candidate");
          await b.setRemoteDescription(a.localDescription);
        };
        try {
          await exchange(left, right);
          await exchange(right, left);
          let first,
            colors = new Set();
          for (let i = 0; i < 150; i++) {
            await sleep(100);
            if (video.readyState < 2) continue;
            sample.drawImage(video, 0, 0, 1, 1);
            colors.add(sample.getImageData(0, 0, 1, 1).data[0] > 140);
            const report = await right.getStats();
            const rows = Array.from(report.values());
            const t = rows.find((row) => row.type === "transport");
            const pair = report.get(t?.selectedCandidatePairId);
            const inbound = rows.find((row) => row.type === "inbound-rtp" && row.kind === "video");
            if (!pair || !inbound) continue;
            first ??= inbound;
            if (
              inbound.framesDecoded >= first.framesDecoded + 8 &&
              inbound.bytesReceived > first.bytesReceived &&
              colors.size === 2
            ) {
              return {
                frames: inbound.framesDecoded,
                dtls: t.dtlsState,
                ice: pair.state,
                candidates: [pair.localCandidateId, pair.remoteCandidateId].map((id) => {
                  const c = report.get(id);
                  return [c.candidateType, c.protocol];
                }),
              };
            }
          }
          throw Error(
            "no moving relay video: " + left.connectionState + " / " + right.connectionState,
          );
        } finally {
          clearInterval(clock);
          stream.getTracks().forEach((track) => track.stop());
          left.close();
          right.close();
        }
      },
      { address, port, sender, viewer },
    );
    assert.deepEqual(receipt.candidates, [
      ["relay", "udp"],
      ["relay", "udp"],
    ]);
    assert.equal(receipt.dtls, "connected");
    assert.equal(receipt.ice, "succeeded");
    const after = await stats();
    assert.ok(after[0].bytesForwarded > before[0].bytesForwarded);
    assert.equal(after[1].bytesForwarded, before[1].bytesForwarded);
    console.log(engine.name(), receipt.frames, "decoded frames via UDP relay, changing pixels");
  } finally {
    await browser.close();
  }
}
