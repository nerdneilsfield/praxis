import { Console } from "node:console";

const lines = console; // Bun reads stdin one LF-delimited line at a time.
const send = process.stdout.write.bind(process.stdout);
globalThis.console = new Console(process.stderr);
process.stdout.write = process.stderr.write.bind(process.stderr);

const pending = new Map();
let nextId = 1;

function call(method, args) {
  const id = nextId++;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    send(`${JSON.stringify({ type: "call", id, method, args })}\n`);
  });
}

const praxis = {
  shell: (command) => call("shell", [command]),
  fs: {
    read: (path, options) => call("fs.read", [path, options ?? null]),
    write: (path, content, options) => call("fs.write", [path, content, options ?? null]),
    patch: (path, edits, options) => call("fs.patch", [path, edits, options ?? null]),
  },
  search: {
    text: (query, options) => call("search.text", [query, options ?? null]),
    files: (pattern, options) => call("search.files", [pattern, options ?? null]),
  },
  git: {
    status: () => call("git.status", []),
    diff: (options) => call("git.diff", [options ?? null]),
  },
  process: {
    start: (command) => call("process.start", [command]),
    read: (taskId, options) => call("process.read", [taskId, options ?? null]),
    stop: (taskId) => call("process.stop", [taskId]),
  },
  output: {
    lines: (id, opts) => call("output.lines", [id, opts]),
  },
  history: {
    read: (after, limit) => call("history.read", [after, limit]),
  },
  agent: {
    delegate: (prompt) => call("agent.delegate", [prompt]),
  },
  skills: {
    list: () => call("skills.list", []),
    read: (name) => call("skills.read", [name]),
  },
  mcp: {
    servers: () => call("mcp.servers", []),
    tools: (server) => call("mcp.tools", [server]),
    call: (server, tool, args) => call("mcp.call", [server, tool, args ?? {}]),
  },
};

const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;

let completion;
function finish(message) {
  if (pending.size) {
    completion = message;
    return;
  }
  send(`${JSON.stringify(message)}\n`, () => process.exit(0));
}

async function run(code) {
  try {
    const value = await new AsyncFunction("praxis", code)(praxis);
    finish({ type: "done", value: value === undefined ? null : value });
  } catch (error) {
    const details =
      error instanceof Error
        ? { name: error.name, message: error.message }
        : { name: "Error", message: String(error) };
    finish({ type: "throw", error: details });
  }
}

for await (const line of lines) {
  if (line.trim() === "") continue;
  const message = JSON.parse(line);
  if (message.type === "run") {
    run(message.code);
    continue;
  }
  if (message.type !== "result") continue;
  const entry = pending.get(message.id);
  if (!entry) continue;
  pending.delete(message.id);
  if (message.error === undefined) entry.resolve(message.value);
  else entry.reject(new Error(message.error));
  if (completion && !pending.size) finish(completion);
}
