import { expect, test } from "bun:test";
import { parseOffer } from "./hosts";
import { RelayRpc } from "./rpc";
import { connect, createHost, deviceId } from "./transport";

// Opt in with PRAXIS_RELAY_LIVE=1 and VITE_PRAXIS_RELAY_URL. Pipe a pairing
// link (or just its encoded offer) to stdin, keeping the invite out of argv.
test.if(process.env.PRAXIS_RELAY_LIVE === "1")(
  "pair, initialize, list sessions, then reconnect with only the approved device",
  async () => {
    const input = (await Bun.stdin.text()).trim();
    const offer = parseOffer(input.split("#offer=").at(-1)!);
    const host = await createHost(offer);
    console.info("Verify this device fingerprint on the host:", await deviceId(host));
    for (const invite of [offer.invite, undefined]) {
      const controller = new AbortController();
      const close = (error: Error) => controller.abort(error);
      let rpc: RelayRpc;
      try {
        const stream = await connect(host, invite, controller.signal, (json) => rpc.receive(json), close);
        expect(stream.permissions).toContain("read");
        rpc = new RelayRpc(stream.send, stream.permissions, controller.signal, close);
        await rpc.initialize();
        const { sessions } = await rpc.call("sessions/list", { all: true });
        expect(Array.isArray(sessions)).toBe(true);
        console.info(invite ? "Paired" : "Reconnected", sessions.length, "sessions");
      } finally {
        controller.abort();
      }
    }
  },
  360_000,
);
