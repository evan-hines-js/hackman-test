use anyhow::{Context, Result};
use serde_json::{Value, json};

pub fn prepare(job: &Value, actions: Value) -> Result<Value> {
    if job["steps"]
        .as_array()
        .context("missing workflow steps")?
        .iter()
        .any(|step| step["background"] == true || step["type"] == "backgroundStepControl")
    {
        return Err(crate::sandbox::StageError(
            "This Playlet runner cannot execute background steps yet. Select the stock runner pool for this job.",
        ).into());
    }
    let mut input = job.clone();
    let ep = &job["resources"]["endpoints"][0];
    let access = &ep["authorization"]["parameters"]["AccessToken"];
    let mut runtime = json!({"ACTIONS_RUNTIME_URL":ep["url"],"ACTIONS_RUNTIME_TOKEN":access,"ACTIONS_RESULTS_URL":ep["data"]["ResultsServiceUrl"]});
    if let Some(url) = ep["data"]["CacheServerUrl"].as_str() {
        runtime["ACTIONS_CACHE_URL"] = json!(url);
        runtime["ACTIONS_CACHE_SERVICE_V2"] = json!("true");
    }
    if let Some(url) = ep["data"]["GenerateIdTokenUrl"].as_str() {
        runtime["ACTIONS_ID_TOKEN_REQUEST_URL"] = json!(url);
        runtime["ACTIONS_ID_TOKEN_REQUEST_TOKEN"] = access.clone();
    }
    let fields = input.as_object_mut().context("invalid job")?;
    fields.remove("brokkrAdmission");
    fields.remove("resources");
    input["runtimeEnv"] = runtime;
    input["actions"] = actions;

    Ok(input)
}
