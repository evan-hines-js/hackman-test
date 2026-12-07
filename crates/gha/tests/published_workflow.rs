// Source: google-github-actions/example-workflows at 9b4220a87fa0c3297e60522dc4439924d22e3f35.
// The fixture is the original Cloud Run buildpacks example; its license is beside it.
use gha::{
    process::Process,
    workflow::{Instruction, Workflow},
};

#[test]
fn cloudrun_import_preserves_the_job_and_every_action_call_in_order() {
    let input = include_str!("fixtures/google-cloudrun/cloudrun-buildpacks.yml");
    let jobs = Workflow::parse(input).unwrap().plan().unwrap();
    assert_eq!(jobs.len(), 1);
    let deploy = &jobs[0];
    assert_eq!(deploy.key, "deploy");
    assert_eq!(deploy.labels, ["ubuntu-latest"]);
    assert!(deploy.id_token);
    assert_eq!(deploy.steps.len(), 8);
    let calls: Vec<_> = deploy
        .steps
        .iter()
        .enumerate()
        .filter_map(|(i, step)| match &step.instruction {
            Instruction::Uses { uses } => Some((i, uses.as_str())),
            Instruction::Run { .. } => None,
        })
        .collect();
    assert_eq!(
        calls,
        [
            (0, "actions/checkout@v3"),
            (1, "google-github-actions/auth@v0"),
            (2, "docker/login-action@v1"),
            (3, "buildpacks/github-actions/setup-tools@v5.1.0"),
            (4, "buildpacks/github-actions/setup-pack@v5.1.0"),
            (6, "google-github-actions/deploy-cloudrun@v2"),
        ]
    );
    assert_eq!(
        deploy.steps[2].with["password"],
        "${{ steps.auth.outputs.access_token }}"
    );
    let process = Process::compile(&jobs).unwrap();
    assert_eq!(process.xml.matches("<bpmn:serviceTask ").count(), 1);
    for (_, reference) in calls {
        assert!(
            process.xml.contains(reference),
            "lost action {reference} when exporting BPMN"
        );
    }
    assert!(process.xml.contains("steps.deploy.outputs.url"));
}
