use anyhow::{Context, Result};
use serde_json::{Value, json};

pub fn prepare(job: &Value, actions: Value) -> Result<Value> {
    if !job["snapshot"].is_null() {
        return Err(crate::sandbox::StageError("This job requires an image-generation runner. This Playlet pool cannot capture a runner image.").into());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_generation_is_a_runner_capability() {
        let job = json!({"snapshot":"build-image","variables":{"GITHUB_ACTIONS_IMAGE_GEN_ENABLED":{"value":"true"}}});
        let error = prepare(&job, json!({})).unwrap_err();
        assert!(error.downcast_ref::<crate::sandbox::StageError>().is_some());
    }
}
