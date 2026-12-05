// The harness receives exactly the prompt and the selected predecessor output.
import fs from "node:fs";
import {spawnSync} from "node:child_process";

const {prompt, context} = JSON.parse(fs.readFileSync(0, "utf8"));
const input = context == null ? prompt : prompt + "\n\nWorkflow input:\n" + context;
const baseURL = process.env.BROKKR_MODEL_BASE_URL;
const model = process.env.BROKKR_MODEL;
if (!baseURL || !model) throw Error("No inference endpoint configured for this agent");
const config = {
  ...JSON.parse(process.env.OPENCODE_CONFIG_CONTENT || "{}"),
  enabled_providers: ["brokkr"],
  provider: {brokkr: {npm: "@ai-sdk/openai-compatible", name: "OpenShell",
    options: {baseURL, apiKey: "unused"},
    models: {[model]: {name: model}}}},
  share: "disabled",
};
const grounded = process.env.HACKMAN_EVIDENCE_FORMAT === "records-v1";
const reads = new Map();
const references = new Set();
const instructions = [
  "Choose the sources needed for this question. Return one JSON object of this form:",
  '{"findings":[{"text":"A supported finding","refs":["tool-name/record-id"]}]}',
  "Use real references from the tool responses. If a record has no ref, use the tool name, a slash, and its id.",
  'Omit unsupported findings. If none are supported, return {"findings":[]}.',
].join("\n");

// MCP text content may be delivered as text or as serialized MCP content blocks.
function recordsFrom(output) {
  try {
    const parsed = JSON.parse(output);
    if (Array.isArray(parsed.records)) return parsed.records;
    return Array.isArray(parsed) ? parsed.flatMap(block =>
      block?.type === "text" && typeof block.text === "string" ? recordsFrom(block.text) : []) : [];
  } catch { return []; }
}

let session;
function run(message) {
  const command = ["run", "--format", "json", "--model", "brokkr/"+model];
  if (session) command.push("--session", session);
  else command.push("--title", "Hackman workflow task");
  const child = spawnSync("opencode", command, {
    cwd: "/sandbox", input: message, encoding: "utf8", maxBuffer: 4 * 1024 * 1024,
    env: {...process.env, HOME: "/sandbox", XDG_CACHE_HOME: "/sandbox/.cache", XDG_CONFIG_HOME: "/sandbox/.config", XDG_DATA_HOME: "/sandbox/.local/share", XDG_STATE_HOME: "/sandbox/.local/state", OPENCODE_DISABLE_MODELS_FETCH: "1", OPENCODE_DISABLE_AUTOUPDATE: "1", OPENCODE_CONFIG_CONTENT: JSON.stringify(config)},
  });
  if (child.status !== 0) throw Error("OpenCode failed to complete the task");
  const text = [];
  for (const line of child.stdout.trim().split("\n")) {
    const event = JSON.parse(line);
    if (event.type === "error") throw Error("OpenCode reported an inference or tool error");
    session ||= event.sessionID;
    const part = event.part;
    if (grounded && event.type === "step_start") text.length = 0;
    if (event.type === "text" && typeof part?.text === "string") text.push(part.text);
    if (!grounded || event.type !== "tool_use" || part?.state?.status !== "completed") continue;
    const output = part.state.output;
    if (typeof output !== "string") continue;
    for (const record of recordsFrom(output)) {
      if (!record || typeof record.id !== "string" || !record.id) continue;
      const ref = part.tool + "/" + record.id;
      if (record.ref === undefined || record.ref === ref) references.add(ref);
    }
    reads.set(part.callID || part.id, {tool:part.tool, output});
  }
  return text.join("\n").trim();
}
class UnknownReference extends Error {}

function formatAnswer(raw) {
  const answer = JSON.parse(raw.replace(/^```(?:json)?\s*|\s*```$/g,""));
  if (!Array.isArray(answer?.findings)) throw Error("Expected a findings array.");
  const lines = answer.findings.map(finding => {
    if (typeof finding?.text !== "string" || !finding.text.trim() || !Array.isArray(finding.refs) || !finding.refs.length) {
      throw Error("Each finding requires text and supporting refs.");
    }
    for (const ref of finding.refs) {
      if (!references.has(ref)) throw new UnknownReference("This ref was not returned by a tool: " + String(ref).slice(0,200));
    }
    return finding.text.trim() + " [" + [...new Set(finding.refs)].join(", ") + "]";
  });
  return lines.join("\n\n") || "The available evidence was insufficient to support a finding.";
}
function finish(response) {
  if (grounded) {
    const evidence = [...reads.values()];
    if (Buffer.byteLength(JSON.stringify(evidence)) > 65536) {
      response = {error: "evidence_too_large"};
    } else {
      response.evidence = evidence;
    }
  }
  process.stdout.write(JSON.stringify(response));
}
let result = run(grounded ? input + "\n\nAnswer format:\n" + instructions : input);
if (grounded) {
  for (let attempt=0; ; attempt++) {
    try {
      result = formatAnswer(result);
      break;
    } catch (error) {
      if (attempt >= 2 || !session) {
        finish({error: error instanceof UnknownReference ? "insufficient_source_evidence" : "invalid_answer_format"});
        result = undefined;
        break;
      }
      result = run(instructions + "\nThe previous answer could not be published. " + error.message +
        "\nExisting refs: " + [...references.keys()].join(", ") + ". Consult additional sources if needed.");
    }
  }
}
if (result !== undefined) {
  if (!result || Buffer.byteLength(result) > 65536) throw Error("Invalid OpenCode result size");
  finish({result});
}
