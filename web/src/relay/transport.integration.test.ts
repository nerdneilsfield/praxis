import { expect, test } from "bun:test";
import { parseOffer } from "./hosts";
import { WsRpcClient } from "../rpc/client";
import { relaySocket } from "./workspace";
import { createHost, deviceId } from "./transport";

// Opt in with PRAXIS_RELAY_LIVE=1. Pipe a pairing
// link (or just its encoded offer) to stdin, keeping the invite out of argv.
test.if(process.env.PRAXIS_RELAY_LIVE === "1")(
  "pair, initialize, list sessions, then reconnect with only the approved device",
  async () => {
    const input = (await Bun.stdin.text()).trim();
    const offer = parseOffer(input.split("#offer=").at(-1)!);
    const host = await createHost(offer);
    console.info("Verify this device fingerprint on the host:", await deviceId(host));
    for (const invite of [offer.invite, undefined]) {
      const rpc = new WsRpcClient();
      rpc.socketFactory = () => relaySocket(host, invite, console.error);
      try {
        const { sessions } = await rpc.call("sessions/list", { all: true });
        expect(Array.isArray(sessions)).toBe(true);
        console.info(invite ? "Paired" : "Reconnected", sessions.length, "sessions");
      } finally {
        rpc.stop();
      }
    }
  },
  360_000,
);
