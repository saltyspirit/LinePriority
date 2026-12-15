mod linear;
pub use linear::{Applied, Http, Linear, Transport, WorkspaceApplied};
mod rank;
mod workspace;
pub use workspace::{CrossProjectEdge, WorkspaceIssue, WorkspacePlan, WorkspaceProject};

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

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TiePreference {
    Manual,
    Priority,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderConflict {
    pub project_id: String,
    pub priority: u8,
    pub manual_order: Vec<String>,
    pub priority_order: Vec<String>,
    pub preference: Option<TiePreference>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sequences: Vec<Vec<String>>,
}

type TieGroup<'a> = (&'a str, u8);

fn tie_group(issue: &Issue) -> TieGroup<'_> {
    (issue.info.project_id().unwrap(), issue.priority)
}

fn resolve_sequences<'a>(
    issues: &[&'a Issue],
    urgency: &[u8],
    sequences: &[Vec<String>],
) -> Result<BTreeMap<TieGroup<'a>, Vec<Vec<usize>>>> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    if sequences.is_empty() {
        return Ok(groups);
    }
    let by_identifier: BTreeMap<_, _> = issues
        .iter()
        .enumerate()
        .map(|(i, issue)| (issue.info.identifier.to_ascii_uppercase(), i))
        .collect();
    for sequence in sequences {
        let members = sequence
            .iter()
            .map(|id| {
                by_identifier.get(id).copied().with_context(|| {
                    format!("sequence issue {id} is not open in an active workspace project")
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let first = members[0];
        let group = tie_group(issues[first]);
        ensure!(
            members.iter().all(|&i| tie_group(issues[i]) == group),
            "--sequence issues must have the same project and same original priority: {}",
            sequence.join(",")
        );
        // A split would make the same choice invalid when applied again.
        ensure!(
            members.iter().all(|&i| urgency[i] == urgency[first]),
            "--sequence issues would have different effective priorities: {}",
            sequence.join(",")
        );
        groups.entry(group).or_default().push(members);
    }
    Ok(groups)
}

fn execution_order(
    issues: &[&Issue],
    urgency: &[u8],
    preferences: &BTreeMap<String, TiePreference>,
    sequences: &BTreeMap<TieGroup<'_>, Vec<Vec<usize>>>,
) -> (Vec<usize>, Vec<OrderConflict>) {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for (slot, issue) in issues.iter().enumerate() {
        groups.entry(tie_group(issue)).or_default().push(slot);
    }

    let mut conflicts = Vec::new();
    let mut ready_slots = vec![0; issues.len()];
    for ((project_id, priority), mut slots) in groups {
        let preference = preferences.get(project_id).copied();
        let sequences = sequences
            .get(&(project_id, priority))
            .map_or(&[][..], Vec::as_slice);
        let mut manual = slots.clone();
        // Use the other rank to break exact ties before comparing the two sequences.
        manual.sort_by(|&a, &b| {
            let (a, b) = (issues[a], issues[b]);
            a.sort_order
                .total_cmp(&b.sort_order)
                .then_with(|| a.priority_sort_order.total_cmp(&b.priority_sort_order))
        });
        let mut prioritized = manual.clone();
        prioritized.sort_by(|&a, &b| {
            issues[a]
                .priority_sort_order
                .total_cmp(&issues[b].priority_sort_order)
        });
        if manual != prioritized {
            let identifiers = |order: &[usize]| {
                order
                    .iter()
                    .map(|&i| issues[i].info.identifier.clone())
                    .collect()
            };
            conflicts.push(OrderConflict {
                project_id: project_id.to_owned(),
                priority,
                manual_order: identifiers(&manual),
                priority_order: identifiers(&prioritized),
                preference,
                sequences: sequences
                    .iter()
                    .map(|sequence| identifiers(sequence))
                    .collect(),
            });
        }
        let mut selected = match preference {
            Some(TiePreference::Priority) => prioritized,
            _ => manual,
        };
        for sequence in sequences {
            let members: BTreeSet<_> = sequence.iter().copied().collect();
            let slots = selected.iter_mut().filter(|slot| members.contains(slot));
            for (slot, &issue) in slots.zip(sequence) {
                *slot = issue;
            }
        }
        // Reassign existing slots only among peers with the same inherited urgency.
        // Stable sorting retains the selected sequence within each urgency level.
        slots.sort_by_key(|&i| urgency[i]);
        selected.sort_by_key(|&i| urgency[i]);
        for (slot, i) in slots.into_iter().zip(selected) {
            ready_slots[i] = slot;
        }
    }
    (ready_slots, conflicts)
}

impl Snapshot {
    pub fn plan(&self, locks: &[String]) -> Result<Plan> {
        let snapshot = self.canonical();
        let locks = normalized_locks(locks);
        let proposal = propose(
            std::slice::from_ref(&snapshot),
            &locks,
            &BTreeMap::new(),
            &[],
            false,
        )?;
        if let Some(conflict) = proposal.conflicts.first() {
            bail!(
                "execution order conflict in project {} for priority {}: manual [{}], priority [{}]. Resolve with linepriority workspace",
                conflict.project_id,
                conflict.priority,
                conflict.manual_order.join(", "),
                conflict.priority_order.join(", ")
            );
        }
        let order: Vec<_> = proposal.order.into_iter().map(|item| item.issue).collect();
        let changes = proposal.changes;
        let digest = digest(&("linepriority/v2", &snapshot, &locks, &order, &changes))?;
        Ok(Plan {
            project_id: snapshot.project.id,
            digest,
            locks,
            order,
            changes,
        })
    }

    fn canonical(&self) -> Self {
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
        snapshot
    }
}

fn normalized_locks(locks: &[String]) -> BTreeSet<String> {
    locks.iter().map(|lock| lock.to_ascii_uppercase()).collect()
}

fn digest(payload: &impl Serialize) -> Result<String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(payload)?)
    ))
}

struct Proposal {
    order: Vec<WorkspaceIssue>,
    changes: Vec<Change>,
    conflicts: Vec<OrderConflict>,
    cross_project_edges: Vec<CrossProjectEdge>,
}

fn propose(
    snapshots: &[Snapshot],
    locks: &BTreeSet<String>,
    preferences: &BTreeMap<String, TiePreference>,
    sequences: &[Vec<String>],
    workspace: bool,
) -> Result<Proposal> {
    let projects: BTreeMap<_, _> = snapshots
        .iter()
        .enumerate()
        .map(|(i, snapshot)| (snapshot.project.id.as_str(), i))
        .collect();
    let mut issues = Vec::new();
    let mut endpoints = BTreeMap::new();
    let mut identifiers = BTreeSet::new();
    let mut open_identifiers = BTreeSet::new();
    for snapshot in snapshots {
        snapshot.project.ensure_active()?;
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
            let identifier = issue.info.identifier.to_ascii_uppercase();
            ensure!(
                identifiers.insert(identifier.clone()),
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
                open_identifiers.insert(identifier);
            }
        }
    }
    if let Some(lock) = locks.difference(&open_identifiers).next() {
        let scope = if workspace {
            "an active workspace project"
        } else {
            "this project"
        };
        bail!("locked issue {lock} is not open in {scope}");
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
    let issue_projects: Vec<_> = issues
        .iter()
        .map(|issue| projects[issue.info.project_id().unwrap()])
        .collect();
    let mut incoming = vec![BTreeSet::new(); issues.len()];
    let mut outgoing = vec![BTreeSet::new(); issues.len()];
    let mut components: Vec<_> = (0..projects.len()).collect();
    let mut cross_project_edges = Vec::new();
    for (relation, seen) in collect_relations(snapshots, &projects, endpoints)?.into_values() {
        let (blocker, blocked) = (&relation.issue, &relation.related_issue);
        let from = index.get(blocker.id.as_str());
        let to = index.get(blocked.id.as_str());
        for (endpoint, position) in [(blocker, from), (blocked, to)] {
            if let Some(&i) = position {
                ensure!(
                    seen.contains(&issue_projects[i]),
                    "relation {} is missing from one direction for {}",
                    relation.id,
                    endpoint.identifier
                );
            }
        }
        if relation.kind != "blocks"
            || relation.archived_at.is_some()
            || !blocker.is_open()?
            || !blocked.is_open()?
        {
            continue;
        }
        let (&from, &to) = from.zip(to).with_context(|| {
            let reason = if workspace {
                "open blocking endpoint outside active workspace snapshots"
            } else {
                "cross-project conflict"
            };
            format!(
                "{reason}: {} blocks {}",
                blocker.identifier, blocked.identifier
            )
        })?;
        outgoing[from].insert(to);
        incoming[to].insert(from);
        if issue_projects[from] != issue_projects[to] {
            let a = component(&mut components, issue_projects[from]);
            let b = component(&mut components, issue_projects[to]);
            components[a.max(b)] = a.min(b);
            cross_project_edges.push(CrossProjectEdge {
                relation_id: relation.id.clone(),
                blocker: blocker.clone(),
                dependent: blocked.clone(),
            });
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
    let manual_slots: Vec<_> = (0..issues.len()).collect();
    for &i in topo(&incoming, &outgoing, &urgency, &manual_slots)?
        .iter()
        .rev()
    {
        for &j in &outgoing[i] {
            urgency[i] = urgency[i].min(urgency[j]);
        }
    }
    let sequences = resolve_sequences(&issues, &urgency, sequences)?;
    let (ready_slots, conflicts) = execution_order(&issues, &urgency, preferences, &sequences);
    let ordered = topo(&incoming, &outgoing, &urgency, &ready_slots)?;
    if !sequences.is_empty() {
        let mut positions = vec![0; issues.len()];
        for (position, &i) in ordered.iter().enumerate() {
            positions[i] = position;
        }
        for sequence in sequences.values().flatten() {
            ensure!(
                sequence
                    .windows(2)
                    .all(|pair| positions[pair[0]] < positions[pair[1]]),
                "--sequence conflicts with dependency order for {}",
                issues[sequence[0]].info.identifier
            );
        }
    }
    let mut orders = BTreeMap::<_, Vec<_>>::new();
    for i in ordered {
        orders
            .entry(component(&mut components, issue_projects[i]))
            .or_default()
            .push(i);
    }
    let mut order = Vec::with_capacity(issues.len());
    let mut changes = Vec::new();
    for component_order in orders.values() {
        let sort = rank::ranks(
            &component_order
                .iter()
                .map(|&i| issues[i].sort_order)
                .collect::<Vec<_>>(),
        );
        // Inherited urgency makes each resulting priority group contiguous.
        let priority_ranks = |group: &[usize]| {
            rank::ranks(
                &group
                    .iter()
                    .map(|&i| issues[i].priority_sort_order)
                    .collect::<Vec<_>>(),
            )
        };
        let priority_sort = component_order
            .chunk_by(|&a, &b| urgency[a] == urgency[b])
            .flat_map(priority_ranks);
        for ((&i, sort), priority_sort) in component_order.iter().zip(sort).zip(priority_sort) {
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
            let sort_order = (sort != issue.sort_order).then_some(sort);
            let priority_sort_order =
                (priority_sort != issue.priority_sort_order).then_some(priority_sort);
            if raised || sort_order.is_some() || priority_sort_order.is_some() {
                changes.push(Change {
                    id: issue.info.id.clone(),
                    identifier: issue.info.identifier.clone(),
                    priority: raised.then_some(priority),
                    sort_order,
                    priority_sort_order,
                });
            }
            order.push(WorkspaceIssue {
                project_id: snapshots[issue_projects[i]].project.id.clone(),
                issue: PlannedIssue {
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
                },
            });
        }
    }
    Ok(Proposal {
        order,
        changes,
        conflicts,
        cross_project_edges,
    })
}

fn collect_relations<'a>(
    snapshots: &'a [Snapshot],
    projects: &BTreeMap<&str, usize>,
    mut endpoints: BTreeMap<&'a str, &'a IssueRef>,
) -> Result<BTreeMap<&'a str, (&'a Relation, BTreeSet<usize>)>> {
    let mut relations = BTreeMap::new();
    for (project, snapshot) in snapshots.iter().enumerate() {
        for relation in &snapshot.relations {
            ensure!(
                !relation.id.is_empty() && !relation.updated_at.is_empty(),
                "incomplete relation metadata"
            );
            let (known, seen) = relations
                .entry(relation.id.as_str())
                .or_insert_with(|| (relation, BTreeSet::new()));
            ensure!(
                *known == relation && seen.insert(project),
                "inconsistent or duplicate relation {}",
                relation.id
            );
            for endpoint in [&relation.issue, &relation.related_issue] {
                endpoint.validate()?;
                endpoint.is_open()?;
                if let Some(known) = endpoints.get(endpoint.id.as_str()) {
                    ensure!(
                        *known == endpoint,
                        "inconsistent relation endpoint {}",
                        endpoint.identifier
                    );
                } else {
                    ensure!(
                        !endpoint
                            .project_id()
                            .is_some_and(|id| projects.contains_key(id)),
                        "missing project issue {}",
                        endpoint.identifier
                    );
                    endpoints.insert(&endpoint.id, endpoint);
                }
            }
        }
    }
    Ok(relations)
}

fn component(parents: &mut [usize], mut i: usize) -> usize {
    while parents[i] != i {
        parents[i] = parents[parents[i]];
        i = parents[i];
    }
    i
}

fn topo(
    incoming: &[BTreeSet<usize>],
    outgoing: &[BTreeSet<usize>],
    urgency: &[u8],
    slots: &[usize],
) -> Result<Vec<usize>> {
    let mut remaining: Vec<_> = incoming.iter().map(BTreeSet::len).collect();
    let mut ready: BTreeSet<_> = remaining
        .iter()
        .enumerate()
        .filter_map(|(i, &count)| (count == 0).then_some((urgency[i], slots[i], i)))
        .collect();
    let mut order = Vec::with_capacity(incoming.len());
    while let Some((_, _, i)) = ready.pop_first() {
        order.push(i);
        for &j in &outgoing[i] {
            remaining[j] -= 1;
            if remaining[j] == 0 {
                ready.insert((urgency[j], slots[j], j));
            }
        }
    }
    ensure!(order.len() == incoming.len(), "blocking dependency cycle");
    Ok(order)
}
