import { createInterface } from "node:readline";

for (const name of ["log", "info", "debug"]) {
  console[name] = console.error;
}

const pending = new Map();
let nextId = 1;

function call(method, args) {
  const id = nextId++;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    process.stdout.write(`${JSON.stringify({ type: "call", id, method, args })}\n`);
  });
}

const praxis = {
  shell: (command) => call("shell", [command]),
  output: {
    lines: (id, opts) => call("output.lines", [id, opts]),
  },
};

const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;

function finish(message) {
  process.stdout.write(`${JSON.stringify(message)}\n`, () => process.exit(0));
}

async function run(code) {
  try {
    const value = await new AsyncFunction("praxis", code)(praxis);
    finish({ type: "done", value: value === undefined ? null : value });
  } catch (error) {
    finish({ type: "error", message: error instanceof Error ? error.message : String(error) });
  }
}

createInterface({ input: process.stdin }).on("line", (line) => {
  if (line.trim() === "") return;
  const message = JSON.parse(line);
  if (message.type === "run") {
    run(message.code);
    return;
  }
  if (message.type !== "result") return;
  const entry = pending.get(message.id);
  if (!entry) return;
  pending.delete(message.id);
  if (message.error === undefined) entry.resolve(message.value);
  else entry.reject(new Error(message.error));
});
