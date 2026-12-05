//! Translate a completed investigation into workflow outputs exactly once,
//! before persistence, so downstream jobs and operators see the same answer.
use anyhow::{Result, ensure};
use brokkr_agent::RESULT_LIMIT;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    outcome: Outcome,
    #[serde(default)]
    evidence: Vec<Read>,
    #[serde(default)]
    limitations: Vec<String>,
    #[serde(default)]
    omitted_reads: usize,
    tool_budget: Option<Budget>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Read {
    tool: String,
    output: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Budget {
    used: u8,
    limit: u8,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Outcome {
    Resolved {
        answer: String,
    },
    Inconclusive {
        draft: Option<String>,
    },
    Failed {
        code: Failure,
        draft: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Failure {
    SearchStalled,
    InvalidSearchBudget,
    AgentInterrupted,
    AnswerTooLarge,
}

impl Failure {
    fn instruction(self) -> &'static str {
        match self {
            Self::SearchStalled => {
                "Search stopped with unused tool calls. Inspect the saved draft and reads, then check tool discovery and the model’s tool-calling behavior before retrying."
            }
            Self::InvalidSearchBudget => {
                "Set HACKMAN_SEARCH_TOOL_BUDGET in the search profile to an integer from 0 through 64."
            }
            Self::AgentInterrupted => {
                "OpenCode stopped before completing the investigation. Check the model endpoint and tool availability. Review the saved work before retrying."
            }
            Self::AnswerTooLarge => {
                "The answer exceeded 64 KiB. Inspect the saved draft or queue a narrower question."
            }
        }
    }
}

pub(crate) fn complete(response: Value) -> Result<Value> {
    let report: Report = serde_json::from_value(response)?;
    let reads = serde_json::to_string(&report.evidence)?;
    let notes = serde_json::to_string(&report.limitations)?;
    ensure!(
        reads.len() <= RESULT_LIMIT && notes.len() <= RESULT_LIMIT,
        "search evidence exceeds storage limit"
    );
    let mut outputs = json!({"source_reads": reads, "limitations": notes});
    if report.omitted_reads > 0 {
        outputs["omitted_reads"] = json!(report.omitted_reads.to_string());
    }
    if let Some(budget) = &report.tool_budget {
        ensure!(
            budget.used <= budget.limit && budget.limit <= 64,
            "invalid search tool budget"
        );
        outputs["tool_calls_used"] = json!(budget.used.to_string());
        outputs["tool_call_limit"] = json!(budget.limit.to_string());
    } else {
        ensure!(
            matches!(
                report.outcome,
                Outcome::Failed {
                    code: Failure::InvalidSearchBudget,
                    ..
                }
            ),
            "missing search budget"
        );
    }
    let mut issues = Vec::new();
    let draft = match report.outcome {
        Outcome::Resolved { answer } => {
            ensure!(
                !answer.trim().is_empty() && answer.len() <= RESULT_LIMIT,
                "invalid answer size"
            );
            outputs["search_outcome"] = json!("resolved");
            outputs["result"] = json!(answer);
            None
        }
        Outcome::Inconclusive { draft } => {
            ensure!(
                report
                    .tool_budget
                    .is_some_and(|budget| budget.used == budget.limit),
                "inconclusive search with unused calls"
            );
            outputs["search_outcome"] = json!("inconclusive");
            outputs["result"] = json!(
                "Inconclusive. The saved evidence does not establish a complete answer. Review the evidence gaps and the model’s draft."
            );
            draft
        }
        Outcome::Failed { code, draft } => {
            issues.push(json!({"type":"error","message":code.instruction()}));
            draft
        }
    };
    if let Some(draft) = draft {
        ensure!(draft.len() <= RESULT_LIMIT, "invalid search draft size");
        outputs["draft"] = json!(draft);
    }
    let status = if issues.is_empty() {
        "Succeeded"
    } else {
        "Failed"
    };
    Ok(json!({"result":status,"outputs":outputs,"issues":issues,"records":[]}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_cannot_become_a_downstream_answer() {
        let report =
            |outcome, used| json!({"outcome":outcome,"tool_budget":{"used":used,"limit":2}});
        let outcome = json!({"kind":"inconclusive","draft":"No incidents occurred."});
        assert!(complete(report(outcome.clone(), 1)).is_err());
        let outputs = &complete(report(outcome, 2)).unwrap()["outputs"];
        assert_eq!(outputs["search_outcome"], "inconclusive");
        assert_ne!(outputs["result"], outputs["draft"]);
        assert!(
            complete(report(
                json!({"kind":"resolved","draft":"guess","answer":"guess"}),
                0
            ))
            .is_err()
        );
        assert!(complete(report(json!({"kind":"inconclusive","answer":"guess"}), 2)).is_err());
    }
}
