// Adapt the modeler's compiled job to the Brokkr guest's stdin assignment.
const fs = require('node:fs');
const {spawnSync} = require('node:child_process');
const {job, event, run_id, artifact_token, step_index, save_state} = JSON.parse(fs.readFileSync(0, 'utf8'));
function token(value) {
  if (typeof value !== 'string') return String(value);
  if (!value.includes('${{')) return value;
  const expressions = [];
  const escape = s => s.replaceAll("'", "''").replaceAll("{", "{{").replaceAll("}", "}}");
  let format = "", start = 0;
  for (const match of value.matchAll(/\$\{\{((?:'(?:''|[^'])*'|[^'}]|}(?!}))*?)}}/g)) {
    const expr = match[1].trim();
    if (match[0] === value) return {type:3, expr};
    format += escape(value.slice(start, match.index)) + "{" + expressions.length + "}";
    expressions.push(expr);
    start = match.index + match[0].length;
  }
  if (!expressions.length) throw Error("Invalid Actions expression");
  return {type:3, expr:"format('" + format + escape(value.slice(start)) + "', " + expressions.join(", ") + ")"};
}
function mapping(values) {
  return {type:2, map:Object.entries(values || {}).map(([key, v]) => ({key, value:token(v)}))};
}
const actions = Object.create(null);
const lock = require('./actions.lock.json');
function reference(uses) {
  if (uses.startsWith('docker://')) return {type:'containerRegistry',image:uses.slice(9)};
  if (uses.startsWith('./')) return {type:'repository', repositoryType:'self', path:uses.slice(2)};
  const match = /^([A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+)(?:\/([^@]+))?@([^@\s]+)$/.exec(uses);
  if (!match) throw Error("Expected a local or repository action: " + uses);
  const [, name, path, ref] = match;
  const key = name + '@' + ref;
  let sha = lock[key];
  if (!sha && /^[0-9a-f]{40}$/.test(ref)) sha = ref;
  if (!sha) throw Error("Pin this action to a commit or package its ref in actions.lock.json: " + key);
  actions[key] = {resolvedSha:sha, tarballUrl:"https://codeload.github.com/" + name + "/tar.gz/" + sha};
  return {type:'repository', repositoryType:'GitHub', name, path:path || '', ref};
}
function step(s, i) {
  const ref = s.uses ? reference(s.uses) : {type:'script'};
  const inputs = s.uses ? s.with : {script:s.run};
  if (!s.uses && s.shell) inputs.shell = s.shell;
  if (!s.uses && s['working-directory']) inputs.workingDirectory = s['working-directory'];
  return {id:'step'+i, contextName:s.id || 'step'+i, reference:ref, inputs:mapping(inputs),
    condition:String(s.if ?? 'success()').replace(/^\s*\$\{\{(.*)\}\}\s*$/, '$1').trim(),
    timeoutInMinutes:s['timeout-minutes'], environment:mapping(s.env), continueOnError:s['continue-on-error']};
}
if (job.id_token) throw Error('This Actions profile has no OIDC provider');
const isolated=Number.isInteger(step_index);
const workspace=require('./workspace.cjs');
const save=isolated && save_state===true;
const repository = event?.repository?.full_name || event?.repo;
const assignment = {bundledActions:true, actions, contextData:{github:{run_id, event, event_name:event?.name || 'workflow_dispatch', job:job.key,
    repository, repository_owner:repository?.split('/')[0], ref:event?.ref, sha:event?.after || event?.sha, actor:event?.sender?.login || event?.actor,
    server_url:'https://github.com'}, matrix:job.matrix},
  variables:{ARTIFACT_TOKEN:{value:artifact_token,isSecret:true}}, runtimeEnv:{ARTIFACT_TOKEN:artifact_token,
    JAVA_HOME:'/opt/java/openjdk', PATH:'/opt/java/openjdk/bin:/usr/share/maven/bin:/usr/local/bin:/usr/bin:/bin',
    MAVEN_OPTS:'-XX:-UsePerfData -XX:ActiveProcessorCount=2 -Xmx256m', JAVA_TOOL_OPTIONS:'-XX:-UsePerfData -XX:ActiveProcessorCount=2 -Xmx256m'},
  environmentVariables:[mapping(job.env)], defaults:[{run:job.defaults}], steps:isolated?[step(job.steps[0],step_index)]:job.steps.map(step), jobOutputs:mapping(save?{}:job.outputs),
  continuation:isolated && step_index>0?workspace.restore():undefined,saveContinuation:save};
const live = process.env.PLAYLET_PROGRESS_FD === '3';
const args = ['/opt/actions/job.mjs','--stdin'];
if (live) args.push('--progress');
const child = spawnSync(process.execPath, args, {
  stdio:live ? ['pipe','pipe','pipe',3] : 'pipe',
  input:JSON.stringify(assignment), encoding:'utf8', timeout:Math.min(job.timeout_seconds,1800)*1000,maxBuffer:8*1024*1024});
if (child.status !== 0) throw Error(child.error?.message || child.stderr?.slice(-1500) || 'Actions guest failed');
const result = JSON.parse(child.stdout);
if(save)workspace.save(result.continuation);
for (const [i, rec] of result.records.entries()) console.log((job.steps[i].name || rec.id)+' · '+rec.result+'\n'+rec.log.trim().slice(-2500));
if (result.result !== 'Succeeded') process.exitCode = 1;
