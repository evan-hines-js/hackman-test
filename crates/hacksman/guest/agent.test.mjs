// Script the model's decisions, then exercise the guest and actual admission hook.
import {test} from "node:test";
import assert from "node:assert/strict";
import {spawnSync} from "node:child_process";
import {fileURLToPath} from "node:url";

const plugin = new URL("./search-budget.mjs", import.meta.url).href;
const model = `
  import searchBudget from ${JSON.stringify(plugin)};
  const hooks = await searchBudget();
  for (const event of JSON.parse(process.env.TURN)) {
    if (event.type === "tool_use") {
      try { await hooks["tool.execute.before"](event.part); }
      catch { event.part.state = {status:"error"}; }
    }
    console.log(JSON.stringify({sessionID:"fixture", ...event}));
  }
`;
const fixture = `
  import cp from "node:child_process";
  import {syncBuiltinESMExports} from "node:module";
  const spawn = cp.spawnSync;
  const turns = JSON.parse(process.env.TURNS);
  let step = 0;
  cp.spawnSync = (_, args, options) => {
    if (args[args.indexOf("--model")+1] !== JSON.parse(options.env.OPENCODE_CONFIG_CONTENT).model) throw Error("wrong profile model");
    if (step && !args.includes("--session")) throw Error("lost session");
    if (step >= turns.length) throw Error("unexpected additional inference");
    return spawn(process.execPath, ["--input-type=module", "-e", ${JSON.stringify(model)}], {
      ...options, cwd:process.cwd(), env:{...options.env, TURN:JSON.stringify(turns[step++])}
    });
  };
  syncBuiltinESMExports();
`;
const text = answer => ({type:"text", part:{text:answer}});
const read = (tool, records) => ({type:"tool_use", part:{tool, state:{
  status:"completed", output:JSON.stringify({records:records.map(id => ({id}))})
}}});
function simulate(turns, {budget = 6, snapshot = [], live = true, model = "demo/fixture"} = {}) {
  const guest = fileURLToPath(new URL("./agent.mjs", import.meta.url));
  const result = spawnSync(process.execPath, ["--import", "data:text/javascript,"+encodeURIComponent(fixture), guest], {
    input:JSON.stringify({input:{prompt:"Find the linked records", evidence:{sources:Object.groupBy(snapshot.map(ref => {const i=ref.indexOf("/"); return {source:ref.slice(0,i), id:ref.slice(i+1)};}), row=>row.source), tool_sources:live?{catalog:"catalog"}:{}}}}),
    encoding:"utf8", env:{...process.env, OPENCODE_CONFIG_CONTENT:JSON.stringify({model}),
      HACKSMAN_SEARCH_TOOL_BUDGET:String(budget), TURNS:JSON.stringify(turns)}
  });
  assert.equal(result.status, 0, result.stderr);
  const report = JSON.parse(result.stdout);
  const outputs = report.outputs;
  if (report.status === "failure") assert.ok(report.message.length);
  if (outputs.draft) assert.notEqual(outputs.result, outputs.draft);
  return {
    outcome: report.status === "failure" ? {kind:"failed", code:outputs.error_code, draft:outputs.draft}
      : outputs.search_outcome === "resolved" ? {kind:"resolved", answer:outputs.result}
      : {kind:outputs.search_outcome, draft:outputs.draft},
    evidence:JSON.parse(outputs.source_reads), limitations:JSON.parse(outputs.limitations),
    tool_budget:{used:Number(outputs.tool_calls_used), limit:Number(outputs.tool_call_limit)},
    omitted_reads:Number(outputs.omitted_reads || 0)
  };
}

test("a resumed search can finish early citing live and snapshot records", () => {
  const answer = "See [directory/item, manual/section].";
  const report = simulate([[text("Unknown.\n[unresolved]")], [read("directory", ["item"]), text(answer+"\n[resolved]")]],
    {snapshot:["manual/section"]});
  assert.deepEqual(report.outcome, {kind:"resolved", answer});
  assert.deepEqual(report.tool_budget, {used:1, limit:6});
  assert.deepEqual(report.limitations, []);
});

test("an empty lookup cannot promote a confident negative to an answer", () => {
  const events = [read("inspections", []), text("No issues exist.\n[resolved]")];
  const report = simulate([events, events], {budget:2});
  assert.deepEqual(report.outcome, {kind:"inconclusive", draft:"No issues exist."});
  assert.equal(report.evidence.length, 2);
  assert.match(report.limitations.join(" "), /No identifiable records/);
});

test("snapshot-only searches require a citation and enforce zero tool calls", () => {
  const answer = "A signed copy exists [archive/42].";
  const report = simulate([[read("archive", ["bogus"]), text(answer+"\n[resolved]")]], {live:false, snapshot:["archive/42"]});
  assert.deepEqual(report.outcome, {kind:"resolved", answer});
  assert.deepEqual(report.evidence, []);
  assert.deepEqual(report.tool_budget, {used:0, limit:0});
  assert.match(report.limitations.join(" "), /call to archive failed/);
  const unsupported = simulate([[text("There is no copy [archive/missing].\n[resolved]")]], {live:false});
  assert.equal(unsupported.outcome.kind, "inconclusive");
  assert.match(unsupported.limitations.join(" "), /cited record archive\/missing/);
});

test("citations must match the saved tool namespace, including wrapped MCP content", () => {
  const event = read("directory", ["same"]);
  event.part.state.output = JSON.stringify([{type:"text",text:event.part.state.output}]);
  for (const [citation, kind] of [["directory/same","resolved"], ["other/same","inconclusive"]]) {
    const report = simulate([[event, text("Found ["+citation+"].\n[resolved]")]], {budget:1});
    assert.equal(report.outcome.kind, kind);
  }
});

test("a read omitted for size cannot substantiate a finding", () => {
  const event = read("source", ["one"]);
  event.part.state.output = JSON.stringify({records:[{id:"one", body:"a".repeat(65536)}]});
  const report = simulate([[event, text("Found [source/one].\n[resolved]")]], {budget:1});
  assert.equal(report.outcome.kind, "inconclusive");
  assert.equal(report.omitted_reads, 1);
  assert.deepEqual(report.evidence, []);
});

test("an interrupted investigation retains its draft and completed reads", () => {
  const report = simulate([[read("catalog", ["one"]), text("Found one entry."), {type:"step_start"}, {type:"error"}]]);
  assert.deepEqual(report.outcome, {kind:"failed", code:"agent_interrupted", draft:"Found one entry."});
  assert.equal(report.evidence.length, 1);
});

test("repeated unsupported answers with unused calls stall", () => {
  const report = simulate([[text("Yes [lookup/fake].\n[resolved]")], [text("Unconfirmed.\n[unresolved]")]]);
  assert.deepEqual(report.outcome, {kind:"failed", code:"search_stalled", draft:"Unconfirmed."});
  assert.deepEqual(report.tool_budget, {used:0, limit:6});
});
test("budget admission caps parallel calls across resumed plugin instances", async () => {
  const fs = await import("node:fs");
  const os = await import("node:os");
  const path = await import("node:path");
  const plugin = (await import("./search-budget.mjs")).default;
  const dir = fs.mkdtempSync(path.join(os.tmpdir(),"test-allowance-"));
  try {
    process.env.HACKSMAN_BUDGET_DIRECTORY = dir;
    process.env.HACKSMAN_CALL_LIMIT = "2";
    const hooks = await plugin();
    const results = await Promise.allSettled([1,2,3].map(() => hooks["tool.execute.before"]({tool:"lookup"})));
    assert.equal(results.filter(r => r.status === "fulfilled").length,2);
    await assert.rejects((await plugin())["tool.execute.before"]({tool:"lookup"}),/exhausted/);
  } finally {
    fs.rmSync(dir,{recursive:true,force:true});
    delete process.env.HACKSMAN_BUDGET_DIRECTORY;
    delete process.env.HACKSMAN_CALL_LIMIT;
  }
});


test("provider and model selection do not change the search contract", () => {
  const turns = [[read("source", ["r"]), text("Yes [source/r].\n[resolved]")]];
  const local = simulate(turns, {model:"local/small"});
  assert.equal(local.outcome.kind, "resolved");
  assert.deepEqual(local, simulate(turns, {model:"hosted/large"}));
});
