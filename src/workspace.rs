use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    Change, IssueRef, OrderConflict, PlannedIssue, Project, Snapshot, TiePreference, digest,
    normalized_locks, propose,
};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceProject {
    #[serde(flatten)]
    pub project: Project,
    pub name: String,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<&'static str>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceIssue {
    pub project_id: String,
    #[serde(flatten)]
    pub issue: PlannedIssue,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CrossProjectEdge {
    pub relation_id: String,
    pub blocker: IssueRef,
    pub dependent: IssueRef,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspacePlan {
    pub organization_id: String,
    pub digest: String,
    pub projects: Vec<WorkspaceProject>,
    pub locks: BTreeSet<String>,
    pub preferences: BTreeMap<String, TiePreference>,
    pub sequences: Vec<Vec<String>>,
    pub order: Vec<WorkspaceIssue>,
    pub cross_project_edges: Vec<CrossProjectEdge>,
    pub changes: Vec<Change>,
    pub conflicts: Vec<OrderConflict>,
    pub applicable: bool,
}

pub(crate) struct WorkspaceSnapshot {
    pub organization_id: String,
    pub projects: Vec<WorkspaceProject>,
    pub snapshots: Vec<Snapshot>,
}

impl WorkspaceSnapshot {
    pub fn plan(
        &self,
        locks: &[String],
        preferences: &BTreeMap<String, TiePreference>,
        sequences: &[String],
    ) -> Result<WorkspacePlan> {
        for id in preferences.keys() {
            ensure!(
                self.snapshots
                    .iter()
                    .any(|snapshot| &snapshot.project.id == id),
                "order preference requires an active workspace project: {id}"
            );
        }
        let snapshots: Vec<_> = self.snapshots.iter().map(Snapshot::canonical).collect();
        let locks = normalized_locks(locks);
        let sequences = normalized_sequences(sequences)?;
        let mut proposal = propose(&snapshots, &locks, preferences, &sequences, true)?;
        let applicable = proposal.conflicts.iter().all(|conflict| {
            // Sequence validation guarantees distinct members of this project and priority.
            conflict.preference.is_some()
                || conflict
                    .sequences
                    .iter()
                    .any(|sequence| sequence.len() == conflict.manual_order.len())
        });
        if !applicable {
            proposal.changes.clear();
        }
        let digest = digest(&(
            "linepriority/workspace/v2",
            &self.organization_id,
            &self.projects,
            &snapshots,
            &locks,
            preferences,
            &sequences,
            &proposal.order,
            &proposal.cross_project_edges,
            &proposal.changes,
            &proposal.conflicts,
            applicable,
        ))?;
        Ok(WorkspacePlan {
            organization_id: self.organization_id.clone(),
            digest,
            projects: self.projects.clone(),
            locks,
            preferences: preferences.clone(),
            sequences,
            order: proposal.order,
            cross_project_edges: proposal.cross_project_edges,
            changes: proposal.changes,
            conflicts: proposal.conflicts,
            applicable,
        })
    }
}

fn normalized_sequences(sequences: &[String]) -> Result<Vec<Vec<String>>> {
    let mut seen = BTreeSet::new();
    let mut normalized = Vec::new();
    for sequence in sequences {
        let mut identifiers = Vec::new();
        for value in sequence.split(',') {
            let id = value.trim().to_ascii_uppercase();
            ensure!(
                id.rsplit_once('-').is_some_and(|(team, number)| {
                    !team.is_empty()
                        && team.bytes().all(|byte| byte.is_ascii_alphanumeric())
                        && !number.is_empty()
                        && number.bytes().all(|byte| byte.is_ascii_digit())
                }),
                "invalid issue identifier in --sequence: {value:?}"
            );
            ensure!(
                seen.insert(id.clone()),
                "{id} appears multiple times in --sequence choices"
            );
            identifiers.push(id);
        }
        ensure!(
            identifiers.len() >= 2,
            "--sequence requires at least two issue identifiers"
        );
        normalized.push(identifiers);
    }
    normalized.sort_unstable();
    Ok(normalized)
}
