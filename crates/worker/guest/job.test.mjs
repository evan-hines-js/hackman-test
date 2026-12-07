// Each call starts a fresh guest executor process in the same job filesystem.
import assert from "node:assert/strict";
import {spawnSync} from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import {test} from "node:test";
import {fileURLToPath} from "node:url";

function script(id, source, options = {}) {
  return {
    id, contextName:id, condition:"success()", reference:{type:"script"},
    inputs:{type:2,map:[{key:"script",value:source}]}, ...options,
  };
}

test("separate command calls preserve workspace, outputs and failure conditions", t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "hackman-steps-"));
  t.after(() => fs.rmSync(dir, {recursive:true, force:true}));
  const job = {
    contextData:{github:{event:{}}}, variables:{},
    steps:[
      script("write", 'echo previous > file; echo "SHARED=first" >> "$GITHUB_ENV"; echo "key=second" >> "$GITHUB_OUTPUT"'),
      script("read", 'test "$(cat file)" = previous && test "$SHARED" = first && test "$OUTPUT" = second && exit 2', {
        continueOnError:true, environment:{type:2,map:[{key:"OUTPUT",value:{type:3,expr:"steps.write.outputs.key"}}]},
      }),
      script("verify", 'test "$SHARED" = first && test "$(cat file)" = previous && test "$OUTPUT" = second', {
        condition:"steps.read.outcome == 'failure' && steps.read.conclusion == 'success'",
        environment:{type:2,map:[{key:"OUTPUT",value:{type:3,expr:"steps.write.outputs.key"}}]},
      }),
    ],
  };
  let state;
  function send(command) {
    return spawnSync(process.execPath, [fileURLToPath(new URL("./playlet.mjs",import.meta.url)), "workflow"], {
      env:{...process.env, GITHUB_WORKSPACE:dir, RUNNER_TEMP:dir},
      input:JSON.stringify({task_id:"test",input:{job, command, state}}), encoding:"utf8",
    });
  }
  function ok(command) {
    const reply = send(command);
    assert.equal(reply.status, 0, reply.stderr);
    const line = reply.stdout.trimEnd().split("\n").at(-1);
    return JSON.parse(line).data;
  }
  state = ok({kind:"prepare"}).state;
  assert.notEqual(send({kind:"step",index:1}).status,0);
  assert.notEqual(send({kind:"finish"}).status,0);
  for (let index=0; index<job.steps.length; index++) state = ok({kind:"step",index}).state;
  assert.equal(state.steps.read.outcome,"failure");
  const result = ok({kind:"finish"});
  assert.equal(result.result,"Succeeded");
  assert.deepEqual(result.records.map(r => r.result),["Succeeded","Succeeded","Succeeded"]);
});

test("insert rejects non-mappings and case-insensitive duplicate keys", t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "hackman-insert-"));
  t.after(() => fs.rmSync(dir, {recursive:true, force:true}));
  for (const [expr, error] of [
    ["fromJSON('[1]')", "insert requires a mapping"],
    ["fromJSON('{\"shared\":\"second\"}')", "Duplicate Actions mapping key"],
  ]) {
    const environment = {type:2, map:[
      {key:"SHARED", value:"first"},
      {key:{type:4, directive:"insert"}, value:{type:3, expr}},
    ]};
    const job = {contextData:{github:{event:{}}}, variables:{},
      steps:[script("guard", "echo SHOULD_NOT_RUN", {environment})]};
    const reply = spawnSync(process.execPath, [fileURLToPath(new URL("./job.mjs", import.meta.url))], {
      env:{...process.env, GITHUB_WORKSPACE:dir, RUNNER_TEMP:dir}, input:JSON.stringify(job), encoding:"utf8",
    });
    assert.equal(reply.status, 0, reply.stderr);
    const result = JSON.parse(reply.stdout);
    assert.equal(result.result, "Failed");
    assert.ok(result.records[0].log.includes(error), result.records[0].log);
    assert.ok(!result.records[0].log.includes("SHOULD_NOT_RUN"));
  }
});

test("recording a confirmed timeout never re-executes the command", t => {
  for (const tolerate of [false, true]) {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "hackman-timeout-"));
    t.after(() => fs.rmSync(dir, {recursive:true, force:true}));
    const job = {
      contextData:{github:{event:{}}}, variables:{},
      steps:[script("slow", "touch duplicated", {continueOnError:tolerate}), script("follow", "echo follow")],
    };
    let state;
    function send(command) {
      const run = spawnSync(process.execPath, [fileURLToPath(new URL("./playlet.mjs",import.meta.url)), "workflow"], {
        env:{...process.env,GITHUB_WORKSPACE:dir,RUNNER_TEMP:dir},
        input:JSON.stringify({task_id:"demo",input:{job,command,state}}), encoding:"utf8",
      });
      assert.equal(run.status, 0, run.stderr);
      return JSON.parse(run.stdout.trimEnd().split("\n").at(-1)).data;
    }
    state = send({kind:"prepare"}).state;
    state = send({kind:"timeout",index:0}).state;
    assert.equal(state.steps.slow.outcome, "failure");
    assert.equal(state.steps.slow.conclusion, tolerate ? "success" : "failure");
    state = send({kind:"step",index:1}).state;
    const result = send({kind:"finish"});
    assert.equal(fs.existsSync(path.join(dir,"duplicated")),false);
    assert.equal(result.records[1].result, tolerate ? "Succeeded" : "Skipped");
    assert.equal(result.result, tolerate ? "Succeeded" : "Failed");
  }
});
