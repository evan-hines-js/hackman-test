// Integration test against the full HTTP process. Only the external sandbox CLI is substituted.
import assert from "node:assert/strict";
import { codeRegistryFlows } from "./code-registry.mjs";
import { browserFlows } from "./browser-flows.mjs";
import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { once } from "node:events";
import {
  mkdtemp,
  copyFile,
  chmod,
  readFile,
  writeFile,
  rm,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { setTimeout as delay } from "node:timers/promises";
import { chromium } from "playwright-core";
const dir = await mkdtemp(path.join(tmpdir(), "hackman-ui-"));
const crate = fileURLToPath(new URL("..", import.meta.url));
const exe =
  process.env.HACKMAN_BIN || path.join(crate, "../../target/debug/hackman");
const gateway = path.join(dir, "openshell");
await copyFile(
  path.join(crate, "../../../playlet/tests/fixtures/openshell"),
  gateway,
);
await chmod(gateway, 0o700);
await copyFile(path.join(crate, "agent/builtins.py"),path.join(dir,"builtins.py"));
await writeFile(path.join(dir,"image.sh"), `exec python3 - <<'PY'
import json, subprocess, sys
p = json.load(open("input"))["input"]
command = [p["task"]["program"], *p["task"]["args"]]
if p.get("progress") and p["variables"].get("event", {}).get("live_test"):
    import pathlib, time
    print('PLAYLET_PROGRESS {"type":"started"}', flush=True)
    print('PLAYLET_PROGRESS {"type":"log","channel":"stdout","text":"first live line"}', flush=True)
    for _ in range(300):
        if pathlib.Path("release-stream").exists(): break
        time.sleep(0.1)
    else: raise RuntimeError("Browser failed to observe live output")
    print('PLAYLET_PROGRESS {"type":"finished","state":"Succeeded"}', flush=True)
out = "Test reply"
if command[:3] == ["/usr/local/bin/python3", "-I", "/app/builtins.py"]:
    proc = subprocess.run([sys.executable,"-I","builtins.py",command[3]],input=json.dumps(p["variables"]),capture_output=True,text=True,check=True)
    out = proc.stdout
print("PLAYLET_RESULT "+json.dumps({"status":"success","outputs":{"stdout":out,"exit_code":"0","image":p["task"]["image"]}}))
PY
`);
const {python, opencode}=JSON.parse(await readFile(path.join(crate,"../../deploy/lab/service-images.json"),"utf8"));
const catalog={python,opencode};
catalog.actions={image:catalog.python,workdir:"/",env:[],command:["/app/test-actions"]};
await writeFile(path.join(dir,"catalog"),JSON.stringify(catalog));
function startStudio(environment) {
  const server = spawn(exe, [], {
    env: {
      ...process.env,
      HACKMAN_PORT: "0",
      OPENSHELL_GATEWAY_ENDPOINT: "https://gateway.local",
      ...environment,
      HACKMAN_GOVERNANCE: environment.HACKMAN_GOVERNANCE,
    },
    stdio: ["ignore", "ignore", "pipe"],
  });
  let errors = "";
  const listening = new Promise((resolve, reject) => {
    server.stderr.on("data", (b) => {
      errors += b;
      const m = errors.match(/listening at (http:\/\/127\.0\.0\.1:\d+)/);
      if (m) resolve(m[1]);
    });
    server.once("error", reject);
    server.once("exit", (code) =>
      reject(Error("Server exited " + code + " " + errors)),
    );
  });
  return {
    server,
    ready: Promise.race([
      listening,
      delay(18000, null, { ref: false }).then(() => {
        throw Error("Startup timeout " + errors);
      }),
    ]),
  };
}
const registry = path.join(dir, "crane");
await writeFile(registry, `#!/bin/sh
case "$1" in
  export) echo "$5" > "$(dirname "$0")/exported-image"; tar -cf - -T /dev/null ;;
  digest) echo sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa ;;
  config) echo '{"os":"linux","architecture":"amd64","config":{"Entrypoint":["/bin/busybox"],"Cmd":["cat"],"Env":["LANG=C"],"WorkingDir":"/tmp"}}' ;;
  *) exit 1 ;;
esac
`, {mode:0o700});
const packer = path.join(dir,"packer");
await writeFile(packer,"#!/bin/sh\ncat\n",{mode:0o700});
const configured = startStudio({
  HACKMAN_REPOSITORY_CI_ORIGIN: "https://runner.example.test/",
  PLAYLET_ROOTFS_TOOL: packer,
  HACKMAN_CRANE: registry,
  PLAYLET_CRANE: registry,
  HACKMAN_IMAGE_GOVERNANCE: path.join(crate, "../../deploy/lab/sandbox-governance.yaml"),
  HACKMAN_DATA: dir,
  HACKMAN_SERVICE_IMAGES: path.join(dir,"catalog"),
  HACKMAN_GOVERNANCE: path.join(crate,"../../deploy/lab/sandbox-governance.yaml"),
  HACKMAN_OPENSHELL: gateway,
});
const offline = startStudio({ HACKMAN_DATA: path.join(dir, "offline") });
let browser;
try {
  const [base, offlineBase] = await Promise.all([
    configured.ready,
    offline.ready,
  ]);
  async function api(p, method = "GET", body) {
    const res = await fetch(base + "/api/" + p, {
      method,
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    const data = await res.json();
    assert.ok(res.ok, JSON.stringify(data));
    return data;
  }
  const launch = async (id, variables = {}) =>
    (await api("runs", "POST", { model_id: id, version: 1, variables })).id;
  const run = async (id) => (await api("runs/" + id)).run;
  async function until(id, predicate) {
    for (let i = 0; i < 80; i++) {
      const r = await run(id);
      if (predicate(r)) return r;
      await delay(75);
    }
    throw Error(JSON.stringify(await run(id)));
  }
  browser = await chromium.launch({
    ...(process.env.CHROME
      ? { executablePath: process.env.CHROME }
      : existsSync(chromium.executablePath())
        ? {}
        : { channel: "chrome" }),
    headless: true,
  });
  const context = await browser.newContext({
    viewport: { width: 1440, height: 900 },
  });
  const page = await context.newPage();
  page.setDefaultTimeout(7000);
  const faults = [];
  page.on("pageerror", (e) => faults.push(e.message));
  await page.goto(base);
  await page.waitForURL("**/ci/");
  assert.equal(await page.getByRole("link", {name:"Repositories",exact:true}).getAttribute("href"),"https://runner.example.test/repositories");
  assert.equal(await page.getByRole("link", {name:"Repository runs"}).getAttribute("href"),"https://runner.example.test/runs");
  await page.getByRole("heading", { name: "Workflow runs" }).waitFor();
  await page.getByRole("button", { name: "Upload workflow" }).waitFor();
  const fixtureTimes = (seconds) => [
    {name:"build",phase:"parallel",state:"Passed",started:10,finished:10+seconds},
    {name:"test",phase:"parallel",state:"Passed",started:11,finished:10+seconds},
    {name:"runner lost",phase:"sequential",state:"Passed",started:10+seconds,finished:140+seconds},
    {name:"broker restart",phase:"sequential",state:"Passed",started:140+seconds,finished:160+seconds},
  ];
  await page.route("**/ci/qualification", route => route.fulfill({json:{
    status:"Completed", inventory:fixtureTimes(10).map(c => c.name),
    pools:{stock:{cases:fixtureTimes(20)},playlet:{cases:fixtureTimes(10)}}
  }}));
  await page.getByRole("link", { name: "Runner conformance" }).click();
  await page.getByText("Fixture times include waiting for a runner, sandbox setup, and job execution.").waitFor();
  assert.equal(await page.getByRole("columnheader", {name:"Elapsed", exact:true}).count(), 2);
  const footer = page.locator("tfoot");
  await footer.getByText("Parallel fixtures").waitFor();
  const times = async label => footer.getByRole("row", {name:new RegExp(label)}).locator("td:nth-child(odd)").allTextContents();
  await footer.getByText("20.0 s", {exact:true}).waitFor();
  assert.deepEqual(await times("Parallel fixtures"), ["20.0 s","10.0 s"]);
  assert.deepEqual(await times("Sequential fixtures"), ["2m 30s","2m 30s"]);
  assert.deepEqual(await times("First fixture to last"), ["2m 50s","2m 40s"]);
  await page.getByRole("link", { name: "BPMN studio" }).click();
  await page.getByRole("link", { name: "Executions", exact: true }).click();
  await page
    .getByText("Start a published model to see its executions here.")
    .waitFor();
  await page.goto(offlineBase + "/models/triage");
  await page.getByRole("button", { name: "Run", exact: true }).click();
  const routes = page.getByLabel("Execution path");
  assert.ok(await routes.locator('option[value="agent"]').isDisabled());
  await page.getByText(/No worker is registered/).first().waitFor();
  await routes.selectOption("human");
  await page.getByRole("button", { name: "Start execution" }).click();
  await page.getByRole("button", { name: /Review ·/ }).waitFor();
  const offlineJob = await fetch(offlineBase+"/api/runs", {method:"POST",headers:{"Content-Type":"application/json"},body:JSON.stringify({model_id:"triage",variables:{route:"native",text:"no host fallback"}})});
  assert.ok(offlineJob.ok);
  const unbound = (await offlineJob.json()).id;
  await page.goto(offlineBase+"/executions/"+unbound);
  await page.locator("#properties .status").filter({hasText:"Incident"}).waitFor();
  await page.goto(offlineBase + "/models/triage");
  await page.getByRole("button", { name: "Run", exact: true }).click();
  await page.getByRole("button", { name: "Edit as JSON" }).click();
  await page.getByLabel("Input variables (JSON)").fill('{"route":"agent"}');
  await page.getByRole("button", { name: "Start execution" }).click();
  await page
    .locator("#dialog-error")
    .getByText(/Choose an available path/)
    .waitFor();
  await page.getByRole("button", { name: "Cancel" }).click();
  const denied = await fetch(base + "/api/runs", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      model_id: "triage",
      version: 1,
      variables: { route: "native" },
    }),
  });
  assert.equal(denied.status, 422);
  assert.match((await denied.json()).error, /text/);
  assert.deepEqual(await api("runs"), []);
  const direct = await launch("triage", {
      route: "native",
      text: "hello world",
    }),
    done = await until(direct, (r) => r.status === "Completed");
  assert.equal(done.variables.summary, "2 words · 11 characters");
  assert.ok(
    done.events.some((e) => e.node === "native"),
    "native event missing",
  );
  assert.equal((await readFile(path.join(dir,"calls"),"utf8")).trim(),"create\ndelete");
  await writeFile(path.join(dir,"calls"),"");
  const agent = await launch("triage", { route: "agent", text: "hello" });
  await until(agent, (r) => r.status === "Completed");
  assert.equal(
    JSON.parse(await readFile(path.join(dir, "input"), "utf8")).input.variables.variables
      .text,
    "hello",
  );
  assert.deepEqual(
    (await readFile(path.join(dir, "calls"), "utf8")).trim().split("\n"),
    ["create", "delete"],
  );
  const parallel = await launch("parallel-review");
  const waiting = await until(
    parallel,
    (r) => r.reviews.length === 1 && r.signals.length === 1,
  );
  await api("runs/" + parallel + "/review", "POST", {
    task: waiting.reviews[0].task,
    note: "Reviewed",
  });
  let parked = await until(parallel, (r) => r.status === "Parked");
  assert.ok(parked.active.includes("join"));
  await api("runs/" + parallel + "/signal", "POST", {
    task: parked.signals[0].task,
    note: "Confirmed",
  });
  await until(parallel, (r) => r.status === "Completed");
  const caseId = await launch("case-review");
  const c = await until(caseId, (r) => r.reviews.length);
  await api("runs/" + caseId + "/review", "POST", {
    task: c.reviews[0].task,
    note: "",
  });
  await until(caseId, (r) => r.status === "Completed");
  await page.goto(base + "/models/triage");
  await page.getByRole("button", { name: "Validate", exact: true }).click();
  await page.getByText("Niro validated this model.").waitFor();
  const tile = page.getByTitle("Place Parallel fork");
  const target = page.locator("#canvas");
  const old = await page.locator(".djs-shape").count();
  await tile.dragTo(target, { targetPosition: { x: 150, y: 95 } });
  assert.ok(
    (await page.locator(".djs-shape").count()) > old,
    "drag did not add a parallel gateway",
  );
  await page.getByRole("button", { name: "Undo", exact: true }).click();
  assert.equal(await page.locator(".djs-shape").count(), old);
  await page.getByRole("button", { name: "Save draft" }).click();
  await page.getByText("Draft saved.", { exact: true }).waitFor();
  await page.goto(base + "/models/case-review");
  await page.locator('[data-element-id="assess"]').first().click();
  await page.getByLabel("Name", { exact: true }).fill("Edited review");
  await page.getByLabel("Name", { exact: true }).press("Tab");
  await page.getByRole("button", { name: "Save draft" }).click();
  await page.getByText("Draft saved.", { exact: true }).waitFor();
  assert.match((await api("models/case-review")).model.xml, /Edited review/);
  const source =
    "name: Ship sample\njobs:\n  build:\n    runs-on: test\n    steps: [{run: echo build}]\n  verify:\n    needs: build\n    runs-on: test\n    steps: [{run: echo verify}]\n";
  await page.getByRole("button", { name: "Import workflow" }).click();
  const chooser = page.waitForEvent("filechooser");
  await page.getByLabel("Workflow file").click();
  await (
    await chooser
  ).setFiles({
    name: "ship.yaml",
    mimeType: "text/yaml",
    buffer: Buffer.from(source),
  });
  await page.getByRole("button", { name: "Import as BPMN" }).click();
  await page.getByRole("heading", { name: "Ship sample" }).waitFor();
  await page.getByRole("button", { name: "Publish", exact: true }).click();
  await page.getByText("Published version 1.").waitFor();
  const modelId = new URL(page.url()).pathname.split("/").pop();
  const imported = await api("models/" + modelId);
  assert.match(imported.model.xml, /BPMNDiagram/);
  assert.match(imported.model.xml, /echo verify/);
  await page.getByRole("button", { name: "Run", exact: true }).click();
  await page
    .getByLabel("Input variables (JSON)")
    .fill(JSON.stringify({ ref: "sample" }));
  await page.getByRole("button", { name: "Start execution" }).click();
  await page.waitForURL("**/executions/*");
  await page
    .locator("#properties .status")
    .filter({ hasText: "Completed" })
    .waitFor();
  const sent = JSON.parse(await readFile(path.join(dir, "input"), "utf8"));
  assert.equal(sent.input.variables.job.key, "verify");
  assert.deepEqual(sent.input.variables.event, { ref: "sample" });
  assert.equal(await page.locator(".task-output").count(), 2);
  const streamId = await launch(modelId,{live_test:true,custom_result:JSON.stringify({status:"failure"})});
  const ci = await context.newPage();
  await ci.goto(base + "/ci/builds/" + streamId);
  const firstStep = ci.locator(".ci-step").filter({hasText:"first live line"}).first();
  await firstStep.waitFor();
  assert.equal(await firstStep.locator(".ci-state").textContent(),"Running");
  assert.equal((await run(streamId)).status,"Running");
  await ci.reload();
  await firstStep.waitFor();
  await writeFile(path.join(dir,"release-stream"),"yes");
  await until(streamId, r => r.status === "Completed");
  await ci.locator(".ci-run-meta [data-state=Succeeded]").waitFor();
  const archivedBuild = (await api("ci/builds")).find(build => build.id === streamId);
  assert.equal(archivedBuild.ci_status, "Succeeded");
  assert.deepEqual(archivedBuild.failed_steps, []);
  const home = await context.newPage();
  await home.goto(base);
  await home.getByRole("combobox", {name:"Select workflow"}).selectOption(modelId);
  await home.waitForURL("**/ci/?workflow=" + modelId);
  await home.getByRole("link", {name:"Open workflow", exact:true}).waitFor();
  await home.locator('a[href="/ci/builds/' + streamId + '"]').click();
  await home.getByRole("link", {name:"BPMN execution"}).click();
  await home.waitForURL("**/executions/" + streamId);
  await home.close();
  const address = base + "/api/ci/builds/" + streamId + "/events";
  const stream = await (await fetch(address)).text();
  const ids = [...stream.matchAll(/^id: ?(\d+)/gm)].map(row=>row[1]);
  assert.ok(ids.length >= 6);
  const resumed = await (await fetch(address,{headers:{"Last-Event-ID":ids.at(-2)}})).text();
  assert.deepEqual([...resumed.matchAll(/^id: ?(\d+)/gm)].map(row=>row[1]),[ids.at(-1)]);
  assert.match(resumed,/event: complete/);
  await ci.getByRole("link",{name:"BPMN execution"}).click();
  await ci.waitForURL("**/executions/"+streamId);
  await ci.close();
  await page.getByRole("button", { name: "Import workflow" }).click();
  await page.getByLabel("GitHub Actions YAML").fill("jobs: {}");
  await page.getByRole("button", { name: "Import as BPMN" }).click();
  await page
    .locator("#dialog-error")
    .getByText(/no jobs/)
    .waitFor();
  await page.getByLabel("Workflow file").setInputFiles({
    name: "paste.yml",
    mimeType: "text/yaml",
    buffer: Buffer.from(source),
  });
  await page.waitForFunction(
    (expected) =>
      document.querySelector("#fields textarea")?.value === expected,
    source,
  );
  await page
    .getByLabel("GitHub Actions YAML")
    .fill(source.replace("Ship sample", "Paste sample"));
  await page.getByRole("button", { name: "Import as BPMN" }).click();
  await page.getByRole("heading", { name: "Paste sample" }).waitFor();
  await page.locator('.djs-shape[data-element-id="job0"] .djs-hit-all').click();
  await page.getByRole("heading", { name: "Job steps" }).waitFor();
  await page.getByText("echo build", { exact: true }).waitFor();
  const manual = await launch("triage", { route: "human" });
  await page.goto(base + "/executions/" + manual);
  await page.getByRole("button", { name: /Review ·/ }).click();
  await page.getByLabel("Review note").fill("Looks good");
  await page.getByRole("button", { name: "Complete", exact: true }).click();
  await page
    .locator("#properties .status")
    .filter({ hasText: "Completed" })
    .waitFor();
  try {
    await browserFlows({ page, base, api });
    await codeRegistryFlows({ page, base, api, until, dir });
  } catch (e) {
    console.error(
      "Browser state:",
      await page.locator("#feedback").textContent(),
      await page.locator("#properties").innerText(),
      faults,
    );
    throw e;
  }
  assert.deepEqual(faults, []);
  console.log(
    "Passed sandboxed services, human, CMMN, fork/join and parked waits, browser drag/undo/save, GHA import/publish/execute.",
  );
} finally {
  await browser?.close();
  await Promise.all(
    [configured, offline].map(async ({ server }) => {
      if (server.exitCode !== null || server.signalCode) return;
      const exited = once(server, "exit");
      server.kill();
      await exited;
    }),
  );
  await rm(dir, { force: true, recursive: true });
}
