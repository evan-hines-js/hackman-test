// The operator registers each service with one fixed command in the Playlet profile.
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { Readable, Transform } from "node:stream";
import { pipeline } from "node:stream/promises";
import fs from "node:fs";
import { fileURLToPath } from "node:url";

const services = new Map([["workflow", "job.mjs"], ["agent", "agent.mjs"]]);
const service = process.argv[2];
const program = services.get(service);
if (!program) throw Error("Unknown Playlet service");
const { input } = JSON.parse(fs.readFileSync(0, "utf8"));
const args = [fileURLToPath(new URL(program, import.meta.url)), "--progress"];
if (service === "workflow") args.push("--command");
const child = spawn(process.execPath, args, {
  stdio: ["pipe", "pipe", "inherit", "pipe"],
});
const exit = once(child, "close");
let bytes = 0;
let result;

async function consume(stream, progress) {
  // Limit raw bytes before the line decoder can buffer an unterminated record.
  const bounded = new Transform({
    transform(chunk, _, callback) {
      bytes += chunk.length;
      callback(bytes > 8 * 1024 * 1024 ? Error("Task output exceeds 8 MiB") : null, chunk);
    },
  });
  const lines = createInterface({ input: bounded, crlfDelay: Infinity });
  await Promise.all([pipeline(stream, bounded), (async () => {
    for await (const line of lines) {
      if (progress || (service === "agent" && line.startsWith("@agent "))) {
        if (!process.stdout.write("PLAYLET_PROGRESS " + line + "\n")) await once(process.stdout, "drain");
      } else {
        if (result !== undefined) throw Error("Multiple task results");
        result = JSON.parse(line);
      }
    }
  })()]);
}

try {
  const [[code]] = await Promise.all([
    exit, consume(child.stdout, false), consume(child.stdio[3], true),
    pipeline(Readable.from([JSON.stringify(input)]), child.stdin),
  ]);
  if (code !== 0 || result === undefined) throw Error("Task exited without a result");
  process.stdout.write(JSON.stringify({ status: "success", outputs: {}, data: result }) + "\n");
} finally {
  if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
}
