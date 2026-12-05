// This process and every child command run inside the same disposable guest.
import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { truthy } from "@actions/expressions/result";
import { parse } from "yaml";
import { Lexer, Parser, Evaluator, data } from "@actions/expressions";

function readJob() {
  const fd = fs.openSync("/dev/vdb", "r");
  try {
    const length = Buffer.alloc(4);
    if (fs.readSync(fd, length) !== 4) throw Error("Missing assignment");
    const size = length.readUInt32LE();
    if (size > 16 * 1024 * 1024) throw Error("Assignment exceeds 16 MiB");
    const body = Buffer.alloc(size);
    let offset = 0;
    while (offset < size) {
      const n = fs.readSync(fd, body, offset, size - offset, null);
      if (!n) throw Error("Incomplete assignment");
      offset += n;
    }
    return JSON.parse(body.toString());
  } finally {
    fs.closeSync(fd);
  }
}
const managed = process.argv.includes("--stdin");
const job = managed ? JSON.parse(fs.readFileSync(0, "utf8")) : readJob();
// DNS over TCP also carries cluster search domains across libkrun's socket transport.
if (job.resolver) fs.writeFileSync("/etc/resolv.conf", job.resolver + "\noptions use-vc\n");
if (!managed) fs.writeFileSync("/etc/hosts", "127.0.0.1 localhost\n::1 localhost\n");

const workspace = managed ? "/sandbox" : "/work";
const home = "/tmp/home";
for (const dir of [workspace, home]) fs.mkdirSync(dir, { recursive: true });

const records = [];
const posts = [];
let failed = false;
let unsupported = false;

function contextValue(v) {
  if (v?.t === 2)
    return Object.fromEntries(v.d.map(({ k, v }) => [k, contextValue(v)]));
  if (v?.t === 1) return v.a.map(contextValue);
  return v;
}
const ctx = Object.fromEntries(
  Object.entries(job.contextData).map(([k, v]) => [k, contextValue(v)]),
);
ctx.secrets = Object.fromEntries(
  Object.entries(job.variables)
    .filter(([, v]) => v.isSecret)
    .map(([k, v]) => [k, v.value]),
);
ctx.steps = Object.create(null);
const masks = new Set(Object.values(ctx.secrets).filter(Boolean));
const environment = {
  PATH: "/usr/local/bin:/usr/bin:/bin",
  HOME: home,
  CI: "true",
  GITHUB_ACTIONS: "true",
  GITHUB_WORKSPACE: workspace,
  RUNNER_TEMP: "/tmp",
  RUNNER_OS: "Linux",
  GITHUB_EVENT_PATH: "/tmp/event.json",
};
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
fs.writeFileSync(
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
  if (v?.type === 2)
    return Object.fromEntries(v.map.map((e) => [e.key, value(e.value)]));
  return v;
}
function template(s) {
  return String(s).replace(/\$\{\{\s*(.*?)\s*\}\}/gs, (_, expr) =>
    evaluate(expr).coerceString(),
  );
}
function mask(log) {
  for (const secret of masks) log = log.replaceAll(secret, "***");
  return log;
}
async function execute(argv, cwd, env) {
  const child = spawnSync(argv[0], argv.slice(1), {
    cwd,
    env,
    encoding: "utf8",
    maxBuffer: 1024 * 1024,
  });
  return {
    status: child.status ?? 1,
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
  const dir = fs.mkdtempSync("/tmp/commands-");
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
async function action(step, inputs, env) {
  const ref = step.reference;
  let dir;
  if (ref.repositoryType === "self") dir = contained(workspace, ref.path);
  else if (ref.repositoryType === "GitHub") {
    const key = ref.name + "@" + ref.ref;
    const info = job.actions?.[key];
    if (!info) throw Error("Missing pinned action " + key);
    const base = "/tmp/action-" + info.resolvedSha;
    if (!/^[0-9a-f]{40,64}$/.test(info.resolvedSha))
      throw Error("Invalid action revision");
    if (!fs.existsSync(base)) {
      fs.mkdirSync(base);
      const archive = base + ".tgz";
      for (const args of [
        [
          "curl",
          "--fail",
          "--silent",
          "--show-error",
          "--location",
          "--max-time",
          "60",
          "--output",
          archive,
          info.tarballUrl,
        ],
        ["tar", "-xzf", archive, "--strip-components=1", "-C", base],
      ]) {
        const r = await execute(args, "/tmp", environment);
        if (r.status !== 0)
          throw Error("Could not prepare pinned action " + key + ": " + r.log);
      }
    }
    dir = ref.path ? contained(base, ref.path) : base;
  } else unsup("Unsupported action " + (ref.name || ref.image || ref.type));
  const manifest = ["action.yml", "action.yaml"].map((file) => path.join(dir, file)).find((file) => fs.existsSync(file));
  if (!manifest) throw Error("Missing action metadata");
  const metadata = parse(fs.readFileSync(manifest, "utf8"));
  const runs = metadata.runs;
  ctx.inputs = Object.fromEntries(
    Object.entries(metadata.inputs || {}).map(([name, details]) => [
      name,
      inputs[name] ?? template(details.default ?? ""),
    ]),
  );
  Object.assign(ctx.inputs, inputs);
  if (runs.using === "composite") {
    let log = "";
    for (const child of runs.steps) {
      if (
        !child.run ||
        child.uses ||
        child.if ||
        child.env ||
        child["working-directory"]
      )
        unsup("Unsupported composite step");
      const result = await shell(
        template(child.run),
        child.shell,
        workspace,
        env,
      );
      log += result.log;
      if (result.status !== 0) return { ...result, log };
    }
    return { log, status: 0 };
  }

  for (const [k, v] of Object.entries(ctx.inputs))
    env["INPUT_" + k.toUpperCase().replaceAll(" ", "_")] = String(v);
  if (runs.using === "docker") {
    let image;
    let log = "";
    if (runs.image.startsWith("docker://")) image = runs.image.slice(9);
    else {
      const dockerfile = contained(dir, runs.image);
      image = "brokkr-action-" + step.id.toLowerCase();
      const build = await execute(
        ["docker", "build", "--tag", image, "--file", dockerfile, dir],
        workspace,
        { ...env, DOCKER_BUILDKIT: "0" },
      );
      if (build.status !== 0) return build;
      log = build.log;
    }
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
    if (runs.entrypoint) args.push("--entrypoint", runs.entrypoint);
    const result = await execute(
      [...args, image, ...(runs.args || []).map(template)],
      workspace,
      containerEnv,
    );
    return { ...result, log: log + result.log };
  }
  if (!["node20", "node24"].includes(runs.using) || runs.pre)
    unsup("Unsupported action runtime " + runs.using);
  if (runs.post)
    posts.push({
      node: "/usr/local/bin/" + runs.using,
      script: contained(dir, runs.post),
      env,
    });
  return execute(
    ["/usr/local/bin/" + runs.using, contained(dir, runs.main)],
    workspace,
    env,
  );
}
async function shell(script, shell, cwd, env) {
  const cmd = shell || "bash";
  if (!["sh", "bash"].includes(cmd) || !fs.existsSync("/bin/" + cmd))
    unsup("Unsupported shell " + cmd);
  return execute(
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
const jobEnv = Object.assign(
  {},
  ...(job.environmentVariables || []).map(value),
);
const defaults =
  Object.assign({}, ...(job.defaults || []).map(value)).run || {};
for (const step of job.steps) {
  const record = { id: step.id, result: "Skipped", log: "" };
  records.push(record);
  try {
    ctx.env = { ...jobEnv, ...environment };
    if (!truthy(evaluate(step.condition))) continue;
    const files = commands();
    const env = {
      ...environment,
      ...jobEnv,
      ...value(step.environment),
      ...files,
    };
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
        : await action(step, inputs, env);
    for (const line of result.log.split("\n"))
      if (line.startsWith("::add-mask::") && line.length > 12)
        masks.add(line.slice(12));
    record.log = mask(result.log);
    const ok = result.status === 0;
    record.result =
      ok || step.continueOnError === true ? "Succeeded" : "Failed";
    ctx.steps[step.contextName] = {
      outputs: fileCommands(files.GITHUB_OUTPUT),
      outcome: ok ? "success" : "failure",
      conclusion: record.result === "Succeeded" ? "success" : "failure",
    };
    Object.assign(jobEnv, fileCommands(files.GITHUB_ENV));
    const extra = fs.readFileSync(files.GITHUB_PATH, "utf8").trim();
    if (extra)
      jobEnv.PATH = extra.split("\n").reverse().join(":") + ":" + env.PATH;
    if (record.result === "Failed") failed = true;
  } catch (e) {
    failed = true;
    record.result = "Failed";
    record.log = mask(String(e.message));
  }
}
for (const post of posts.reverse()) {
  const env = { ...post.env };
  for (const [key, val] of Object.entries(fileCommands(env.GITHUB_STATE)))
    env["STATE_" + key] = val;
  const result = await execute([post.node, post.script], workspace, env);
  if (result.status !== 0) failed = true;
}
const outputs = value(job.jobOutputs) || {};
for (const [k, v] of Object.entries(outputs))
  if (mask(String(v)) !== String(v)) delete outputs[k];
process.stdout.write(
  JSON.stringify({
    done: true,
    records,
    outputs,
    unsupported,
    result: failed ? "Failed" : "Succeeded",
  }) + "\n",
);
