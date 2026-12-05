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
const child = spawnSync("opencode", ["run", "--title", "Hackman workflow task", "--format", "json", "--model", "brokkr/"+model], {
  cwd: "/sandbox", input, encoding: "utf8", maxBuffer: 4 * 1024 * 1024,
  env: {...process.env, HOME: "/sandbox", XDG_CACHE_HOME: "/sandbox/.cache", XDG_CONFIG_HOME: "/sandbox/.config", XDG_DATA_HOME: "/sandbox/.local/share", XDG_STATE_HOME: "/sandbox/.local/state", OPENCODE_DISABLE_MODELS_FETCH: "1", OPENCODE_DISABLE_AUTOUPDATE: "1", OPENCODE_CONFIG_CONTENT: JSON.stringify(config)},
});
if (child.status !== 0) throw Error("OpenCode failed to complete the task");
const text = [];
for (const line of child.stdout.trim().split("\n")) {
  const event = JSON.parse(line);
  if (event.type === "error") throw Error("OpenCode reported an inference or tool error");
  if (event.type === "text" && typeof event.part?.text === "string") text.push(event.part.text);
}
const result = text.join("\n").trim();
if (!result || Buffer.byteLength(result) > 65536) throw Error("Invalid OpenCode result size");
process.stdout.write(JSON.stringify({result}));
