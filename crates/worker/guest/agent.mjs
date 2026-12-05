// The harness receives exactly the prompt and the selected predecessor output.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import {spawnSync} from "node:child_process";

const {input: {prompt, evidence: search}, context, instructions: skills} = JSON.parse(fs.readFileSync(0, "utf8"));
const input = [skills, search && "Evidence:\n" + JSON.stringify(search), prompt, context == null ? null : "Workflow input:\n" + context].filter(Boolean).join("\n\n");
function publish(outputs, message) {
  const report = message ? {status:"failure", message, outputs} : {status:"success", outputs};
  process.stdout.write(JSON.stringify(report));
}
const errors = {
  missing_model:"Choose a provider/model in the sandbox profile’s OpenCode configuration, then retry.",
  invalid_search_budget:"Set HACKMAN_SEARCH_TOOL_BUDGET in the profile to an integer from 0 through 64.",
  search_stalled:"Search stopped with unused tool calls. Inspect the saved draft and reads, then check tool discovery and the model’s tool-calling behavior before retrying.",
  agent_interrupted:"OpenCode stopped before completing the investigation. Check the model endpoint and tool availability. Review the saved work before retrying.",
  answer_too_large:"The answer exceeded 64 KiB. Inspect the saved draft or queue a narrower question.",
};
const config = JSON.parse(process.env.OPENCODE_CONFIG_CONTENT || "{}");
if (typeof config.model !== "string" || !config.model.trim()) {
  publish({error_code:"missing_model"}, errors.missing_model);
  process.exit(0);
}
config.share = "disabled";
const liveSearch = Object.keys(search?.tool_sources ?? {}).length > 0;
const budget = liveSearch ? Number(process.env.HACKMAN_SEARCH_TOOL_BUDGET ?? 6) : 0;
if (!Number.isInteger(budget) || budget < 0 || budget > 64) {
  publish({error_code:"invalid_search_budget"}, errors.invalid_search_budget);
  process.exit(0);
}
const ledger = search ? fs.mkdtempSync(path.join(os.tmpdir(), "hackman-calls-")) : null;
if (ledger) config.plugin = [...(config.plugin || []), new URL("./search-budget.mjs", import.meta.url).href];
const used = () => ledger ? fs.readdirSync(ledger).length : 0;
let session;
const limit = 64 * 1024;
const evidence = [];
let evidenceBytes = 2;
let omittedReads = 0;
const references = new Set(Object.entries(search?.sources ?? {}).flatMap(([source, records]) => records.map(row => source + "/" + row.id)));
const failedTools = new Set();
const instructions = [
  "Use whichever available sources the question needs. Answer in plain language.",
  "Cite records supporting each finding as [tool/id]. Quote the source wording when a precise detail matters.",
  "If a requested metric is ambiguous, define a defensible measure and test it against the records. Distinguish association from responsibility.",
  "Explain what the evidence establishes and any gaps. Never guess a record ID or invent a finding.",
  "End with a separate line [resolved] if the evidence answers the question or [unresolved] if it remains open.",
  ...(liveSearch ? [
    `You have ${budget} tool calls. Finish early with a supported answer. While uncertain and calls remain, pursue a distinct relevant lead.`,
    "For comparisons across records, start with an unfiltered listing. For scoped lookups, use keys supplied by the question, tool schema, or records you have read. An empty filtered lookup only describes that filter.",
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
  const command = ["run", "--format", "json", "--model", config.model, "--title", "Hackman workflow task"];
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
    if (search && event.type === "step_start") {
      if (text.length) draft = text.join("\n").trim() || draft;
      text.length = 0;
    }
    if (event.type === "text" && typeof part?.text === "string") text.push(part.text);
    if (!search || event.type !== "tool_use" || !part?.tool) continue;
    if (part.state?.status === "error") failedTools.add(part.tool);
    if (part.state?.status !== "completed") continue;
    const output = part.state.output;
    if (typeof output !== "string") continue;
    const read = {tool:part.tool, output};
    const bytes = Buffer.byteLength(JSON.stringify(read)) + Number(evidence.length > 0);
    if (evidenceBytes + bytes > limit) {
      omittedReads++;
      continue;
    }
    evidence.push(read);
    evidenceBytes += bytes;
    for (const record of recordsFrom(output)) {
      if (!record || typeof record.id !== "string" || !record.id) continue;
      const ref = part.tool + "/" + record.id;
      if (record.ref === undefined || record.ref === ref) references.add(ref);
    }
  }
  const reply = text.join("\n").trim();
  if (failed) {
    if (search && reply) draft = reply;
    throw Error("OpenCode reported an inference or tool error");
  }
  return reply;
}
let draft = "";
function finish(outcome, notes = []) {
  const response = {outcome, evidence, limitations:notes, omitted_reads:omittedReads};
  if (ledger) {
    response.tool_budget = {used:used(), limit:budget};
    fs.rmSync(ledger, {recursive:true, force:true});
  }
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
  if (outcome.kind !== "resolved" && draft) {
    const encoded = Buffer.from(draft);
    outcome.draft = encoded.length <= limit ? draft :
      new TextDecoder().decode(encoded.subarray(0, limit - 64), {stream:true}) + "\n[Draft truncated]";
  }
  const outputs = {
    source_reads:JSON.stringify(evidence), limitations:JSON.stringify(response.limitations),
    tool_calls_used:String(response.tool_budget.used), tool_call_limit:String(budget),
  };
  if (omittedReads) outputs.omitted_reads = String(omittedReads);
  if (outcome.draft) outputs.draft = outcome.draft;
  if (outcome.kind === "failed") {
    outputs.error_code = outcome.code;
    publish(outputs, errors[outcome.code]);
  } else {
    outputs.search_outcome = outcome.kind;
    outputs.result = outcome.kind === "resolved" ? outcome.answer :
      "Inconclusive. The saved evidence does not establish a complete answer. Review the evidence gaps and the model’s draft.";
    publish(outputs);
  }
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
    const verdict = reply.match(/(?:^|\n)\s*\[(resolved|unresolved)\]\s*$/i);
    const answer = (verdict ? reply.slice(0, verdict.index) : reply).trim();
    if (answer) draft = answer;
    const citations = citationsIn(answer);
    const supported = citations.length > 0 && citations.every(ref => references.has(ref));
    if (verdict?.[1].toLowerCase() === "resolved" && supported) {
      return Buffer.byteLength(answer) <= limit ? {kind:"resolved", answer} : {kind:"failed", code:"answer_too_large"};
    }
    if (!liveSearch || used() >= budget) return {kind:"inconclusive"};
    idleTurns = used() === before ? idleTurns + 1 : 0;
    if (!session || idleTurns >= 2) return {kind:"failed", code:"search_stalled"};
    message = `You have ${budget-used()} tool calls remaining. Continue the investigation in this session. ` +
      "Check a relevant source for the missing evidence, compare plausible interpretations, or substantiate an existing finding. " +
      "Use actual returned record IDs. End with [resolved] or [unresolved] on its own line.";
  }
}
if (search) {
  let outcome;
  try {
    outcome = investigate();
  } catch {
    outcome = {kind:"failed", code:"agent_interrupted"};
  }
  const notes = [];
  for (const tool of failedTools) notes.push("A call to " + tool + " failed. That call supplied no evidence.");
  const citations = citationsIn(draft);
  for (const ref of new Set(citations)) {
    if (!references.has(ref)) notes.push("The saved evidence does not contain the cited record " + ref + ".");
  }
  if (!references.size) notes.push("No identifiable records were returned in the saved evidence.");
  if (draft && !citations.length) notes.push("The answer did not link a finding to a specific record.");
  if (!draft) notes.push("The model ended without an answer.");
  if (outcome.kind === "inconclusive") {
    notes.push(liveSearch ? "The search used its tool-call allowance before establishing a supported answer."
                          : "The supplied records did not establish a supported answer.");
  }
  finish(outcome, notes);
} else {
  const result = run(input);
  if (!result || Buffer.byteLength(result) > limit) throw Error("Invalid OpenCode result size");
  publish({result});
}
