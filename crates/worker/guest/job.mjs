// This process and every child command run inside the same disposable guest.
import fs from "node:fs";
import { createHash } from "node:crypto";
import path from "node:path";
import { spawn, spawnSync } from "node:child_process";
import { truthy } from "@actions/expressions/result";
import { parse } from "yaml";
import { Lexer, Parser, Evaluator, data } from "@actions/expressions";

const request = JSON.parse(fs.readFileSync(0, "utf8"));
const managed = process.argv.includes("--command");
const job = managed ? request.job : request;
const state = managed ? request.state : undefined;
const workspace = process.env.GITHUB_WORKSPACE || "/sandbox";
const tempParent = process.env.RUNNER_TEMP || "/tmp";
if (!path.isAbsolute(workspace) || !path.isAbsolute(tempParent))
  throw Error("Runner workspace and temporary directory must be absolute");
fs.mkdirSync(tempParent, {recursive: true});
const runnerTemp = state?.runnerTemp ?? fs.mkdtempSync(path.join(tempParent, "gha-"));
const home = path.join(runnerTemp, "home");
for (const dir of [workspace, home]) fs.mkdirSync(dir, { recursive: true });

const records = state?.records ?? [];
const posts = state?.posts ?? [];
const continuation = state ?? job.continuation;
let failed = continuation?.failed ?? false;
let unsupported = state?.unsupported ?? false;

function contextValue(v) {
  if (v?.t === 2)
    return Object.fromEntries(v.d.map(({ k, v }) => [k, contextValue(v)]));
  if (v?.t === 1) return v.a.map(contextValue);
  return v;
}
const ctx = Object.fromEntries(
  Object.entries(job.contextData).map(([k, v]) => [k, contextValue(v)]),
);
ctx.github.workspace = workspace;
ctx.runner = {...ctx.runner, temp: runnerTemp, os: "Linux"};
ctx.secrets = Object.fromEntries(
  Object.entries(job.variables)
    .filter(([, v]) => v.isSecret)
    .map(([k, v]) => [k, v.value]),
);
ctx.steps = Object.assign(Object.create(null), continuation?.steps);
const masks = new Set(Object.values(ctx.secrets).filter(Boolean));
for (const secret of continuation?.masks || []) masks.add(secret);
const maskJournal = path.join(runnerTemp, "step-masks.jsonl");
let maskOffset = 0;
function refreshMasks() {
  if (!managed) return;
  const fd = fs.openSync(maskJournal, "r");
  try {
    const length = fs.fstatSync(fd).size - maskOffset;
    if (!length) return;
    const bytes = Buffer.alloc(length);
    fs.readSync(fd, bytes, 0, length, maskOffset);
    for (const line of bytes.toString("utf8").trimEnd().split("\n"))
      masks.add(JSON.parse(line));
    maskOffset += length;
  } finally { fs.closeSync(fd); }
}
if (managed && !state) fs.writeFileSync(maskJournal, "", {flag:"wx", mode:0o600});
refreshMasks();
function registerMask(text) {
  if (!text || masks.has(text)) return;
  if (managed) fs.appendFileSync(maskJournal, JSON.stringify(text) + "\n");
  masks.add(text);
}
const environment = {
  PATH: "/usr/local/bin:/usr/bin:/bin",
  HOME: home,
  CI: "true",
  GITHUB_ACTIONS: "true",
  GITHUB_WORKSPACE: workspace,
  RUNNER_TEMP: runnerTemp,
  RUNNER_OS: "Linux",
  GITHUB_EVENT_PATH: path.join(runnerTemp,"event.json"),
};
// External programs use the proxy and trust bundle installed by the sandbox.
for (const key of ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY",
                   "http_proxy", "https_proxy", "all_proxy", "no_proxy",
                   "SSL_CERT_FILE", "SSL_CERT_DIR", "NODE_EXTRA_CA_CERTS",
                   "CURL_CA_BUNDLE", "GIT_SSL_CAINFO", "REQUESTS_CA_BUNDLE"]) {
  if (process.env[key]) environment[key] = process.env[key];
}
// The operator can provision a private Docker engine for the job at a non-default socket.
for (const key of ["DOCKER_HOST", "DOCKER_TLS_VERIFY", "DOCKER_CERT_PATH"])
  if (process.env[key]) environment[key] = process.env[key];
Object.assign(environment, job.runtimeEnv);
for (const name of ["ACTIONS_RUNTIME_TOKEN", "ACTIONS_ID_TOKEN_REQUEST_TOKEN"])
  if (environment[name]) masks.add(environment[name]);
if (job.gitMirror) {
  const { from, to } = job.gitMirror;
  environment.GIT_CONFIG_COUNT = "1";
  environment.GIT_CONFIG_KEY_0 = "url." + to + ".insteadOf";
  environment.GIT_CONFIG_VALUE_0 = from;
}
for (const key of [
  "sha",
  "ref",
  "repository",
  "repository_owner",
  "actor",
  "event_name",
  "server_url",
  "workflow",
  "run_id",
  "job",
]) {
  if (ctx.github[key] != null)
    environment["GITHUB_" + key.toUpperCase()] = String(ctx.github[key]);
}
if (!state) fs.writeFileSync(
  environment.GITHUB_EVENT_PATH,
  JSON.stringify(ctx.github.event),
);
const functions = new Map(
  Object.entries({
    success: () => !failed,
    failure: () => failed,
    always: () => true,
    cancelled: () => false,
  }).map(([name, fn]) => [
    name,
    { name, minArgs: 0, maxArgs: 0, call: () => new data.BooleanData(fn()) },
  ]),
);

// GitHub hashes the binary digest of each matching file, in file-name order.
functions.set("hashfiles", {
  name: "hashFiles", minArgs: 1, maxArgs: 255,
  call: (...patterns) => {
    const selected = new Set();
    for (const input of patterns) {
      const pattern = input.coerceString();
      const exclude = pattern.startsWith("!");
      const glob = exclude ? pattern.slice(1) : pattern;
      if (path.isAbsolute(glob) || glob.split("/").includes(".."))
        throw Error("hashFiles requires a workspace-relative pattern");
      for (const file of fs.globSync(glob, {cwd: workspace})) {
        if (exclude) selected.delete(file);
        else selected.add(file);
      }
    }
    const digest = createHash("sha256"), buffer = Buffer.alloc(64 * 1024);
    let count = 0;
    for (const file of [...selected].sort()) {
      const real = fs.realpathSync(path.join(workspace, file));
      if (!real.startsWith(workspace + "/") || !fs.statSync(real).isFile()) continue;
      const hash = createHash("sha256");
      const fd = fs.openSync(real, "r");
      try {
        let n;
        while ((n = fs.readSync(fd, buffer)) > 0) hash.update(buffer.subarray(0, n));
      } finally { fs.closeSync(fd); }
      digest.update(hash.digest());
      count++;
    }
    return new data.StringData(count ? digest.digest("hex") : "");
  }
});

function evaluate(source) {
  const ast = new Parser(new Lexer(source).lex().tokens, Object.keys(ctx), [
    ...functions.values(),
  ]).parse();
  return new Evaluator(
    ast,
    JSON.parse(JSON.stringify(ctx), data.reviver),
    functions,
  ).evaluate();
}
function value(v) {
  if (v?.type === 3) return evaluate(v.expr).coerceString();
  if (v?.type === 1) return v.seq.map(value);
  if (v?.type === 2) {
    const result = Object.create(null);
    const keys = new Set();
    function add(key, item) {
      const folded = key.toUpperCase();
      if (keys.has(folded)) throw Error(`Duplicate Actions mapping key: ${key}`);
      keys.add(folded);
      result[key] = item;
    }
    for (const entry of v.map) {
      if (entry.key?.type !== 4) {
        add(value(entry.key), value(entry.value));
        continue;
      }
      if (entry.value?.type === 2) {
        for (const [key, item] of Object.entries(value(entry.value))) add(key, item);
      } else {
        const inserted = entry.value?.type === 3 && evaluate(entry.value.expr);
        if (!(inserted instanceof data.Dictionary)) throw Error("insert requires a mapping");
        for (const {key, value: item} of inserted.pairs()) add(key, expressionValue(item));
      }
    }
    return result;
  }
  return v;
}
// An inserted dictionary contributes data. Its strings are never parsed as templates.
function expressionValue(item) {
  if (item instanceof data.Array) return item.values().map(expressionValue);
  if (item instanceof data.Dictionary)
    return Object.fromEntries(item.pairs().map(({key, value}) => [key, expressionValue(value)]));
  return item.coerceString();
}
function template(s) {
  return String(s).replace(/\$\{\{\s*(.*?)\s*\}\}/gs, (_, expr) =>
    evaluate(expr).coerceString(),
  );
}
function mask(log) {
  refreshMasks();
  for (const secret of masks) log = log.replaceAll(secret, "***");
  return log;
}
// The managed caller supplies a separate descriptor for masked step events.
const live = process.argv.includes("--progress");
let logBytes = 0;
let logLines = 0;
function event(record) {
  if (live) fs.writeSync(3, JSON.stringify(record) + "\n");
}
function logLine(channel, line) {
  if (line.startsWith("::add-mask::")) {
    const value = line.slice(12).replace(/\r?\n$/, "").replaceAll("%0A","\n").replaceAll("%0D","\r").replaceAll("%25","%");
    registerMask(value);
    return;
  }
  let text = mask(line);
  for (const secret of masks) {
    if (secret.includes("\n")) for (const part of secret.split(/\r?\n/).filter(Boolean))
      text = text.replaceAll(part, "***");
  }
  if (logBytes > 192 * 1024 || logLines >= 1000) return;
  logBytes += Buffer.byteLength(text);
  logLines++;
  if (logBytes > 192 * 1024 || logLines === 1000) {
    event({type:"log", channel, text:"[Live output limit reached]"});
    return;
  }
  // Each record fits through the guest console, including JSON escaping.
  for (let start = 0; start < text.length;) {
    let end = Math.min(start + 400, text.length);
    if (end < text.length && /[\uD800-\uDBFF]/.test(text[end-1])) end--;
    event({type:"log", channel, text:text.slice(start, end)});
    start = end;
  }
}
let stepDeadline;
async function liveCommand(argv, cwd, env) {
  const remaining = stepDeadline === undefined ? undefined : stepDeadline - Date.now();
  if (remaining !== undefined && remaining <= 0) return {status:1, log:"Step timed out"};
  const child = spawn(argv[0], argv.slice(1), {cwd, env, detached:remaining !== undefined, stdio:["ignore","pipe","pipe"]});
  let log = "", stdout = "", size = 0, error = "";
  const timer = remaining === undefined ? undefined : setTimeout(() => {
    if (!child.pid) return;
    error = "Step timed out";
    try { process.kill(-child.pid, "SIGKILL"); } catch (e) { if (e.code !== "ESRCH") throw e; }
  }, Math.min(remaining, 2147483647));
  for (const channel of ["stdout","stderr"]) {
    let pending = "";
    child[channel].setEncoding("utf8").on("data", chunk => {
      size += Buffer.byteLength(chunk);
      if (size > 1024 * 1024) {
        error = "Step output exceeded 1 MiB";
        child.kill("SIGKILL");
        return;
      }
      log += chunk;
      if (channel === "stdout") stdout += chunk;
      pending += chunk;
      let end;
      while ((end = pending.indexOf("\n")) !== -1) {
        logLine(channel,pending.slice(0,end+1));
        pending = pending.slice(end+1);
      }
    }).on("end", () => { if (pending) logLine(channel,pending); });
  }
  child.on("error", cause => { error = cause.message; });
  const status = await new Promise(resolve => child.once("close", resolve));
  clearTimeout(timer);
  return {status:error ? 1 : status ?? 1, log:log + error, stdout};
}
async function execute(argv, cwd, env) {
  if (live || stepDeadline !== undefined) return liveCommand(argv, cwd, env);
  const child = spawnSync(argv[0], argv.slice(1), {
    cwd,
    env,
    encoding: "utf8",
    maxBuffer: 1024 * 1024,
  });
  return {
    status: child.status ?? 1,
    stdout: child.stdout || "",
    log:
      (child.stdout || "") +
      (child.stderr || "") +
      (child.error?.message || ""),
  };
}
function fileCommands(file) {
  const lines = fs
    .readFileSync(file, "utf8")
    .replaceAll("\r\n", "\n")
    .split("\n");
  const values = Object.create(null);
  for (let i = 0; i < lines.length; i++) {
    if (!lines[i]) continue;
    const match = /^([\w.-]+)(<<|=)(.*)$/.exec(lines[i]);
    if (!match) throw Error("Malformed Actions file command");
    const [, name, kind, initial] = match;
    if (kind === "=") values[name] = initial;
    else {
      const end = lines.indexOf(initial, i + 1);
      if (end < 0) throw Error("Unterminated Actions file command");
      values[name] = lines.slice(i + 1, end).join("\n");
      i = end;
    }
  }
  return values;
}
function commands() {
  const dir = fs.mkdtempSync(path.join(runnerTemp,"commands-"));
  return Object.fromEntries(
    ["OUTPUT", "ENV", "PATH", "STATE", "STEP_SUMMARY"].map((key) => {
      const file = path.join(dir, key);
      fs.writeFileSync(file, "");
      return ["GITHUB_" + key, file];
    }),
  );
}
function unsup(reason) {
  unsupported = true;
  throw Error(reason);
}
function contained(root, file) {
  const real = fs.realpathSync(path.resolve(root, file));
  if (!real.startsWith(root + "/"))
    throw Error("Action path escapes its directory");
  return real;
}
// Separate quoted arguments without executing shell substitutions.
function containerArgs(input) {
  const args = [];
  let word = "", quote = "", started = false;
  for (let i = 0; i < input.length; i++) {
    const ch = input[i];
    if (ch === "\\" && quote !== "'" && i + 1 < input.length) {
      word += input[++i];
    } else if (quote) {
      if (ch === quote) quote = "";
      else word += ch;
    } else if (ch === "'" || ch === '"') {
      quote = ch;
    } else if (/\s/.test(ch)) {
      if (started) args.push(word);
      started = false;
      word = "";
      continue;
    } else {
      word += ch;
    }
    started = true;
  }
  if (quote) throw Error("Unclosed quote in container action args");
  if (started) args.push(word);
  return args;
}
const needsContainers = Boolean(job.jobContainer || job.jobServiceContainers);
const serviceIds = state?.serviceIds ?? [];
const networkName = "gha-" + job.jobId;
let networkCreated = state?.networkCreated ?? false;
let jobContainerId = state?.jobContainerId;
let setupError = state?.setupError;
async function docker(args, env = environment) {
  const result = await execute(["docker", ...args], workspace, env);
  if (result.status !== 0) throw Error(result.log || "Docker command failed");
  return result.stdout.trim();
}
async function startJobContainers() {
  await docker(["network", "create", networkName]);
  networkCreated = true;
  ctx.job = {...ctx.job, services:{}};
  const services = value(job.jobServiceContainers) || {};
  for (const [alias, spec] of [...Object.entries(services), ...(job.jobContainer ? [[null,value(job.jobContainer)]] : [])]) {
    const definition = typeof spec === "string" ? {image:spec} : spec;
    if (!definition.image && alias !== null) continue;
    if (!definition.image || definition.image.startsWith("-")) throw Error("Invalid container image");
    const args = ["create", "--network",networkName];
    if (alias !== null) args.push("--network-alias",alias);
    for (const port of definition.ports || []) args.push("-p",String(port));
    for (const volume of definition.volumes || []) args.push("-v",volume);
    if (definition.options) args.push(...containerArgs(definition.options));
    const env = {...environment, ...definition.env};
    for (const name of Object.keys(definition.env || {})) args.push("-e",name);
    if (definition.credentials) {
      const {username,password} = definition.credentials;
      if (!username || !password) throw Error("Container registry credentials require username and password");
      const server = definition.image.split("/")[0];
      const registry = definition.image.includes("/") && (server.includes(".") || server.includes(":") || server === "localhost") ? server : "docker.io";
      const login = spawnSync("docker",["login",registry,"-u",username,"--password-stdin"],{env:environment,input:password+"\n",encoding:"utf8"});
      if (login.status !== 0) throw Error("Container registry authentication failed");
    }
    if (alias === null) {
      for (const dir of [workspace, runnerTemp]) args.push("-v",dir+":"+dir);
      for (const node of ["node20","node24"]) {
        const src = "/usr/local/bin/"+node;
        args.push("-v",src+":"+src+":ro");
      }
      args.push("--workdir",workspace,"--entrypoint","tail");
    }
    // Pull explicitly so progress on stderr cannot be mistaken for the container ID.
    if ((await execute(["docker","image","inspect",definition.image],workspace,environment)).status !== 0)
      await docker(["pull",definition.image]);
    args.push(definition.image);
    if (alias === null) args.push("-f","/dev/null");
    const id = await docker(args,env);
    if (alias === null) jobContainerId = id;
    else serviceIds.push(id);
    await docker(["start",id]);
    if (alias !== null) {
      const ports = JSON.parse(await docker(["inspect","--format","{{json .NetworkSettings.Ports}}",id])) || {};
      ctx.job.services[alias] = {id,network:networkName,ports:Object.fromEntries(Object.entries(ports).filter(([,v])=>v?.length).map(([p,v])=>[p.split("/")[0],v[0].HostPort]))};
    } else ctx.job.container = {id,network:networkName};
  }
  for (const id of serviceIds) {
    const until = Date.now()+90000;
    for (;;) {
      const state = JSON.parse(await docker(["inspect","--format","{{json .State}}",id]));
      if (!state.Running) throw Error("Service container exited during startup");
      if (!state.Health || state.Health.Status === "healthy") break;
      if (state.Health.Status !== "starting" || Date.now() >= until) throw Error("Service container health check failed");
      await new Promise(resolve=>setTimeout(resolve,1000));
    }
  }
}
async function executeStep(argv,cwd,env) {
  if (!jobContainerId) return execute(argv,cwd,env);
  const vars = Object.keys(env).flatMap(name=>["-e",name]);
  return execute(["docker","exec","--workdir",cwd,...vars,jobContainerId,...argv],workspace,env);
}

async function runContainer(image, entrypoint, actionArgs, env) {
  if (!image || image.startsWith("-")) throw Error("Invalid container action image");
  const workdir = "/github/workspace";
  const args = [
    "docker",
    "run",
    "--rm",
    "-v",
    workspace + ":" + workdir,
    "-w",
    workdir,
  ];
  if (networkCreated) args.push("--network",networkName);
  const containerEnv = { ...env, GITHUB_WORKSPACE: workdir };
  for (const file of [
    "GITHUB_OUTPUT",
    "GITHUB_ENV",
    "GITHUB_PATH",
    "GITHUB_STEP_SUMMARY",
    "GITHUB_STATE",
    "GITHUB_EVENT_PATH",
  ]) {
    args.push("-v", env[file] + ":" + env[file]);
  }
  for (const name of Object.keys(containerEnv))
    if (!["HOME", "PATH"].includes(name)) args.push("-e", name);
  if (entrypoint) args.push("--entrypoint", entrypoint);
  return execute(
    [...args, image, ...actionArgs],
    workspace,
    containerEnv,
  );
}
function actionReference(uses) {
  if (uses.startsWith("docker://")) return {type:"containerRegistry", image:uses.slice(9)};
  if (uses.startsWith("./")) return {repositoryType:"self",path:uses.slice(2)};
  const match = /^([^/@]+\/[^/@]+)(?:\/([^@]+))?@(.+)$/.exec(uses);
  if (!match) throw Error("Invalid action reference " + uses);
  return {repositoryType:"GitHub",name:match[1],path:match[2],ref:match[3]};
}
async function actionMetadata(ref) {
  let dir, repository = workspace;
  if (ref.repositoryType === "self") dir = contained(workspace, ref.path);
  else if (ref.repositoryType === "GitHub") {
    const key = ref.name + "@" + ref.ref;
    const info = job.actions?.[key];
    if (!info) throw Error("Missing pinned action " + key);
    let base = path.join(runnerTemp,"action-" + info.resolvedSha);
    if (!/^[0-9a-f]{40,64}$/.test(info.resolvedSha))
      throw Error("Invalid action revision");
    if (job.bundledActions && fs.existsSync("/opt/actions/repositories/" + info.resolvedSha))
      base = "/opt/actions/repositories/" + info.resolvedSha;
    if (!fs.existsSync(base)) {
      if (!info.tarballUrl) throw Error("Action was not installed in the CI image: " + key);
      const staging = fs.mkdtempSync(path.join(runnerTemp, "fetch-"));
      const archive = path.join(staging, "action.tgz");
      const tree = path.join(staging, "tree");
      try {
        fs.mkdirSync(tree);
        for (const args of [
          ["curl", "--fail", "--silent", "--show-error", "--location", "--max-time", "60", "--output", archive, info.tarballUrl],
          ["tar", "-xzf", archive, "--strip-components=1", "-C", tree],
        ]) {
          const r = await execute(args, "/tmp", environment);
          if (r.status !== 0) throw Error("Could not prepare pinned action " + key + ": " + r.log);
        }
        try { fs.renameSync(tree, base); }
        catch (error) {
          // A concurrent step may already have installed this immutable revision.
          if (!["EEXIST","ENOTEMPTY"].includes(error.code)) throw error;
        }
      } finally { fs.rmSync(staging, {recursive:true, force:true}); }
    }
    repository = base;
    dir = ref.path ? contained(base, ref.path) : base;
  } else unsup("Unsupported action " + (ref.name || ref.image || ref.type));
  const manifest = ["action.yml", "action.yaml"].map((file) => path.join(dir, file)).find((file) => fs.existsSync(file));
  if (!manifest) throw Error("Missing action metadata");
  const metadata = parse(fs.readFileSync(manifest, "utf8"));
  // Subdirectory actions may share a compiled entrypoint with a sibling action.
  // Resolve relative to action.yml and keep the resolved file in this checkout.
  function entrypoint(file) {
    if (typeof file !== "string" || path.isAbsolute(file)) throw Error("Invalid action entrypoint");
    const root = fs.realpathSync(repository);
    const resolved = fs.realpathSync(path.resolve(dir,file));
    if (!resolved.startsWith(root + path.sep)) throw Error("Action entrypoint escapes its repository");
    return resolved;
  }
  return {dir, metadata, entrypoint};
}
async function action(step, inputs, env, record, depth = 0) {
  if (depth > 10) throw Error("Composite action nesting limit exceeded");
  const previous = ctx.inputs;
  try { return await runAction(step, inputs, env, record, depth); }
  finally {
    if (previous === undefined) delete ctx.inputs;
    else ctx.inputs = previous;
  }
}
async function runAction(step, inputs, env, record, depth) {
  const ref = step.reference;
  if (ref.type === "containerRegistry")
    return runContainer(ref.image, inputs.entrypoint, containerArgs(inputs.args || ""), env);
  const {dir, metadata, entrypoint} = await actionMetadata(ref);
  const runs = metadata.runs;
  ctx.inputs = Object.fromEntries(
    Object.entries(metadata.inputs || {}).map(([name, details]) => [
      name,
      inputs[name] ?? template(details.default ?? ""),
    ]),
  );
  Object.assign(ctx.inputs, inputs);
  if (runs.using === "composite") {
    const outerSteps = ctx.steps, previousEnv = ctx.env;
    ctx.steps = Object.create(null);
    let log = "", status = 0;
    try {
      for (const child of runs.steps) {
        if (child.if && !truthy(evaluate(String(child.if).replace(/^\s*\$\{\{(.*)\}\}\s*$/, "$1")))) continue;
        const files = commands();
        const childEnv = {...env, GITHUB_ACTION_PATH:dir, ...files};
        Object.assign(childEnv, Object.fromEntries(Object.entries(child.env || {}).map(([k,v]) => [k,template(v)])));
        ctx.env = childEnv;
        let result;
        if (child.uses) {
          const ref = actionReference(child.uses);
          const args = Object.fromEntries(Object.entries(child.with || {}).map(([k,v]) => [k,template(v)]));
          result = await action({reference:ref}, args, childEnv, record, depth+1);
        } else {
          result = await shell(template(child.run), child.shell, path.resolve(workspace, template(child["working-directory"] || ".")), childEnv);
        }
        log += result.log;
        const outcome = result.status === 0 ? "success" : "failure";
        if (child.id) ctx.steps[child.id] = {outputs:result.outputs || fileCommands(files.GITHUB_OUTPUT),outcome,conclusion:child["continue-on-error"] === true ? "success" : outcome};
        // File commands propagate to later steps and the caller; outputs stay scoped to this action.
        Object.assign(env, fileCommands(files.GITHUB_ENV));
        for (const key of ["GITHUB_ENV","GITHUB_PATH","GITHUB_STEP_SUMMARY"])
          fs.appendFileSync(env[key], fs.readFileSync(files[key]));
        const paths = fs.readFileSync(files.GITHUB_PATH,"utf8").trim();
        if (paths) env.PATH = paths.split("\n").reverse().join(":") + ":" + env.PATH;
        if (result.status !== 0 && child["continue-on-error"] !== true) {status = result.status; break;}
      }
      const outputs = Object.fromEntries(Object.entries(metadata.outputs || {}).map(([k,v]) => [k,template(v.value)]));
      return {status,log,outputs};
    } finally { ctx.steps = outerSteps; ctx.env = previousEnv; }
  }

  for (const [k, v] of Object.entries(ctx.inputs))
    env["INPUT_" + k.toUpperCase().replaceAll(" ", "_")] = String(v);
  if (runs.using === "docker") {
    let image;
    let log = "";
    if (runs.image.startsWith("docker://")) image = runs.image.slice(9);
    else {
      const dockerfile = entrypoint(runs.image);
      image = "brokkr-action-" + step.id.toLowerCase();
      const build = await execute(
        ["docker", "build", "--tag", image, "--file", dockerfile, dir],
        workspace,
        { ...env, DOCKER_BUILDKIT: "0" },
      );
      if (build.status !== 0) return build;
      log = build.log;
    }
    const result = await runContainer(image, runs.entrypoint, (runs.args || []).map(template), env);
    return { ...result, log: log + result.log };
  }
  if (!["node20", "node24"].includes(runs.using))
    unsup("Unsupported action runtime " + runs.using);
  if (runs.post)
    posts.push({
      node: "/usr/local/bin/" + runs.using,
      script: entrypoint(runs.post),
      condition:runs["post-if"] || "always()", recordId: record.id,
      env,
    });
  return executeStep(
    ["/usr/local/bin/" + runs.using, entrypoint(runs.main)],
    workspace,
    env,
  );
}
async function shell(script, shell, cwd, env) {
  const cmd = shell || (jobContainerId ? "sh" : "bash");
  if (!["sh", "bash"].includes(cmd) || (!jobContainerId && !fs.existsSync("/bin/" + cmd)))
    unsup("Unsupported shell " + cmd);
  return executeStep(
    [
      "/bin/" + cmd,
      ...(cmd === "bash" ? ["-o", "pipefail"] : []),
      "-ec",
      script,
    ],
    cwd,
    env,
  );
}
const jobEnv = Object.create(null);
for (const layer of job.environmentVariables || []) {
  ctx.env = {...jobEnv};
  Object.assign(jobEnv, value(layer));
}
Object.assign(jobEnv, continuation?.env);
const defaults =
  Object.assign({}, ...(job.defaults || []).map(value)).run || {};
// Published JavaScript actions can register a job setup hook. Each use owns its
// state, including when a job references the same action more than once.
const setup = new Map(state?.setup);
if (state) {
  ctx.job = state.jobContext;
  ctx.env = state.envContext;
}
async function prepareJob() {
  if (needsContainers) {
    ctx.env = {...environment,...jobEnv};
    try { await startJobContainers(); }
    catch (error) { setupError = mask(error.message); failed = true; }
  }
  for (const step of job.steps) {
    if (setupError || step.reference?.repositoryType !== "GitHub") continue;
    try {
      const {metadata, entrypoint} = await actionMetadata(step.reference);
      const {runs} = metadata;
      if (!runs.pre) continue;
      if (!["node20","node24"].includes(runs.using))
        throw Error("Unsupported pre-action runtime " + runs.using);
      ctx.env = {...environment, ...jobEnv};
      if (!truthy(evaluate(runs["pre-if"] || "always()"))) continue;
      const files = commands();
      const env = {...ctx.env, ...value(step.environment), ...files};
      const inputs = value(step.inputs) || {};
      for (const [key, spec] of Object.entries(metadata.inputs || {}))
        env["INPUT_" + key.toUpperCase().replaceAll(" ", "_")] = inputs[key] ?? template(spec.default ?? "");
      const result = await executeStep(["/usr/local/bin/" + runs.using, entrypoint(runs.pre)], workspace, env);
      Object.assign(jobEnv, fileCommands(files.GITHUB_ENV));
      const extra = fs.readFileSync(files.GITHUB_PATH, "utf8").trim();
      if (extra) jobEnv.PATH = extra.split("\n").reverse().join(":") + ":" + env.PATH;
      setup.set(step.id, {result, state:files.GITHUB_STATE});
      if (result.status !== 0) failed = true;
    } catch (error) {
      setup.set(step.id, {result:{status:1, log:error.message}});
      failed = true;
    }
  }
}
async function runStep(step, interrupted) {
  const index = job.steps.indexOf(step);
  const changes = {index, env:{}, paths:[]};
  const postStart = posts.length;
  const pre = setup.get(step.id);
  const record = { id: step.id, result: "Skipped", log: mask(pre?.result.log || "") };
  records[index] = record;
  try {
    ctx.env = { ...jobEnv, ...environment };
    if (interrupted === "cancel") {
      record.result = "Canceled";
      ctx.steps[step.contextName] = {outcome:"cancelled", conclusion:"cancelled", outputs:{}};
      return changes;
    }
    if (interrupted === "timeout") throw Error("Step timed out");
    if (setupError) throw Error(setupError);
    if (pre && pre.result.status !== 0) throw Error(pre.result.log);
    if (!truthy(evaluate(step.condition))) return changes;
    // Managed calls carry their deadline in the Playlet command scope.
    stepDeadline = !managed && step.timeoutInMinutes ? Date.now() + Number(value(step.timeoutInMinutes)) * 60000 : undefined;
    event({type:"started"});
    const files = commands();
    const env = {
      ...environment,
      ...jobEnv,
      ...value(step.environment),
      ...files,
    };
    if (pre?.state) {
      env.GITHUB_STATE = pre.state;
      for (const [key, val] of Object.entries(fileCommands(pre.state))) env["STATE_" + key] = val;
    }
    ctx.env = env;
    const inputs = value(step.inputs);
    const result =
      step.reference.type === "script"
        ? await shell(
            inputs.script,
            inputs.shell || defaults.shell,
            path.resolve(
              workspace,
              inputs.workingDirectory || defaults["working-directory"] || ".",
            ),
            env,
          )
        : await action(step, inputs, env, record);
    for (const line of result.log.split("\n"))
      if (line.startsWith("::add-mask::") && line.length > 12)
        registerMask(line.slice(12));
    record.log += mask(result.log);
    const ok = result.status === 0;
    record.result =
      ok || step.continueOnError === true ? "Succeeded" : "Failed";
    ctx.steps[step.contextName] = {
      outputs: result.outputs || fileCommands(files.GITHUB_OUTPUT),
      outcome: ok ? "success" : "failure",
      conclusion: record.result === "Succeeded" ? "success" : "failure",
    };
    changes.env = fileCommands(files.GITHUB_ENV);
    Object.assign(jobEnv, changes.env);
    const extra = fs.readFileSync(files.GITHUB_PATH, "utf8").trim();
    if (extra) {
      changes.paths = extra.split("\n").reverse();
      changes.basePath = env.PATH;
      jobEnv.PATH = [...changes.paths, env.PATH].join(":");
    }
    if (record.result === "Failed") failed = true;
  } catch (e) {
    record.result = step.continueOnError === true ? "Succeeded" : "Failed";
    if (record.result === "Failed") failed = true;
    ctx.steps[step.contextName] = {outcome:"failure", conclusion:record.result === "Failed" ? "failure" : "success", outputs:{}};
    record.log = mask(String(e.message));
    logLine("stderr", record.log + "\n");
  } finally {
    Object.assign(changes, {record, context:ctx.steps[step.contextName], posts:posts.slice(postStart), unsupported});
    event({type:"finished", state:record.result});
  }
  return changes;
}

function joinBackground(changes) {
  const step = job.steps[changes.index];
  if (!step?.background || records[changes.index] || changes.record.id !== step.id)
    throw Error("Unexpected background step result");
  records[changes.index] = changes.record;
  if (changes.context) ctx.steps[step.contextName] = changes.context;
  Object.assign(jobEnv, changes.env);
  if (changes.paths.length)
    jobEnv.PATH = [...changes.paths, jobEnv.PATH ?? changes.basePath].join(":");
  posts.push(...changes.posts);
  unsupported ||= changes.unsupported;
}

function controlStep(index) {
  const step = job.steps[index];
  const waited = job.steps.flatMap((prior, i) => {
    if (i >= index || !prior.background) return [];
    if (step.controlType === "wait-all")
      return (request.joined ?? []).some(result => result.index === i) ? [records[i]] : [];
    return step.stepIds.includes(prior.contextName) && records[i] ? [records[i]] : [];
  });
  let result = "Succeeded";
  if (step.controlType !== "cancel") {
    if (waited.some(record => record.result === "Canceled")) result = "Canceled";
    else if (waited.some(record => record.result === "Failed")) result = "Failed";
  }
  const outcome = {Failed:"failure", Succeeded:"success", Canceled:"cancelled"}[result];
  if (result === "Failed" && step.continueOnError) result = "Succeeded";
  records[index] = {id:step.id, result, log:""};
  ctx.steps[step.contextName] = {outcome, conclusion:result === "Succeeded" ? "success" : outcome, outputs:{}};
  failed ||= result === "Failed";
  event({type:"finished", state:result});
}
async function finishJob() {
  stepDeadline = undefined;
  failed ||= records.some(record => record.result === "Failed");
  for (const post of posts.reverse()) {
    if (!truthy(evaluate(post.condition))) continue;
    const env = { ...post.env };
    for (const [key, val] of Object.entries(fileCommands(env.GITHUB_STATE)))
      env["STATE_" + key] = val;
    const result = await executeStep([post.node, post.script], workspace, env);
    const record = records.find(r => r.id === post.recordId);
    record.log += mask(result.log);
    if (result.status !== 0) { failed = true; record.result = "Failed"; }
  }
  if (needsContainers) {
    for (const id of [jobContainerId,...serviceIds].filter(Boolean)) await docker(["rm","-f",id]);
    if (networkCreated) await docker(["network","rm",networkName]);
  }
  const outputs = value(job.jobOutputs) || {};
  for (const [k, v] of Object.entries(outputs))
    if (mask(String(v)) !== String(v)) delete outputs[k];
  return {
      done: true,
      records,
      ...(job.saveContinuation ? {continuation:{failed,steps:ctx.steps,env:jobEnv,masks:[...masks]}} : {}),
      outputs,
      unsupported,
      result: records.some(record => record.result === "Canceled") ? "Canceled" : failed ? "Failed" : "Succeeded",
  };
}

function checkpoint() {
  return {
    runnerTemp, records, posts, failed, unsupported, steps:ctx.steps, masks:[...masks],
    env:jobEnv, envContext:ctx.env, jobContext:ctx.job, setup:[...setup], setupError,
    networkCreated, serviceIds, jobContainerId,
  };
}

async function dispatch() {
  if (!managed) {
    await prepareJob();
    for (const step of job.steps) await runStep(step);
    return finishJob();
  }
  for (const changes of request.joined ?? []) joinBackground(changes);
  switch (request.command.kind) {
    case "prepare":
      if (state) throw Error("Unexpected state on job preparation");
      await prepareJob();
      break;
    case "timeout":
    case "cancel":
    case "step": {
      const index = request.command.index;
      if (!state || !Number.isInteger(index) || !job.steps[index] || records[index] ||
          job.steps.slice(0,index).some((step,i) => !step.background && !records[i]))
        throw Error("Step does not follow the completed job prefix");
      const step = job.steps[index];
      if (step.type === "backgroundStepControl") controlStep(index);
      else {
        const changes = await runStep(step, request.command.kind);
        if (step.background) return {completion:changes};
      }
      break;
    }
    case "finish":
      if (!state || job.steps.some((_, i) => !records[i])) throw Error("Job still has outstanding steps");
      return finishJob();
    default: throw Error("Unknown job command");
  }
  return {state:checkpoint()};
}

process.stdout.write(JSON.stringify(await dispatch()) + "\n");
