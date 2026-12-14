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
        let mut proposal = propose(&snapshots, &locks, preferences, true)?;
        let applicable = proposal
            .conflicts
            .iter()
            .all(|conflict| conflict.preference.is_some());
        if !applicable {
            proposal.changes.clear();
        }
        let digest = digest(&(
            "linepriority/workspace/v1",
            &self.organization_id,
            &self.projects,
            &snapshots,
            &locks,
            preferences,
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
            order: proposal.order,
            cross_project_edges: proposal.cross_project_edges,
            changes: proposal.changes,
            conflicts: proposal.conflicts,
            applicable,
        })
    }
}
