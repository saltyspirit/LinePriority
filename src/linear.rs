use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::workspace::WorkspaceSnapshot;
use crate::{
    Change, Id, Issue, Plan, Project, Relation, Snapshot, TiePreference, WorkspacePlan,
    WorkspaceProject, nullable,
};

const ENDPOINT: &str = "https://api.linear.app/graphql";
const ISSUE_FIELDS: &str = "id identifier updatedAt archivedAt project { id } state { id type }";
const RANK_FIELDS: &str = "priority sortOrder prioritySortOrder";

/// The HTTP exchange boundary. Read and write logic use the same GraphQL envelope.
pub trait Transport {
    fn post(&mut self, request: &Value) -> Result<String>;
}

pub struct Http {
    agent: ureq::Agent,
    key: String,
}

impl Http {
    pub fn from_env() -> Result<Self> {
        let key = std::env::var("LINEAR_API_KEY").context("LINEAR_API_KEY is required")?;
        ensure!(!key.is_empty(), "LINEAR_API_KEY is empty");
        let agent = ureq::Agent::config_builder()
            .https_only(true)
            .proxy(None)
            .max_redirects(0)
            .max_redirects_will_error(true)
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .new_agent();
        Ok(Self { agent, key })
    }
}

impl Transport for Http {
    fn post(&mut self, request: &Value) -> Result<String> {
        let mut response = self
            .agent
            .post(ENDPOINT)
            .header("Authorization", self.key.as_str())
            .send_json(request)
            .map_err(|error| match error {
                ureq::Error::StatusCode(code) => anyhow::anyhow!("Linear HTTP {code}"),
                ureq::Error::Timeout(_) => {
                    anyhow::anyhow!("Linear HTTP request timed out")
                }
                _ => anyhow::anyhow!("Linear HTTP request failed"),
            })?;
        ensure!(
            response.status().is_success(),
            "Linear HTTP {}",
            response.status().as_u16()
        );
        response
            .body_mut()
            .read_to_string()
            .map_err(|_| anyhow::anyhow!("could not read Linear HTTP response"))
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Applied {
    pub project_id: String,
    pub digest: String,
    pub updated_issues: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceApplied {
    pub organization_id: String,
    pub digest: String,
    pub updated_issues: usize,
}

pub struct Linear<'a, T> {
    transport: &'a mut T,
}

impl<'a, T: Transport> Linear<'a, T> {
    pub fn new(transport: &'a mut T) -> Self {
        Self { transport }
    }

    pub fn plan(&mut self, project_id: &str, locks: &[String]) -> Result<Plan> {
        self.snapshot(project_id)?.plan(locks)
    }

    pub fn workspace_plan(
        &mut self,
        locks: &[String],
        preferences: &BTreeMap<String, TiePreference>,
    ) -> Result<WorkspacePlan> {
        self.workspace_plan_with_sequences(locks, preferences, &[])
    }

    pub fn workspace_plan_with_sequences(
        &mut self,
        locks: &[String],
        preferences: &BTreeMap<String, TiePreference>,
        sequences: &[String],
    ) -> Result<WorkspacePlan> {
        self.workspace_snapshot()?
            .plan(locks, preferences, sequences)
    }

    fn workspace_snapshot(&mut self) -> Result<WorkspaceSnapshot> {
        let query = "query WorkspaceProjects($after: String) {
            organization { id }
            projects(first: 50, after: $after, includeArchived: true) {
                nodes { id name updatedAt archivedAt }
                pageInfo { hasNextPage endCursor }
            }
        }";
        let mut cursor = Cursor::default();
        let mut organization = None;
        let mut inventory = BTreeMap::new();
        loop {
            let data: WorkspaceData =
                self.request("WorkspaceProjects", query, json!({"after": cursor.after}))?;
            ensure!(!data.organization.id.is_empty(), "missing organization ID");
            let id = organization.get_or_insert_with(|| data.organization.id.clone());
            ensure!(
                *id == data.organization.id,
                "organization changed during pagination"
            );
            let more = cursor.advance(&data.projects)?;
            for mut entry in data.projects.nodes {
                let id = entry.project.id.clone();
                ensure!(
                    !id.is_empty() && !entry.project.updated_at.is_empty(),
                    "invalid project identity or timestamp"
                );
                if entry.project.archived_at.is_some() {
                    entry.skip_reason = Some("archived");
                }
                ensure!(
                    inventory.insert(id, entry).is_none(),
                    "duplicate project in workspace pagination"
                );
            }
            if !more {
                break;
            }
        }
        let projects: Vec<_> = inventory.into_values().collect();
        let mut snapshots = Vec::new();
        for entry in &projects {
            if entry.skip_reason.is_none() {
                let snapshot = self
                    .snapshot(&entry.project.id)
                    .with_context(|| format!("could not read project {}", entry.project.id))?;
                ensure!(
                    snapshot.project == entry.project,
                    "project {} changed since workspace discovery",
                    entry.project.id
                );
                snapshots.push(snapshot);
            }
        }
        Ok(WorkspaceSnapshot {
            organization_id: organization.context("missing organization")?,
            projects,
            snapshots,
        })
    }

    pub fn workspace_apply(
        &mut self,
        digest: &str,
        locks: &[String],
        preferences: &BTreeMap<String, TiePreference>,
    ) -> Result<WorkspaceApplied> {
        self.workspace_apply_with_sequences(digest, locks, preferences, &[])
    }

    pub fn workspace_apply_with_sequences(
        &mut self,
        digest: &str,
        locks: &[String],
        preferences: &BTreeMap<String, TiePreference>,
        sequences: &[String],
    ) -> Result<WorkspaceApplied> {
        let mut expected = self.workspace_snapshot()?;
        let mut plan = expected.plan(locks, preferences, sequences)?;
        ensure!(
            plan.applicable,
            "unresolved execution order conflicts; resolve each group with a full --sequence or an explicit preference for its project"
        );
        ensure_digest(&plan.digest, digest)?;

        let count = plan.changes.len();
        if count != 0 {
            self.write_changes(&mut expected.snapshots, &plan.changes)?;
            plan = (|| {
                let observed = self.workspace_snapshot()?;
                ensure!(
                    observed.organization_id == expected.organization_id
                        && observed.projects == expected.projects,
                    "workspace organization or project inventory changed"
                );
                for (observed, expected) in observed.snapshots.iter().zip(&expected.snapshots) {
                    verify_snapshot(expected, observed)
                        .with_context(|| format!("project {}", expected.project.id))?;
                }
                let verified = observed.plan(locks, preferences, sequences)?;
                ensure!(
                    verified.applicable && verified.changes.is_empty(),
                    "the resulting order still requires changes or has conflicts"
                );
                Ok::<_, anyhow::Error>(verified)
            })()
            .with_context(|| verification_error(count))?;
        }
        Ok(WorkspaceApplied {
            organization_id: plan.organization_id,
            digest: plan.digest,
            updated_issues: count,
        })
    }

    pub fn apply(&mut self, project_id: &str, digest: &str, locks: &[String]) -> Result<Applied> {
        let mut expected = self.snapshot(project_id)?;
        let mut plan = expected.plan(locks)?;
        ensure_digest(&plan.digest, digest)?;
        let count = plan.changes.len();
        if count != 0 {
            self.write_changes(std::slice::from_mut(&mut expected), &plan.changes)?;
            plan = (|| {
                let observed = self.snapshot(project_id)?;
                verify_snapshot(&expected, &observed)?;
                let verified = observed.plan(locks)?;
                ensure!(
                    verified.changes.is_empty(),
                    "the resulting order still requires changes"
                );
                Ok::<_, anyhow::Error>(verified)
            })()
            .with_context(|| verification_error(count))?;
        }
        Ok(Applied {
            project_id: project_id.into(),
            digest: plan.digest,
            updated_issues: count,
        })
    }

    fn write_changes(&mut self, snapshots: &mut [Snapshot], changes: &[Change]) -> Result<()> {
        let mut timestamps = BTreeMap::new();
        let count = changes.len();
        for (confirmed, change) in changes.iter().enumerate() {
            let (project, issue) = snapshots
                .iter_mut()
                .find_map(|snapshot| {
                    let index = snapshot
                        .issues
                        .binary_search_by(|issue| issue.info.id.cmp(&change.id))
                        .ok()?;
                    Some((&snapshot.project, &mut snapshot.issues[index]))
                })
                .expect("the plan only changes issues in its snapshots");
            self.guard(project, issue).with_context(|| {
                format!(
                    "apply stopped before {} after {confirmed}/{count} confirmed updates",
                    change.identifier
                )
            })?;
            *issue = self.update(issue, change).with_context(|| format!(
                "apply stopped at {} after {confirmed}/{count} confirmed updates; this update may have taken effect",
                change.identifier
            ))?;
            timestamps.insert(change.id.as_str(), issue.info.updated_at.clone());
        }

        for relation in snapshots
            .iter_mut()
            .flat_map(|snapshot| &mut snapshot.relations)
        {
            for endpoint in [&mut relation.issue, &mut relation.related_issue] {
                if let Some(updated_at) = timestamps.get(endpoint.id.as_str()) {
                    endpoint.updated_at.clone_from(updated_at);
                }
            }
        }
        Ok(())
    }

    fn guard(&mut self, project: &Project, expected: &Issue) -> Result<()> {
        let query = format!(
            "query GuardIssue($id: String!) {{ issue(id: $id) {{
                {ISSUE_FIELDS} {RANK_FIELDS}
                projectGuard: project {{ id updatedAt archivedAt }}
            }} }}"
        );
        let actual: GuardData =
            self.request("GuardIssue", &query, json!({"id": expected.info.id}))?;
        ensure!(
            actual.issue.issue == *expected,
            "issue changed before update"
        );
        actual.issue.project_guard.ensure_active()?;
        ensure!(
            actual.issue.project_guard == *project,
            "project changed before update"
        );
        Ok(())
    }

    fn update(&mut self, before: &Issue, change: &Change) -> Result<Issue> {
        let mut desired = before.clone();
        let mut input = Map::new();
        if let Some(priority) = change.priority {
            desired.priority = priority;
            input.insert("priority".into(), json!(priority));
        }
        if let Some(rank) = change.sort_order {
            desired.sort_order = rank;
            input.insert("sortOrder".into(), json!(rank));
        }
        if let Some(rank) = change.priority_sort_order {
            desired.priority_sort_order = rank;
            input.insert("prioritySortOrder".into(), json!(rank));
        }
        let query = format!(
            "mutation UpdateIssue($id: String!, $input: IssueUpdateInput!) {{
                issueUpdate(id: $id, input: $input) {{
                    success issue {{ {ISSUE_FIELDS} {RANK_FIELDS} }}
                }}
            }}"
        );
        let data: UpdateData = self.request(
            "UpdateIssue",
            &query,
            json!({"id": change.id, "input": input}),
        )?;
        ensure!(
            data.issue_update.success,
            "Linear did not acknowledge the update"
        );
        let actual = data
            .issue_update
            .issue
            .context("Linear omitted the updated issue")?;
        actual.info.validate()?;
        desired.info.updated_at.clone_from(&actual.info.updated_at);
        ensure!(actual == desired, "Linear returned unexpected issue fields");
        Ok(actual)
    }

    fn request<R: DeserializeOwned>(
        &mut self,
        operation: &str,
        query: &str,
        variables: Value,
    ) -> Result<R> {
        let request = json!({"operationName": operation, "query": query, "variables": variables});
        let body = self
            .transport
            .post(&request)
            .with_context(|| format!("{operation} request failed"))?;
        let mut envelope: Map<String, Value> = serde_json::from_str(&body)
            .map_err(|_| anyhow::anyhow!("{operation} returned invalid JSON"))?;
        if let Some(errors) = envelope.remove("errors") {
            ensure!(
                errors.as_array().is_some_and(Vec::is_empty),
                "{operation} returned GraphQL errors"
            );
        }
        let data = envelope
            .remove("data")
            .with_context(|| format!("{operation} is missing GraphQL data"))?;
        serde_json::from_value(data)
            .map_err(|_| anyhow::anyhow!("{operation} returned missing or invalid fields"))
    }

    fn snapshot(&mut self, project_id: &str) -> Result<Snapshot> {
        let query = format!(
            "query ProjectIssues($project: String!, $after: String) {{
                project(id: $project) {{
                    id updatedAt archivedAt
                    issues(first: 50, after: $after, includeArchived: true) {{
                        nodes {{ {ISSUE_FIELDS} {RANK_FIELDS} }}
                        pageInfo {{ hasNextPage endCursor }}
                    }}
                }}
            }}"
        );
        let mut issues = Vec::new();
        let mut project = None;
        let mut cursor = Cursor::default();
        loop {
            let data: ProjectData = self.request(
                "ProjectIssues",
                &query,
                json!({"project": project_id, "after": cursor.after}),
            )?;
            let page = data.project;
            ensure!(
                page.info.id == project_id && !page.info.updated_at.is_empty(),
                "invalid project identity or timestamp"
            );
            page.info.ensure_active()?;
            if let Some(first) = &project {
                ensure!(*first == page.info, "project changed during pagination");
            } else {
                project = Some(page.info);
            }
            let more = cursor.advance(&page.issues)?;
            issues.extend(page.issues.nodes);
            if !more {
                break;
            }
        }
        issues.sort_unstable_by(|a, b| a.info.id.cmp(&b.info.id));
        ensure!(
            !issues
                .windows(2)
                .any(|pair| pair[0].info.id == pair[1].info.id),
            "duplicate issue in project pagination"
        );
        for issue in &issues {
            issue.info.validate()?;
            ensure!(
                issue.info.project_id() == Some(project_id),
                "issue {} moved outside the project",
                issue.info.identifier
            );
        }
        let relations = self.relations(&issues)?;
        Ok(Snapshot {
            project: project.context("missing project")?,
            issues,
            relations,
        })
    }

    fn relations(&mut self, issues: &[Issue]) -> Result<Vec<Relation>> {
        let mut pending = VecDeque::new();
        let mut open = BTreeSet::new();
        for issue in issues {
            if issue.info.is_open()? {
                open.insert(issue.info.id.as_str());
                for inverse in [false, true] {
                    pending.push_back(RelationPage {
                        issue,
                        inverse,
                        cursor: Cursor::default(),
                    });
                }
            }
        }
        let mut by_id = BTreeMap::new();
        while !pending.is_empty() {
            let batch: Vec<_> = pending.drain(..pending.len().min(8)).collect();
            let mut declarations = Vec::new();
            let mut fields = String::new();
            let mut variables = Map::new();
            for (i, request) in batch.iter().enumerate() {
                let connection = if request.inverse {
                    "inverseRelations"
                } else {
                    "relations"
                };
                declarations.push(format!("$id{i}: String!, $after{i}: String"));
                variables.insert(format!("id{i}"), json!(request.issue.info.id));
                variables.insert(format!("after{i}"), json!(request.cursor.after));
                write!(fields,
                    "r{i}: issue(id: $id{i}) {{
                        id updatedAt
                        links: {connection}(first: 20, after: $after{i}, includeArchived: true) {{
                            nodes {{ id updatedAt archivedAt type issue {{ ...Endpoint }} relatedIssue {{ ...Endpoint }} }}
                            pageInfo {{ hasNextPage endCursor }}
                        }}
                    }}"
                )?;
            }
            let query = format!(
                "query IssueRelations({}) {{ {fields} }} fragment Endpoint on Issue {{ {ISSUE_FIELDS} }}",
                declarations.join(", ")
            );
            let mut data: BTreeMap<String, RelationData> =
                self.request("IssueRelations", &query, Value::Object(variables))?;
            for (i, mut request) in batch.into_iter().enumerate() {
                let response = data
                    .remove(&format!("r{i}"))
                    .context("missing relation page")?;
                let expected = &request.issue.info;
                ensure!(
                    response.id == expected.id && response.updated_at == expected.updated_at,
                    "issue {} changed during dependency reads",
                    expected.identifier
                );
                let more = request.cursor.advance(&response.links)?;
                let bit = if request.inverse { 2 } else { 1 };
                for relation in response.links.nodes {
                    let owner = if request.inverse {
                        &relation.related_issue
                    } else {
                        &relation.issue
                    };
                    ensure!(
                        owner == expected,
                        "relation {} has inconsistent direction or issue metadata",
                        relation.id
                    );
                    let (known, seen) = by_id
                        .entry(relation.id.clone())
                        .or_insert_with(|| (relation.clone(), 0));
                    ensure!(
                        known == &relation && *seen & bit == 0,
                        "inconsistent or duplicate relation {}",
                        relation.id
                    );
                    *seen |= bit;
                }
                if more {
                    pending.push_back(request);
                }
            }
        }
        by_id
            .into_values()
            .map(|(relation, seen)| {
                if open.contains(relation.issue.id.as_str())
                    && open.contains(relation.related_issue.id.as_str())
                    && seen != 3
                {
                    bail!("relation {} is missing from one direction", relation.id);
                }
                Ok(relation)
            })
            .collect()
    }
}

fn ensure_digest(current: &str, supplied: &str) -> Result<()> {
    ensure!(
        current == supplied,
        "stale plan: supplied digest does not match the current snapshot, locks, and proposal"
    );
    Ok(())
}

fn verification_error(count: usize) -> String {
    format!(
        "verification failed after {count}/{count} acknowledged updates; changes may have persisted"
    )
}

fn verify_snapshot(expected: &Snapshot, observed: &Snapshot) -> Result<()> {
    ensure!(
        observed.project == expected.project,
        "project metadata changed"
    );
    ensure!(
        observed.issues.len() == expected.issues.len(),
        "project membership changed"
    );
    for (actual, planned) in observed.issues.iter().zip(&expected.issues) {
        ensure!(
            *actual == *planned,
            "unexpected fields for {}",
            planned.info.identifier
        );
    }
    ensure!(
        observed.relations == expected.relations,
        "dependencies changed"
    );
    Ok(())
}

#[derive(Default)]
struct Cursor {
    after: Option<String>,
    seen: BTreeSet<String>,
}

impl Cursor {
    fn advance<T>(&mut self, page: &Connection<T>) -> Result<bool> {
        if !page.page_info.has_next_page {
            return Ok(false);
        }
        let next = page
            .page_info
            .end_cursor
            .as_ref()
            .filter(|cursor| !cursor.is_empty())
            .context("missing next-page cursor")?;
        ensure!(
            !page.nodes.is_empty() && self.seen.insert(next.clone()),
            "pagination did not advance"
        );
        self.after = Some(next.clone());
        Ok(true)
    }
}

#[derive(Deserialize)]
struct Connection<T> {
    nodes: Vec<T>,
    #[serde(rename = "pageInfo")]
    page_info: PageInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    #[serde(deserialize_with = "nullable")]
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
struct ProjectData {
    project: ProjectPage,
}

#[derive(Deserialize)]
struct WorkspaceData {
    organization: Id,
    projects: Connection<WorkspaceProject>,
}

#[derive(Deserialize)]
struct ProjectPage {
    #[serde(flatten)]
    info: Project,
    issues: Connection<Issue>,
}

struct RelationPage<'a> {
    issue: &'a Issue,
    inverse: bool,
    cursor: Cursor,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelationData {
    id: String,
    updated_at: String,
    links: Connection<Relation>,
}

#[derive(Deserialize)]
struct GuardData {
    issue: GuardedIssue,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GuardedIssue {
    #[serde(flatten)]
    issue: Issue,
    project_guard: Project,
}

#[derive(Deserialize)]
struct UpdateData {
    #[serde(rename = "issueUpdate")]
    issue_update: UpdatePayload,
}

#[derive(Deserialize)]
struct UpdatePayload {
    success: bool,
    issue: Option<Issue>,
}
