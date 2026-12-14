import { appendFileSync } from "node:fs";

const startLog = process.env.START_LOG || process.argv[2];
if (startLog) {
  appendFileSync(startLog, "start\n");
}

function send(message) {
  process.stdout.write(`${JSON.stringify(message)}\n`);
}

for await (const line of console) {
  if (line.trim() === "") continue;
  const message = JSON.parse(line);
  if (message.method === "notifications/cancelled") {
    if (process.argv[3]) {
      appendFileSync(process.argv[3], `${message.params.requestId}\n`);
    }
    continue;
  }
  if (message.id === undefined) continue;
  let result;
  if (message.method === "initialize") {
    result = {
      protocolVersion: message.params?.protocolVersion ?? "2025-06-18",
      capabilities: { tools: {} },
      serverInfo: { name: "praxis-test-mcp", version: "1" },
    };
  } else if (message.method === "tools/list") {
    result = {
      tools: [
        {
          name: "echo",
          description: "Echo a text value",
          inputSchema: {
            type: "object",
            properties: { text: { type: "string" } },
            required: ["text"],
            additionalProperties: false,
          },
        },
        {
          name: "crash",
          description: "Exit without answering",
          inputSchema: { type: "object", properties: {} },
        },
        {
          name: "error",
          description: "Return a JSON-RPC error",
          inputSchema: { type: "object", properties: {} },
        },
      ],
    };
  } else if (message.method === "tools/call" && message.params?.name === "echo") {
    const text = String(message.params.arguments?.text ?? "");
    result = {
      content: [{ type: "text", text }],
      structuredContent: message.params.arguments,
    };
  } else if (message.method === "tools/call" && message.params?.name === "error") {
    send({
      jsonrpc: "2.0",
      id: message.id,
      error: { code: -32000, message: "intentional tool error" },
    });
    continue;
  } else if (message.method === "tools/call" && message.params?.name === "crash") {
    process.exit(1);
  } else if (message.method === "tools/call" && message.params?.name === "wait") {
    continue;
  } else if (message.method === "ping") {
    result = {};
  } else {
    send({
      jsonrpc: "2.0",
      id: message.id,
      error: { code: -32601, message: `unknown method ${message.method}` },
    });
    continue;
  }
  send({ jsonrpc: "2.0", id: message.id, result });
}
