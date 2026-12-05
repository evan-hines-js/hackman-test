// The harness receives exactly the prompt and the selected predecessor output.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import {spawnSync} from "node:child_process";

const {prompt, context, snapshot_refs = [], search_has_live_sources} = JSON.parse(fs.readFileSync(0, "utf8"));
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
const grounded = search_has_live_sources !== undefined || process.env.HACKMAN_EVIDENCE_FORMAT === "records-v1";
const liveSearch = grounded && (search_has_live_sources ?? Object.keys(config.mcp || {}).length > 0);
const budget = liveSearch ? Number(process.env.HACKMAN_SEARCH_TOOL_BUDGET ?? 6) : 0;
if (!Number.isInteger(budget) || budget < 0 || budget > 64) {
  process.stdout.write(JSON.stringify({error:"invalid_search_budget"}));
  process.exit(0);
}
const ledger = liveSearch ? fs.mkdtempSync(path.join(os.tmpdir(), "hackman-calls-")) : null;
if (ledger) config.plugin = [...(config.plugin || []), new URL("./search-budget.mjs", import.meta.url).href];
const used = () => ledger ? fs.readdirSync(ledger).length : 0;
let session;
const reads = new Map();
const references = new Set(snapshot_refs);
const failedTools = new Set();
const instructions = [
  "Use whichever available sources the question needs. Answer in plain language.",
  "Cite records supporting each finding as [tool/id]. Quote the source wording when a precise detail matters.",
  "If a requested metric is ambiguous, define a defensible measure and test it against the records. Distinguish association from responsibility.",
  "Explain what the evidence establishes and any gaps. Never guess a record ID or invent a finding.",
  ...(liveSearch ? [
    `You have ${budget} tool calls. Finish early with a supported answer. While uncertain and calls remain, pursue a distinct relevant lead.`,
    "End with a separate line [resolved] if you answered the question or [unresolved] if the conclusion remains unknown.",
  ] : []),
].join(" ");

// MCP text content may be delivered as text or as serialized MCP content blocks.
function recordsFrom(output) {
  try {
    const parsed = JSON.parse(output);
    if (Array.isArray(parsed.records)) return parsed.records;
    return Array.isArray(parsed) ? parsed.flatMap(block =>
      block?.type === "text" && typeof block.text === "string" ? recordsFrom(block.text) : []) : [];
  } catch { return []; }
}

function run(message) {
  const command = ["run", "--format", "json", "--model", "brokkr/"+model, "--title", "Hackman workflow task"];
  if (session) command.push("--session",session);
  const child = spawnSync("opencode", command, {
    cwd: "/sandbox", input: message, encoding: "utf8", maxBuffer: 4 * 1024 * 1024,
    env: {...process.env, ...(ledger && {HACKMAN_BUDGET_DIRECTORY:ledger, HACKMAN_CALL_LIMIT:String(budget)}), HOME: "/sandbox", XDG_CACHE_HOME: "/sandbox/.cache", XDG_CONFIG_HOME: "/sandbox/.config", XDG_DATA_HOME: "/sandbox/.local/share", XDG_STATE_HOME: "/sandbox/.local/state", OPENCODE_DISABLE_MODELS_FETCH: "1", OPENCODE_DISABLE_AUTOUPDATE: "1", OPENCODE_CONFIG_CONTENT: JSON.stringify(config)},
  });
  let failed = child.status !== 0;
  const text = [];
  for (const line of (child.stdout || "").trim().split("\n").filter(Boolean)) {
    let event;
    try { event = JSON.parse(line); } catch { failed = true; continue; }
    if (typeof event.sessionID === "string") session ||= event.sessionID;
    if (event.type === "error") failed = true;
    const part = event.part;
    if (grounded && event.type === "step_start") {
      if (text.length) draft = text.join("\n").trim() || draft;
      text.length = 0;
    }
    if (event.type === "text" && typeof part?.text === "string") text.push(part.text);
    if (!grounded || event.type !== "tool_use" || !part?.tool) continue;
    if (part.state?.status === "error") failedTools.add(part.tool);
    if (part.state?.status !== "completed") continue;
    const output = part.state.output;
    if (typeof output !== "string") continue;
    for (const record of recordsFrom(output)) {
      if (!record || typeof record.id !== "string" || !record.id) continue;
      const ref = part.tool + "/" + record.id;
      if (record.ref === undefined || record.ref === ref) references.add(ref);
    }
    reads.set(part.callID || part.id, {tool:part.tool, output});
  }
  const reply = text.join("\n").trim();
  if (failed) {
    if (grounded && reply) draft = reply;
    throw Error("OpenCode reported an inference or tool error");
  }
  return reply;
}
const limit = 64 * 1024;
let draft = "";
function finish(response) {
  if (ledger) {
    response.tool_budget = {used:used(), limit:budget};
    fs.rmSync(ledger, {recursive:true, force:true});
  }
  const evidence = [];
  let bytes = 2; // JSON brackets
  for (const read of reads.values()) {
    const size = Buffer.byteLength(JSON.stringify(read)) + Number(evidence.length > 0);
    if (bytes + size <= limit) {
      evidence.push(read);
      bytes += size;
    }
  }
  if (evidence.length < reads.size) response.omitted_reads = reads.size - evidence.length;
  response.evidence = evidence;
  if (response.limitations) {
    const summary = "Additional evidence gaps exceeded the display limit.";
    let bytes = Buffer.byteLength(JSON.stringify([summary]));
    const notes = [];
    for (const note of response.limitations) {
      bytes += Buffer.byteLength(JSON.stringify(note)) + 1;
      if (bytes > limit) { notes.push(summary); break; }
      notes.push(note);
    }
    response.limitations = notes;
  }
  if (response.error && draft) {
    const encoded = Buffer.from(draft);
    response.draft = encoded.length <= limit ? draft :
      new TextDecoder().decode(encoded.subarray(0, limit - 64), {stream:true}) + "\n[Draft truncated]";
  }
  process.stdout.write(JSON.stringify(response));
}
function citationsIn(answer) {
  return [...answer.matchAll(/\[([^\]\n]+)\]/g)]
    .flatMap(match => match[1].split(/,\s*/)).map(ref => ref.trim()).filter(ref => ref.includes("/"));
}

function investigate() {
  let message = input + "\n\n" + instructions;
  let idleTurns = 0;
  while (true) {
    const before = used();
    const reply = run(message);
    if (!liveSearch) return {answer:reply};
    const verdict = reply.match(/(?:^|\n)\s*\[(resolved|unresolved)\]\s*$/i);
    const answer = (verdict ? reply.slice(0, verdict.index) : reply).trim();
    if (answer) draft = answer;
    const citations = citationsIn(answer);
    const supported = citations.length > 0 && citations.every(ref => references.has(ref));
    if (verdict?.[1].toLowerCase() === "resolved" && supported) return {answer};
    if (used() >= budget) return {answer, exhausted:true};
    idleTurns = used() === before ? idleTurns + 1 : 0;
    if (!session || idleTurns >= 2) return {answer:draft, stalled:true};
    message = `You have ${budget-used()} tool calls remaining. Continue the investigation in this session. ` +
      "Check a relevant source for the missing evidence, compare plausible interpretations, or substantiate an existing finding. " +
      "Use actual returned record IDs. End with [resolved] or [unresolved] on its own line.";
  }
}
if (grounded) {
  let investigation;
  try {
    investigation = investigate();
  } catch {
    finish({error:"agent_interrupted"});
  }
  if (investigation) {
    const {answer, stalled, exhausted} = investigation;
    draft = answer || draft;
    const notes = [];
    for (const tool of failedTools) notes.push("A call to " + tool + " failed. That call supplied no evidence.");
    const citations = citationsIn(answer);
    for (const ref of new Set(citations)) {
      if (!references.has(ref)) notes.push("The saved evidence does not contain the cited record " + ref + ".");
    }
    if (!references.size) notes.push("No identifiable records were returned by a source or included in the snapshot.");
    if ((reads.size || snapshot_refs.length) && !citations.length) notes.push("The answer did not link a finding to a specific tool record. Compare it with the saved reads.");
    if (!answer) {
      notes.push("The model ended without an answer. Its completed source reads are available for review.");
    }
    if (exhausted) notes.push("The tool-call budget was exhausted before a fully supported answer was recorded.");
    const result = answer || "I’m not sure. The investigation produced no final answer.";
    if (stalled) finish({error:"search_stalled", limitations:notes});
    else finish(Buffer.byteLength(result) <= limit ? {result, limitations:notes} : {error:"answer_too_large", limitations:notes});
  }
} else {
  const result = run(input);
  if (!result || Buffer.byteLength(result) > limit) throw Error("Invalid OpenCode result size");
  process.stdout.write(JSON.stringify({result}));
}
