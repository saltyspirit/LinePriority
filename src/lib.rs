mod linear;
pub use linear::{Applied, Http, Linear, Transport};
mod rank;

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Id {
    pub id: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub updated_at: String,
    #[serde(deserialize_with = "nullable")]
    pub archived_at: Option<String>,
}

impl Project {
    fn ensure_active(&self) -> Result<()> {
        ensure!(
            self.archived_at.is_none(),
            "project {} is archived",
            self.id
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct State {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueRef {
    pub id: String,
    pub identifier: String,
    pub updated_at: String,
    #[serde(deserialize_with = "nullable")]
    pub archived_at: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub project: Option<Id>,
    pub state: State,
}

impl IssueRef {
    fn is_open(&self) -> Result<bool> {
        if self.archived_at.is_some() {
            return Ok(false);
        }
        match self.state.kind.as_str() {
            "triage" | "backlog" | "unstarted" | "started" => Ok(true),
            "completed" | "canceled" | "duplicate" => Ok(false),
            kind => bail!("unknown workflow type {kind:?} for {}", self.identifier),
        }
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            !self.id.is_empty()
                && !self.identifier.is_empty()
                && !self.updated_at.is_empty()
                && !self.state.id.is_empty()
                && self.project_id() != Some(""),
            "incomplete Linear issue metadata"
        );
        Ok(())
    }

    fn project_id(&self) -> Option<&str> {
        self.project.as_ref().map(|project| project.id.as_str())
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Issue {
    #[serde(flatten)]
    pub info: IssueRef,
    #[serde(deserialize_with = "linear_priority")]
    pub priority: u8,
    pub sort_order: f64,
    pub priority_sort_order: f64,
}

fn linear_priority<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u8, D::Error> {
    let priority = f64::deserialize(deserializer)?;
    if (0.0..=4.0).contains(&priority) && priority.fract() == 0.0 {
        return Ok(priority as u8);
    }
    Err(serde::de::Error::custom(
        "expected a Linear priority between 0 and 4",
    ))
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Relation {
    pub id: String,
    pub updated_at: String,
    #[serde(deserialize_with = "nullable")]
    pub archived_at: Option<String>,
    #[serde(rename = "type")]
    pub kind: String,
    pub issue: IssueRef,
    pub related_issue: IssueRef,
}

fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    Option::deserialize(deserializer)
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Snapshot {
    pub project: Project,
    pub issues: Vec<Issue>,
    pub relations: Vec<Relation>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub project_id: String,
    pub digest: String,
    pub locks: BTreeSet<String>,
    pub order: Vec<PlannedIssue>,
    pub changes: Vec<Change>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedIssue {
    pub id: String,
    pub identifier: String,
    pub original_priority: u8,
    pub priority: u8,
    pub locked: bool,
    pub blocked_by: Vec<String>,
    pub raises_priority: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub id: String,
    pub identifier: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort_order: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority_sort_order: Option<f64>,
}

impl Snapshot {
    pub fn plan(&self, locks: &[String]) -> Result<Plan> {
        self.project.ensure_active()?;
        let mut snapshot = self.clone();
        for issue in &mut snapshot.issues {
            if issue.sort_order == 0.0 {
                issue.sort_order = 0.0;
            }
            if issue.priority_sort_order == 0.0 {
                issue.priority_sort_order = 0.0;
            }
        }
        snapshot
            .issues
            .sort_unstable_by(|a, b| a.info.id.cmp(&b.info.id));
        snapshot.relations.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        let locks: BTreeSet<_> = locks.iter().map(|lock| lock.to_ascii_uppercase()).collect();

        let mut issues = Vec::new();
        let mut endpoints = BTreeMap::new();
        let mut identifiers = BTreeSet::new();
        for issue in &snapshot.issues {
            issue.info.validate()?;
            ensure!(
                issue.info.project_id() == Some(&snapshot.project.id),
                "issue {} is outside the requested project",
                issue.info.identifier
            );
            ensure!(
                endpoints
                    .insert(issue.info.id.as_str(), &issue.info)
                    .is_none(),
                "duplicate project issue {}",
                issue.info.id
            );
            ensure!(
                identifiers.insert(issue.info.identifier.to_ascii_uppercase()),
                "duplicate issue identifier {}",
                issue.info.identifier
            );
            ensure!(
                issue.priority <= 4,
                "invalid priority for {}",
                issue.info.identifier
            );
            ensure!(
                issue.sort_order.is_finite() && issue.priority_sort_order.is_finite(),
                "invalid ranks for {}",
                issue.info.identifier
            );
            if issue.info.is_open()? {
                issues.push(issue);
            }
        }
        let open_identifiers: BTreeSet<_> = issues
            .iter()
            .map(|issue| issue.info.identifier.to_ascii_uppercase())
            .collect();
        if let Some(lock) = locks.difference(&open_identifiers).next() {
            bail!("locked issue {lock} is not open in this project");
        }
        issues.sort_unstable_by(|a, b| {
            a.sort_order
                .total_cmp(&b.sort_order)
                .then_with(|| a.info.id.cmp(&b.info.id))
        });
        let index: BTreeMap<_, _> = issues
            .iter()
            .enumerate()
            .map(|(i, issue)| (issue.info.id.as_str(), i))
            .collect();
        let mut incoming = vec![BTreeSet::new(); issues.len()];
        let mut outgoing = vec![BTreeSet::new(); issues.len()];
        let mut relation_ids = BTreeSet::new();
        for relation in &snapshot.relations {
            ensure!(
                !relation.id.is_empty() && !relation.updated_at.is_empty(),
                "incomplete relation metadata"
            );
            ensure!(
                relation_ids.insert(&relation.id),
                "duplicate relation {}",
                relation.id
            );
            let (blocker, blocked) = (&relation.issue, &relation.related_issue);
            for endpoint in [blocker, blocked] {
                endpoint.validate()?;
                if let Some(known) = endpoints.get(endpoint.id.as_str()) {
                    ensure!(
                        *known == endpoint,
                        "inconsistent relation endpoint {}",
                        endpoint.identifier
                    );
                } else {
                    ensure!(
                        endpoint.project_id() != Some(&snapshot.project.id),
                        "missing project issue {}",
                        endpoint.identifier
                    );
                    endpoints.insert(&endpoint.id, endpoint);
                }
            }
            if relation.kind == "blocks"
                && relation.archived_at.is_none()
                && blocker.is_open()?
                && blocked.is_open()?
            {
                let from = index.get(blocker.id.as_str());
                let to = index.get(blocked.id.as_str());
                let (&from, &to) = from.zip(to).with_context(|| {
                    format!(
                        "cross-project conflict: {} blocks {}",
                        blocker.identifier, blocked.identifier
                    )
                })?;
                outgoing[from].insert(to);
                incoming[to].insert(from);
            }
        }
        let mut urgency: Vec<_> = issues
            .iter()
            .map(|issue| {
                if issue.priority == 0 {
                    5
                } else {
                    issue.priority
                }
            })
            .collect();
        for &i in topo(&incoming, &outgoing, &urgency)?.iter().rev() {
            for &j in &outgoing[i] {
                urgency[i] = urgency[i].min(urgency[j]);
            }
        }
        let order = topo(&incoming, &outgoing, &urgency)?;
        let sort = rank::ranks(
            &order
                .iter()
                .map(|&i| issues[i].sort_order)
                .collect::<Vec<_>>(),
        );
        // Inherited urgency keeps priority groups contiguous in the final order.
        // Linear compares prioritySortOrder only within each priority group.
        let priority_sort: Vec<_> = order
            .chunk_by(|&a, &b| urgency[a] == urgency[b])
            .flat_map(|group| {
                rank::ranks(
                    &group
                        .iter()
                        .map(|&i| issues[i].priority_sort_order)
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        let mut planned_order = Vec::with_capacity(order.len());
        let mut changes = Vec::new();
        for (position, i) in order.into_iter().enumerate() {
            let issue = issues[i];
            let priority = if urgency[i] == 5 { 0 } else { urgency[i] };
            let raised = priority != issue.priority;
            let locked = locks.contains(&issue.info.identifier.to_ascii_uppercase());
            ensure!(
                !locked || !raised,
                "locked priority conflict for {}: {} would have to become {}",
                issue.info.identifier,
                issue.priority,
                priority
            );
            let sort_order = (sort[position] != issue.sort_order).then_some(sort[position]);
            let priority_sort_order = (priority_sort[position] != issue.priority_sort_order)
                .then_some(priority_sort[position]);
            if raised || sort_order.is_some() || priority_sort_order.is_some() {
                changes.push(Change {
                    id: issue.info.id.clone(),
                    identifier: issue.info.identifier.clone(),
                    priority: raised.then_some(priority),
                    sort_order,
                    priority_sort_order,
                });
            }
            planned_order.push(PlannedIssue {
                id: issue.info.id.clone(),
                identifier: issue.info.identifier.clone(),
                original_priority: issue.priority,
                priority,
                locked,
                blocked_by: incoming[i]
                    .iter()
                    .map(|&j| issues[j].info.identifier.clone())
                    .collect(),
                raises_priority: outgoing[i]
                    .iter()
                    .filter(|&&j| raised && urgency[j] == urgency[i])
                    .map(|&j| issues[j].info.identifier.clone())
                    .collect(),
            });
        }
        let payload = (
            "linepriority/v2",
            &snapshot,
            &locks,
            &planned_order,
            &changes,
        );
        let digest = format!("{:x}", Sha256::digest(serde_json::to_vec(&payload)?));
        Ok(Plan {
            project_id: snapshot.project.id,
            digest,
            locks,
            order: planned_order,
            changes,
        })
    }
}

fn topo(
    incoming: &[BTreeSet<usize>],
    outgoing: &[BTreeSet<usize>],
    urgency: &[u8],
) -> Result<Vec<usize>> {
    let mut remaining: Vec<_> = incoming.iter().map(BTreeSet::len).collect();
    let mut ready: BTreeSet<_> = remaining
        .iter()
        .enumerate()
        .filter_map(|(i, &count)| (count == 0).then_some((urgency[i], i)))
        .collect();
    let mut order = Vec::with_capacity(incoming.len());
    while let Some((_, i)) = ready.pop_first() {
        order.push(i);
        for &j in &outgoing[i] {
            remaining[j] -= 1;
            if remaining[j] == 0 {
                ready.insert((urgency[j], j));
            }
        }
    }
    ensure!(order.len() == incoming.len(), "blocking dependency cycle");
    Ok(order)
}
